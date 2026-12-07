use std::collections::HashMap;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use axum::extract::Request;
use axum::http::StatusCode;
use axum::response::Response;
use serde_json::json;
use tokio::sync::Mutex;

use crate::http::{api_error, api_json, apply_rate_limit_headers, client_ip_key};
use crate::state::get_state;

static PROCESS_START: OnceLock<Instant> = OnceLock::new();
static LIVE_LIMITS: OnceLock<Mutex<HashMap<String, (u32, Instant)>>> = OnceLock::new();

fn process_uptime_secs() -> u64 {
    PROCESS_START.get_or_init(Instant::now).elapsed().as_secs()
}

async fn check_live_rate_limit(headers: &axum::http::HeaderMap) -> (bool, u32, u64) {
    let map_lock = LIVE_LIMITS.get_or_init(|| Mutex::new(HashMap::new()));
    let key = format!("health.live:{}", client_ip_key(headers));
    let now = Instant::now();
    let window = Duration::from_secs(60);
    let max = 300u32;
    let mut map = map_lock.lock().await;
    let entry = map.entry(key).or_insert((0, now + window));
    if now >= entry.1 {
        *entry = (0, now + window);
    }
    entry.0 += 1;
    let allowed = entry.0 <= max;
    let remaining = max.saturating_sub(entry.0);
    let reset_secs = entry.1.saturating_duration_since(now).as_secs().max(1);
    let reset_epoch = chrono::Utc::now().timestamp().max(0) as u64 + reset_secs;
    (allowed, remaining, reset_epoch)
}

fn utc_iso_now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn database_driver_name() -> &'static str {
    if std::env::var("DATABASE_DRIVER").is_ok_and(|v| v.eq_ignore_ascii_case("postgres")) {
        "postgres"
    } else {
        "pglite"
    }
}

pub async fn handle(route_key: &str, _params: HashMap<String, String>, req: Request) -> Response {
    match route_key {
        "GET /api/health/live" => handle_live(req).await,
        "GET /api/health" => handle_ready().await,
        _ => api_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "Không tìm thấy đường dẫn.",
        ),
    }
}

async fn handle_live(req: Request) -> Response {
    let (allowed, remaining, reset) = check_live_rate_limit(req.headers()).await;
    if !allowed {
        let mut res = api_error(
            StatusCode::TOO_MANY_REQUESTS,
            "RATE_LIMITED",
            "Bạn thao tác quá nhanh. Vui lòng thử lại sau ít phút.",
        );
        apply_rate_limit_headers(res.headers_mut(), 300, 0, reset);
        return res;
    }

    let mut res = api_json(
        StatusCode::OK,
        json!({
            "status": "ok",
            "timestamp": utc_iso_now(),
            "uptimeSeconds": process_uptime_secs(),
        }),
    );
    res.headers_mut().insert(
        axum::http::header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    apply_rate_limit_headers(res.headers_mut(), 300, remaining, reset);
    res
}

async fn handle_ready() -> Response {
    let state = get_state().await;
    let timestamp = utc_iso_now();
    let started = Instant::now();

    let mut res = match sqlx::query("SELECT 1").execute(state.pool()).await {
        Ok(_) => {
            let latency_ms = started.elapsed().as_millis() as u64;
            tracing::debug!(latency_ms, "Database health check passed");
            api_json(
                StatusCode::OK,
                json!({
                    "status": "ok",
                    "db": "ok",
                    "driver": database_driver_name(),
                    "timestamp": timestamp,
                    "uptimeSeconds": state.start_time.elapsed().as_secs(),
                }),
            )
        }
        Err(_) => {
            let latency_ms = started.elapsed().as_millis() as u64;
            tracing::error!(
                check = "database",
                latency_ms,
                "Database health check failed"
            );
            api_json(
                StatusCode::SERVICE_UNAVAILABLE,
                json!({
                    "status": "degraded",
                    "db": "error",
                    "timestamp": timestamp,
                }),
            )
        }
    };
    res.headers_mut().insert(
        axum::http::header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utc_iso_now_has_millis_and_z_suffix() {
        let ts = utc_iso_now();
        assert!(ts.ends_with('Z'));
        assert!(ts.contains('T'));
    }
}
