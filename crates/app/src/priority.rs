//! Admission control for deferrable work only. Never wait inside a transaction or lease.
use sqlx::PgPool;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::time::Duration;
use tokio::sync::{Mutex, Semaphore, SemaphorePermit};

pub struct Priority {
    http: PgPool,
    active: AtomicUsize,
    lanes: Semaphore,
    admission: Mutex<()>,
}

pub struct RequestGuard<'a>(&'a AtomicUsize);

impl Drop for RequestGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Relaxed);
    }
}

fn congested(active: usize, used: usize, max: usize) -> bool {
    active >= max * 2 || used >= max.saturating_sub(1).max(1)
}

impl Priority {
    pub fn new(http: PgPool) -> Self {
        Self {
            http,
            active: AtomicUsize::new(0),
            lanes: Semaphore::new(3),
            admission: Mutex::new(()),
        }
    }

    pub fn request(&self) -> RequestGuard<'_> {
        self.active.fetch_add(1, Relaxed);
        RequestGuard(&self.active)
    }

    fn busy(&self) -> bool {
        let used = (self.http.size() as usize).saturating_sub(self.http.num_idle());
        congested(
            self.active.load(Relaxed),
            used,
            self.http.options().get_max_connections() as usize,
        )
    }

    pub async fn run<T>(&self, work: impl Future<Output = T>) -> T {
        let _slot = self.admit().await;
        work.await
    }

    pub async fn admit(&self) -> SemaphorePermit<'_> {
        let lane = self.lanes.acquire().await.expect("private semaphore");
        // FIFO spacing avoids a herd after a burst. Even continuous traffic allows
        // progress. No HTTP handler, payment or licensing worker takes this lock.
        let _turn = self.admission.lock().await;
        if self.busy() {
            tracing::debug!("Deferring maintenance for foreground traffic");
            for _ in 0..5 {
                tokio::time::sleep(Duration::from_millis(100)).await;
                if !self.busy() {
                    break;
                }
            }
        }
        lane
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reserve_last_connection_and_bound_http_pressure() {
        for max in [4, 6, 8, 24] {
            assert!(!congested(max * 2 - 1, max - 2, max));
            assert!(congested(0, max - 1, max));
            assert!(congested(max * 2, 0, max));
        }
    }

    #[tokio::test]
    async fn sustained_traffic_still_allows_progress() {
        let gate = Priority::new(
            sqlx::postgres::PgPoolOptions::new()
                .max_connections(4)
                .connect_lazy("postgres://localhost/test")
                .unwrap(),
        );
        let _requests: Vec<_> = (0..8).map(|_| gate.request()).collect();
        let start = tokio::time::Instant::now();
        tokio::time::timeout(Duration::from_secs(3), gate.run(async {}))
            .await
            .unwrap();
        assert!(start.elapsed() >= Duration::from_millis(500));
    }

    #[tokio::test]
    async fn cancellation_releases_capacity() {
        let gate = Priority::new(
            sqlx::postgres::PgPoolOptions::new()
                .max_connections(4)
                .connect_lazy("postgres://localhost/test")
                .unwrap(),
        );
        let requests: Vec<_> = (0..8).map(|_| gate.request()).collect();
        assert!(
            tokio::time::timeout(Duration::from_millis(20), gate.admit())
                .await
                .is_err()
        );
        drop(requests);
        assert!(!gate.busy());
        let _lanes = [gate.admit().await, gate.admit().await, gate.admit().await];
        assert!(gate.lanes.try_acquire().is_err());
    }
}
