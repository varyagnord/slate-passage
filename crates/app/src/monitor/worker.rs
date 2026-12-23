use super::*;
use crate::{config::AppConfig, services::mail};
use anyhow::Context;
use sqlx::{PgPool, postgres::PgPoolOptions};
use std::os::unix::fs::MetadataExt;
use tokio::io::{AsyncBufReadExt, AsyncSeekExt, BufReader};

#[derive(Default, Serialize, Deserialize, Clone)]
pub struct Settings {
    pub enabled: bool,
    pub addresses: Vec<String>,
    pub revision: Uuid,
}
pub async fn read<T: serde::de::DeserializeOwned + Default>(p: &Path) -> anyhow::Result<T> {
    match fs::read(p).await {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
        Err(e) => Err(e.into()),
    }
}
pub async fn settings() -> anyhow::Result<Settings> {
    read(&root().join("settings.json")).await
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Incident {
    pub key: String,
    pub site: String,
    pub operation: String,
    pub cause: String,
    pub opened: i64,
    pub last_bad: i64,
    pub total: i64,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Delivery {
    pub email: String,
    pub kind: String,
    pub status: String,
    pub at: i64,
}
#[derive(Serialize, Deserialize)]
struct Job {
    id: Uuid,
    revision: Uuid,
    email: String,
    kind: String,
    incident: Incident,
    attempt: u32,
    due: i64,
}
#[derive(Default, Serialize, Deserialize)]
struct Ledger {
    incidents: Vec<Incident>,
    pending: Vec<Job>,
    deliveries: Vec<Delivery>,
    #[serde(default)]
    tests: Vec<Uuid>,
    failures: u32,
    successes: u32,
}
impl Ledger {
    fn notify(&mut self, cfg: &Settings, kind: &str, i: &Incident) {
        if !cfg.enabled && kind != "test" {
            return;
        }
        for email in &cfg.addresses {
            self.pending.push(Job {
                id: Uuid::new_v4(),
                revision: cfg.revision,
                email: email.clone(),
                kind: kind.into(),
                incident: i.clone(),
                attempt: 0,
                due: now(),
            });
        }
    }
    fn open(&mut self, cfg: &Settings, i: Incident) {
        if let Some(old) = self.incidents.iter_mut().find(|old| old.key == i.key) {
            old.last_bad = old.last_bad.max(i.last_bad);
            old.total = i.total;
            return;
        }
        self.notify(cfg, "open", &i);
        self.incidents.push(i);
    }
    fn close(&mut self, cfg: &Settings, key: &str) {
        if let Some(idx) = self.incidents.iter().position(|i| i.key == key) {
            let i = self.incidents.remove(idx);
            self.notify(cfg, "restored", &i);
        }
    }
}

const COUNTS:&str="INSERT INTO monitor_minutes(minute,site,operation,source,status,cause,total,first_at,last_at) SELECT minute,site,operation,source,status,cause,total,first_at,last_at FROM jsonb_to_recordset($1) AS r(minute bigint,site text,operation text,source text,status int,cause text,total bigint,first_at bigint,last_at bigint)
ON CONFLICT(minute,site,operation,source,status,cause) DO UPDATE SET total=monitor_minutes.total+excluded.total,first_at=least(monitor_minutes.first_at,excluded.first_at),last_at=greatest(monitor_minutes.last_at,excluded.last_at)";
const DETAILS:&str="WITH incoming AS (SELECT id,at,site,operation,source,status,cause,elapsed_ms,page,referring_page,release FROM jsonb_to_recordset($1) AS r(id uuid,at bigint,site text,operation text,source text,status int,cause text,elapsed_ms bigint,page text,referring_page text,release text)),
ranked AS (SELECT id,at,site,operation,source,status,cause,elapsed_ms,page,referring_page,release,row_number() OVER(PARTITION BY at/60,site,operation,source,status,cause ORDER BY at,id) seq FROM incoming)
INSERT INTO monitor_events(id,at,site,operation,source,status,cause,elapsed_ms,page,referring_page,release) SELECT id,at,site,operation,source,status,cause,elapsed_ms,page,referring_page,release FROM ranked r
WHERE status>=500 OR cause IN ('release_missing','payments_unconfigured','provider_payload','oauth_exchange')
OR seq+(SELECT count(*) FROM monitor_events e WHERE e.at>=r.at/60*60 AND e.at<(r.at/60+1)*60 AND (e.site,e.operation,e.source,e.status,e.cause)=(r.site,r.operation,r.source,r.status,r.cause))<=3 ON CONFLICT(id) DO NOTHING";
async fn ingest(pool: &PgPool, b: &Batch) -> anyhow::Result<()> {
    let mut tx = pool.begin().await?;
    if sqlx::query("INSERT INTO monitor_ingested VALUES($1,$2) ON CONFLICT DO NOTHING")
        .bind(b.id)
        .bind(now())
        .execute(&mut *tx)
        .await?
        .rows_affected()
        > 0
    {
        sqlx::query(DETAILS)
            .bind(serde_json::to_value(&b.events)?)
            .execute(&mut *tx)
            .await?;
        sqlx::query(COUNTS)
            .bind(serde_json::to_value(&b.counts)?)
            .execute(&mut *tx)
            .await?;
        sqlx::query("INSERT INTO monitor_runtime VALUES(true,0,$1,'[]') ON CONFLICT(singleton) DO UPDATE SET lost=monitor_runtime.lost+excluded.lost").bind(b.lost as i64).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(())
}
async fn flush(pool: &PgPool) -> anyhow::Result<()> {
    let mut dir = fs::read_dir(root().join("batches")).await?;
    let mut files = vec![];
    while let Some(f) = dir.next_entry().await? {
        if f.path().extension().is_some_and(|e| e == "json") {
            files.push(f.path());
        }
    }
    files.sort();
    for p in files.iter().take(64) {
        let batch = serde_json::from_slice(&fs::read(p).await?)?;
        ingest(pool, &batch).await?;
        fs::remove_file(p).await?;
    }
    Ok(())
}
#[derive(Deserialize)]
struct Edge {
    ts: f64,
    status: i32,
    miro_id: Uuid,
    miro_site: String,
    #[serde(default)]
    miro_op: String,
    duration: f64,
}
async fn edge(pool: &PgPool) -> anyhow::Result<()> {
    let Some(dir) = std::env::var_os("MONITOR_EDGE_DIR") else {
        return Ok(());
    };
    let mut files = fs::read_dir(dir).await?;
    let checkpoint = root().join("edge-offsets.json");
    let old: HashMap<u64, u64> = read(&checkpoint).await?;
    let mut offsets = HashMap::new();
    while let Some(f) = files.next_entry().await? {
        if !f.file_name().to_string_lossy().starts_with("miro-edge")
            || f.path().extension().is_none_or(|e| e != "log")
        {
            continue;
        }
        let file = fs::File::open(f.path()).await?;
        let meta = file.metadata().await?;
        let ino = meta.ino();
        let mut position = *old.get(&ino).filter(|n| **n <= meta.len()).unwrap_or(&0);
        let mut buf = BufReader::new(file);
        buf.seek(std::io::SeekFrom::Start(position)).await?;
        let mut line = String::new();
        let deadline = Instant::now() + Duration::from_secs(1);
        for _ in 0..1500 {
            if Instant::now() >= deadline {
                break;
            }
            line.clear();
            let n = buf.read_line(&mut line).await?;
            if !line.ends_with('\n') {
                break;
            }
            if let Ok(e) = serde_json::from_str::<Edge>(&line)
                && (400..600).contains(&e.status)
            {
                let op = match e.miro_op.as_str() {
                    "payment" => "Оформление оплаты",
                    "webhook" => "Платёжное уведомление",
                    "login" => "Вход и регистрация",
                    "probe" => "Проверка доступности",
                    _ => "Ответ прокси",
                };
                let site = if e.miro_site.starts_with("docs.") {
                    "docs"
                } else {
                    "market"
                };
                let cause = match e.status {
                    425 => "early_data",
                    504 => "upstream_timeout",
                    500..600 => "upstream",
                    _ => "unknown",
                };
                let event = Event {
                    id: e.miro_id,
                    at: e.ts as i64,
                    status: e.status,
                    source: "edge".into(),
                    site: site.into(),
                    operation: op.into(),
                    cause: cause.into(),
                    elapsed_ms: (e.duration * 1000.) as i64,
                    page: String::new(),
                    referring_page: String::new(),
                    release: "Caddy".into(),
                };
                let g = Group {
                    minute: event.at / 60 * 60,
                    site: site.into(),
                    operation: op.into(),
                    source: "edge".into(),
                    status: e.status,
                    cause: cause.into(),
                };
                ingest(
                    pool,
                    &Batch {
                        id: event.id,
                        counts: vec![Counts {
                            group: g,
                            total: 1,
                            first_at: event.at,
                            last_at: event.at,
                        }],
                        events: vec![event],
                        lost: 0,
                    },
                )
                .await?;
            }
            position += n as u64;
        }
        offsets.insert(ino, position);
    }
    if offsets != old {
        atomic(&checkpoint, &serde_json::to_vec(&offsets)?).await?;
    }
    Ok(())
}
const CRITICAL_OPS: &[&str] = &[
    "Оформление оплаты",
    "Платёжное уведомление",
    "Скачивание модуля",
    "Возврат из соцсети",
    "Переход из письма",
    "Вход по паролю",
];

async fn evaluate(pool: &PgPool, state: &mut Ledger, cfg: &Settings) -> anyhow::Result<()> {
    let rows:Vec<(String,String,String,String,i64,i64,i64)>=sqlx::query_as("SELECT site,operation,CASE WHEN operation=ANY($2) THEN 'critical' ELSE source||'/'||status||'/'||cause END bucket,(array_agg(cause ORDER BY at DESC,id))[1],count(*),min(at),max(at) FROM monitor_events WHERE at>=$1 AND source<>'probe' AND operation<>'Проверка доступности' AND (status>=500 OR cause IN ('release_missing','payments_unconfigured','provider_payload','oauth_exchange')) GROUP BY 1,2,3")
        .bind(now()-300).bind(CRITICAL_OPS).fetch_all(pool).await?;
    for (site, op, bucket, cause, total, first, last) in rows {
        let key = format!("{site}/{op}/{bucket}");
        if total >= if bucket == "critical" { 3 } else { 5 }
            || state.incidents.iter().any(|i| i.key == key)
        {
            state.open(
                cfg,
                Incident {
                    key,
                    site,
                    operation: op,
                    cause,
                    opened: first,
                    last_bad: last,
                    total,
                },
            );
        }
    }
    for i in state.incidents.clone() {
        if i.key == "availability" || now() - i.last_bad < 600 {
            continue;
        }
        let success:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM monitor_minutes WHERE site=$1 AND operation=$2 AND cause='ok' AND status<400 AND last_at>$3 AND minute>=$3/60*60)").bind(&i.site).bind(&i.operation).bind(i.last_bad).fetch_one(pool).await?;
        if success || (i.operation == "Ответ прокси" && state.successes >= 2) {
            state.close(cfg, &i.key);
        }
    }
    Ok(())
}
fn probe(state: &mut Ledger, cfg: &Settings, ok: bool) {
    if ok {
        state.failures = 0;
        state.successes = state.successes.saturating_add(1);
        if state.successes >= 2 {
            state.close(cfg, "availability");
        }
    } else {
        state.successes = 0;
        state.failures = state.failures.saturating_add(1);
        if state.failures >= 2 {
            state.open(
                cfg,
                Incident {
                    key: "availability".into(),
                    site: "market".into(),
                    operation: "Проверка доступности".into(),
                    cause: "unavailable".into(),
                    opened: now() - 30,
                    last_bad: now(),
                    total: state.failures.into(),
                },
            );
        }
    }
}
async fn send_one(cfg: &Settings, state: &mut Ledger, origin: &url::Url) -> anyhow::Result<()> {
    state.pending.retain(|j| {
        j.revision == cfg.revision
            && (cfg.enabled || j.kind == "test")
            && cfg.addresses.contains(&j.email)
    });
    let Some(idx) = state.pending.iter().position(|j| j.due <= now()) else {
        return Ok(());
    };
    let j = &state.pending[idx];
    let label = match j.kind.as_str() {
        "open" => "Сбой",
        "restored" => "Работа восстановлена",
        _ => "Проверка оповещений",
    };
    let subject = format!("{label} · {} · Мир OpenCart", j.incident.operation);
    let at = if j.kind == "restored" {
        now()
    } else {
        j.incident.last_bad
    };
    let message = format!(
        "{subject}\nРаздел: {}\nСобытий: {}\n{}\n{}\n{}",
        j.incident.site,
        j.incident.total,
        utc_moscow(at),
        if j.kind == "restored" && j.incident.key == "availability" {
            "Две последовательные проверки доступности завершились успешно."
        } else if j.kind == "restored" {
            "Операция снова проходит успешно."
        } else if j.incident.key == "availability" {
            "Проверка доступности не получила успешный ответ."
        } else if j.kind == "test" {
            "Тестовое сообщение администратора."
        } else {
            explanation(&j.incident.cause).0
        },
        origin.join("/admin/health")?
    );
    let ok = mail::send_monitor(origin, &j.email, j.id, &subject, message)
        .await
        .is_ok();
    let result = if ok {
        "Принято SMTP"
    } else {
        "Ошибка SMTP, запланирован повтор"
    };
    state.deliveries.insert(
        0,
        Delivery {
            email: j.email.clone(),
            kind: label.into(),
            status: result.into(),
            at: now(),
        },
    );
    state.deliveries.truncate(100);
    if ok {
        state.pending.remove(idx);
    } else {
        let j = &mut state.pending[idx];
        j.attempt = j.attempt.saturating_add(1);
        j.due = now() + (30_i64 << j.attempt.min(7)).min(3600);
    }
    Ok(())
}
pub fn utc_moscow(at: i64) -> String {
    let Ok(t) = time::OffsetDateTime::from_unix_timestamp(at) else {
        return String::new();
    };
    let t = t.to_offset(time::UtcOffset::from_hms(3, 0, 0).unwrap());
    format!(
        "{:02}.{:02}.{} {:02}:{:02}:{:02} МСК",
        t.day(),
        t.month() as u8,
        t.year(),
        t.hour(),
        t.minute(),
        t.second()
    )
}

pub async fn run(app: AppConfig) -> anyhow::Result<()> {
    let dir = root();
    fs::create_dir_all(dir.join("batches")).await?;
    fs::create_dir_all(dir.join("tests")).await?;
    let _lock = {
        let f = std::fs::File::create(dir.join("worker.lock"))?;
        f.try_lock().context("монитор уже запущен")?;
        f
    };
    let pool = PgPoolOptions::new()
        .max_connections(2)
        .acquire_timeout(Duration::from_secs(2))
        .connect_lazy(&app.database_url)?;
    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(4))
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let probe_url = std::env::var("MONITOR_PROBE_URL")
        .unwrap_or(app.primary_origin.join("/readyz")?.to_string());
    let statefile = dir.join("ledger.json");
    let mut state: Ledger = read(&statefile).await?;
    let mut next_probe = Instant::now();
    let mut next_clean = now();
    let mut next_eval = now();
    let mut next_heartbeat = 0;
    let mut persisted = serde_json::to_vec(&state)?;
    loop {
        let cfg = settings().await?;
        if Instant::now() >= next_probe {
            next_probe = Instant::now() + Duration::from_secs(30);
            probe(
                &mut state,
                &cfg,
                http.get(&probe_url)
                    .send()
                    .await
                    .is_ok_and(|r| r.status().is_success()),
            );
        }
        let mut healthy = flush(&pool).await.is_ok() && edge(&pool).await.is_ok();
        if healthy && now() >= next_eval {
            next_eval = now() + 10;
            healthy = evaluate(&pool, &mut state, &cfg).await.is_ok();
        }
        let mut tests = fs::read_dir(dir.join("tests")).await?;
        while let Some(f) = tests.next_entry().await? {
            let path = f.path();
            if path.extension().is_none_or(|e| e != "json") {
                continue;
            }
            let id: Uuid = path
                .file_stem()
                .and_then(|n| n.to_str()?.parse().ok())
                .context("test id")?;
            if !state.tests.contains(&id)
                && fs::read_to_string(&path).await? == cfg.revision.to_string()
            {
                state.notify(
                    &cfg,
                    "test",
                    &Incident {
                        key: "test".into(),
                        site: "market".into(),
                        operation: "Проверка почты".into(),
                        cause: String::new(),
                        opened: now(),
                        last_bad: now(),
                        total: 1,
                    },
                );
                state.tests.push(id);
                atomic(&statefile, &serde_json::to_vec(&state)?).await?;
            }
            fs::remove_file(path).await?;
            state.tests.retain(|k| *k != id);
        }
        let bytes = serde_json::to_vec(&state)?;
        if bytes != persisted {
            atomic(&statefile, &bytes).await?;
            persisted = bytes;
        }
        send_one(&settings().await?, &mut state, &app.primary_origin).await?;
        let bytes = serde_json::to_vec(&state)?;
        if bytes != persisted {
            atomic(&statefile, &bytes).await?;
            persisted = bytes;
        }
        if healthy && now() >= next_heartbeat {
            next_heartbeat = now() + 10;
            let _=sqlx::query("INSERT INTO monitor_runtime VALUES(true,$1,0,$2) ON CONFLICT(singleton) DO UPDATE SET heartbeat=excluded.heartbeat,incidents=excluded.incidents")
                .bind(now()).bind(serde_json::to_value(&state.incidents)?).execute(&pool).await;
            if now() >= next_clean {
                next_clean = now() + 3600;
                for sql in [
                    "DELETE FROM monitor_events WHERE at<extract(epoch FROM now()-interval '30 days')",
                    "DELETE FROM monitor_minutes WHERE minute<extract(epoch FROM now()-interval '90 days')",
                    "DELETE FROM monitor_ingested WHERE at<extract(epoch FROM now()-interval '90 days')",
                ] {
                    let _ = sqlx::query(sql).execute(&pool).await;
                }
            }
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}
#[derive(Default, Deserialize)]
struct Results {
    deliveries: Vec<Delivery>,
}
pub async fn deliveries() -> anyhow::Result<Vec<Delivery>> {
    Ok(read::<Results>(&root().join("ledger.json"))
        .await?
        .deliveries)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_notification_per_recipient_for_outage_and_recovery() {
        let config = Settings {
            enabled: true,
            addresses: vec!["a@example.invalid".into(), "b@example.invalid".into()],
            revision: Uuid::new_v4(),
        };
        let mut state = Ledger::default();
        for success in [false, true, false] {
            probe(&mut state, &config, success);
        }
        assert!(state.pending.is_empty());
        for success in [false, false, true] {
            probe(&mut state, &config, success);
        }
        assert_eq!(state.pending.len(), 2);
        assert_eq!(state.incidents.len(), 1);
        for success in [true, true] {
            probe(&mut state, &config, success);
        }
        assert_eq!(state.pending.len(), 4);
        assert!(state.incidents.is_empty());
        assert_eq!(state.pending[2].kind, "restored");
    }

    #[test]
    fn disabled_delivery_keeps_incident_visibility() {
        let mut state = Ledger::default();
        let config = Settings {
            addresses: vec!["a@example.invalid".into()],
            ..Settings::default()
        };
        probe(&mut state, &config, false);
        probe(&mut state, &config, false);
        assert_eq!(state.incidents.len(), 1);
        assert!(state.pending.is_empty());
    }
}
