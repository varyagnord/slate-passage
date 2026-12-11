//! Fixed-size histograms, drained to the service journal once per reporting interval.
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode, header},
};
use serde::Deserialize;

use crate::state::AppState;

const PAGES: [&str; 6] = ["home", "catalog", "module", "docs", "forum", "article"];
const DEVICES: [&str; 2] = ["mobile", "desktop"];
const METRICS: [&str; 3] = ["LCP", "INP", "CLS"];
// LCP and INP in milliseconds, CLS in thousandths. The last bucket is overflow.
const BOUNDS: [[u32; 8]; 3] = [
    [500, 1000, 1500, 2000, 2500, 3000, 4000, 6000],
    [50, 100, 150, 200, 300, 500, 800, 1500],
    [10, 25, 50, 75, 100, 150, 250, 500],
];
static COUNTS: [[[[AtomicU64; 9]; 3]; 2]; 6] =
    [const { [const { [const { [const { AtomicU64::new(0) }; 9] }; 3] }; 2] }; 6];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sample {
    page: String,
    device: String,
    metric: String,
    value: u32,
}

pub async fn receive(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(sample): Json<Sample>,
) -> StatusCode {
    let origin = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok());
    if ![&state.config.primary_origin, &state.config.docs_origin]
        .iter()
        .any(|url| Some(url.origin().ascii_serialization().as_str()) == origin)
    {
        return StatusCode::FORBIDDEN;
    }
    let (Some(p), Some(d), Some(m)) = (
        PAGES.iter().position(|&s| s == sample.page),
        DEVICES.iter().position(|&s| s == sample.device),
        METRICS.iter().position(|&s| s == sample.metric),
    ) else {
        return StatusCode::BAD_REQUEST;
    };
    let bucket = BOUNDS[m].partition_point(|&limit| limit < sample.value);
    COUNTS[p][d][m][bucket].fetch_add(1, Relaxed);
    StatusCode::NO_CONTENT
}

pub async fn flush_periodically() {
    loop {
        tokio::time::sleep(std::time::Duration::from_secs(300)).await;
        for (p, page) in PAGES.iter().enumerate() {
            for (d, device) in DEVICES.iter().enumerate() {
                for (m, metric) in METRICS.iter().enumerate() {
                    let buckets = COUNTS[p][d][m].each_ref().map(|n| n.swap(0, Relaxed));
                    if buckets.iter().any(|&count| count != 0) {
                        tracing::info!(page,device,metric,limits=?BOUNDS[m],?buckets,"public_web_vitals");
                    }
                }
            }
        }
    }
}
