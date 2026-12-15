use std::collections::{HashMap, HashSet};
use std::convert::Infallible;
use std::sync::OnceLock;
use std::time::Duration;

use axum::body::to_bytes;
use axum::extract::Request;
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, Uri};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, NaiveDate, Utc};
use futures_util::stream::{self, StreamExt};
use hmac::{Hmac, Mac};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use sqlx::{Postgres, Row, Transaction};
use tokio::sync::Mutex;
use tokio_stream::wrappers::BroadcastStream;
use url::Url;
use uuid::Uuid;

use crate::http::{
    AuthUser, api_error, api_json, api_method_not_allowed, api_middleware_json,
    apply_rate_limit_headers, apply_security_headers, authenticate_request, check_csrf,
    enforce_rate_limit, require_auth,
};
use crate::state::{AppState, get_state};

type HmacSha256 = Hmac<Sha256>;

const MAX_JSON_BODY_BYTES: usize = 1_048_576;
const MAX_REALTIME_MESSAGE_BYTES: usize = 4096;
const DEFAULT_REALTIME_HEARTBEAT_MS: u64 = 25_000;
const CURRENT_ANALYTICS_CONSENT_VERSION: &str = "v1.0";
const EXPLORE_AUTO_QUARANTINE_THRESHOLD: i64 = 3;
const MIN_ADMIN_INTERNAL_SECRET_LENGTH: usize = 32;
const DEFAULT_HMAC_MAX_SKEW_MS: i64 = 60_000;
const NONCE_TTL_MS: i64 = 120_000;
const NONCE_MAX_ENTRIES: usize = 20_000;

static NONCE_STORE: OnceLock<Mutex<HashMap<String, i64>>> = OnceLock::new();
static REALTIME_ACTOR_RL: OnceLock<Mutex<HashMap<String, Vec<i64>>>> = OnceLock::new();

fn nonce_store() -> &'static Mutex<HashMap<String, i64>> {
    NONCE_STORE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn realtime_actor_rl() -> &'static Mutex<HashMap<String, Vec<i64>>> {
    REALTIME_ACTOR_RL.get_or_init(|| Mutex::new(HashMap::new()))
}

pub async fn handle(route_key: &str, params: HashMap<String, String>, req: Request) -> Response {
    let method = req.method().clone();
    let uri = req.uri().clone();
    let path = normalize_route_pattern(route_key, uri.path());

    match (method.clone(), path.as_str()) {
        // Moderation
        (Method::GET, "/api/moderation/reports") => handle_moderation_reports_list(req).await,
        (Method::POST, "/api/moderation/reports") => handle_moderation_reports_create(req).await,
        (Method::PATCH, "/api/moderation/reports/[id]") => {
            let id = extract_param(&params, uri.path(), "id", 4);
            handle_moderation_report_resolve(req, id).await
        }
        (Method::GET, "/api/moderation/blocks") => handle_moderation_blocks_list(req).await,
        (Method::POST, "/api/moderation/blocks") => handle_moderation_blocks_create(req).await,
        (Method::DELETE, "/api/moderation/blocks/[userId]") => {
            let user_id = extract_param(&params, uri.path(), "userId", 4);
            handle_moderation_blocks_delete(req, user_id).await
        }
        (Method::GET, "/api/moderation/queue") => handle_moderation_queue(req).await,

        // Notifications & Push
        (Method::GET, "/api/notifications") => handle_notifications_list(req).await,
        (Method::PATCH, "/api/notifications/[id]") => {
            let id = extract_param(&params, uri.path(), "id", 3);
            handle_notification_mark_read(req, id).await
        }
        (_, "/api/notifications/[id]") => api_method_not_allowed(),
        (Method::GET, "/api/notifications/preferences") => {
            handle_notifications_prefs_get(req).await
        }
        (Method::PATCH, "/api/notifications/preferences") => {
            handle_notifications_prefs_patch(req).await
        }
        (Method::POST, "/api/notifications/read-all") => handle_notifications_read_all(req).await,
        (Method::GET, "/api/notifications/stream") => handle_notifications_stream(req).await,
        (Method::POST, "/api/notifications/test") => handle_notifications_test(req).await,
        (Method::POST, "/api/push/subscriptions") => handle_push_subscriptions_post(req).await,
        (Method::DELETE, "/api/push/subscriptions") => handle_push_subscriptions_delete(req).await,

        // Realtime
        (Method::GET, "/api/realtime/stream") => handle_realtime_stream(req).await,
        (Method::POST, "/api/realtime/messages") => handle_realtime_messages(req).await,

        // Events & Analytics Consent
        (Method::POST, "/api/events") => handle_events_post(req).await,
        (Method::GET, "/api/events/consent") => handle_events_consent_get(req).await,
        (Method::POST, "/api/events/consent") => handle_events_consent_post(req).await,
        (Method::DELETE, "/api/events/history") => handle_events_history_delete(req).await,

        // Admin
        (Method::GET, "/api/admin/audit-logs") => handle_admin_audit_logs(req).await,
        (Method::POST, "/api/admin/handoff") => handle_admin_handoff(req).await,
        (Method::GET, "/api/admin/users") => handle_admin_users_list(req).await,
        (Method::PATCH, "/api/admin/users/[id]/role") => {
            let id = extract_param(&params, uri.path(), "id", 4);
            handle_admin_user_role_patch(req, id).await
        }

        // Internal (Next.js middleware L7 gate rejects unauthenticated external calls with 403 before route handlers)
        (_, p) if p.starts_with("/api/internal/") => {
            let has_worker_hdr = req.headers().get("x-worker-secret").is_some();
            let has_admin_sig = req.headers().get("x-admin-internal-signature").is_some();
            if !has_worker_hdr && !has_admin_sig {
                return api_middleware_json(
                    StatusCode::FORBIDDEN,
                    json!({
                        "error": {
                            "code": "FORBIDDEN",
                            "message": "Truy cập điểm cuối nội bộ từ bên ngoài bị từ chối."
                        }
                    }),
                );
            }
            match (method.clone(), p) {
                (_, "/api/internal/admin/[...op]") => {
                    let op = extract_catchall_op(&params, uri.path());
                    handle_internal_admin_rpc(req, op).await
                }
                (Method::POST, "/api/internal/analytics/rollup") => {
                    handle_internal_analytics_rollup(req).await
                }
                (Method::POST, "/api/internal/cleanup/run") => {
                    handle_internal_cleanup_run(req).await
                }
                (Method::POST, "/api/internal/content-pipeline/process") => {
                    handle_internal_content_pipeline_process(req).await
                }
                (Method::POST, "/api/internal/reminders/scan") => {
                    handle_internal_reminders_scan(req).await
                }
                _ => api_method_not_allowed(),
            }
        }

        _ => api_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "Không tìm thấy tài nguyên yêu cầu.",
        ),
    }
}

fn normalize_route_pattern(route_key: &str, uri_path: &str) -> String {
    let raw = route_key
        .split_once(' ')
        .map(|(_, p)| p)
        .unwrap_or(route_key)
        .trim();
    let raw = if raw.is_empty() { uri_path } else { raw };
    let trimmed = raw.trim_end_matches('/');
    if trimmed.is_empty() {
        return "/".to_string();
    }

    if trimmed.starts_with("/api/internal/admin/") {
        return "/api/internal/admin/[...op]".to_string();
    }

    let segs: Vec<String> = trimmed
        .split('/')
        .map(|s| {
            if s == "[id]" || s == "{id}" || s == ":id" {
                "[id]".to_string()
            } else if s == "[userId]" || s == "{userId}" || s == ":userId" {
                "[userId]".to_string()
            } else if s == "[...op]" || s == "{*op}" || s == "*op" {
                "[...op]".to_string()
            } else {
                s.to_string()
            }
        })
        .collect();
    segs.join("/")
}

fn extract_param(
    params: &HashMap<String, String>,
    uri_path: &str,
    key: &str,
    segment_idx: usize,
) -> String {
    if let Some(v) = params.get(key)
        && !v.trim().is_empty()
    {
        return v.trim().to_string();
    }
    uri_path
        .trim_start_matches('/')
        .split('/')
        .nth(segment_idx.saturating_sub(1))
        .unwrap_or("")
        .trim()
        .to_string()
}

fn extract_catchall_op(params: &HashMap<String, String>, uri_path: &str) -> String {
    if let Some(v) = params.get("op")
        && !v.trim().is_empty()
    {
        return v.trim().trim_matches('/').to_string();
    }
    uri_path
        .strip_prefix("/api/internal/admin/")
        .unwrap_or("")
        .trim_matches('/')
        .to_string()
}

fn query_param(uri: &Uri, key: &str) -> Option<String> {
    let q = uri.query()?;
    for (k, v) in url::form_urlencoded::parse(q.as_bytes()) {
        if k == key {
            return Some(v.into_owned());
        }
    }
    None
}

fn attach_rl(mut res: Response, max: u32, rl: (u32, u64)) -> Response {
    apply_rate_limit_headers(res.headers_mut(), max, rl.0, rl.1);
    res
}

fn email_verification_required() -> bool {
    std::env::var("EMAIL_VERIFICATION_REQUIRED")
        .map(|v| v == "true" || v == "1")
        .unwrap_or(false)
}

fn require_verified(user: &AuthUser) -> Result<(), Response> {
    if email_verification_required() && !user.email_verified {
        return Err(api_error(
            StatusCode::FORBIDDEN,
            "EMAIL_NOT_VERIFIED",
            "Vui lòng xác minh địa chỉ email trước khi thực hiện thao tác này.",
        ));
    }
    Ok(())
}

fn require_roles(user: &AuthUser, allowed: &[&str], msg: &str) -> Result<(), Response> {
    if !allowed.contains(&user.role.as_str()) {
        return Err(api_error(StatusCode::FORBIDDEN, "FORBIDDEN", msg));
    }
    Ok(())
}

async fn read_json_body(req: Request) -> Result<Value, Response> {
    let bytes = to_bytes(req.into_body(), MAX_JSON_BODY_BYTES)
        .await
        .map_err(|_| {
            api_error(
                StatusCode::PAYLOAD_TOO_LARGE,
                "VALIDATION_ERROR",
                "Nội dung yêu cầu vượt quá kích thước cho phép.",
            )
        })?;
    if bytes.is_empty() {
        return Ok(json!({}));
    }
    serde_json::from_slice(&bytes).map_err(|_| {
        api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Nội dung JSON không hợp lệ.",
        )
    })
}

fn find_external_proxy_header(headers: &HeaderMap) -> Option<&'static str> {
    const HEADERS: &[&str] = &["cf-connecting-ip", "cf-ray", "x-forwarded-for", "x-real-ip"];
    for name in HEADERS {
        if let Some(val) = headers.get(*name).and_then(|v| v.to_str().ok())
            && !val.trim().is_empty()
        {
            return Some(name);
        }
    }
    None
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn verify_worker_headers(state: &AppState, headers: &HeaderMap) -> Result<(), Response> {
    if let Some(proxy_header) = find_external_proxy_header(headers) {
        return Err(api_error(
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            &format!("Từ chối truy cập điểm cuối nội bộ từ lưu lượng bên ngoài ({proxy_header})."),
        ));
    }
    let configured = Some(state.config.worker_shared_secret.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            std::env::var("WORKER_SHARED_SECRET")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        });
    let Some(secret) = configured else {
        return Err(api_error(
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            "Worker secret chưa được cấu hình.",
        ));
    };
    let provided = headers
        .get("x-worker-secret")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if !constant_time_eq(secret.as_bytes(), provided.as_bytes()) {
        return Err(api_error(
            StatusCode::UNAUTHORIZED,
            "UNAUTHORIZED",
            "Xác thực worker không hợp lệ.",
        ));
    }
    Ok(())
}

fn verify_realtime_origin(headers: &HeaderMap, app_url: &str) -> Result<(), Response> {
    let Some(origin_hdr) = headers.get("origin").and_then(|v| v.to_str().ok()) else {
        return Ok(());
    };
    let mut allowed = HashSet::new();
    if let Ok(u) = Url::parse(app_url)
        && let Some(h) = u.host_str()
    {
        let hp = match u.port() {
            Some(p) => format!("{h}:{p}").to_ascii_lowercase(),
            None => h.to_ascii_lowercase(),
        };
        allowed.insert(hp);
    }
    if let Some(h) = headers.get("host").and_then(|v| v.to_str().ok()) {
        allowed.insert(h.trim().to_ascii_lowercase());
    }
    if let Some(fwd) = headers
        .get("x-forwarded-host")
        .and_then(|v| v.to_str().ok())
        && let Some(first) = fwd.split(',').next()
    {
        let trimmed = first.trim().to_ascii_lowercase();
        if !trimmed.is_empty() {
            allowed.insert(trimmed);
        }
    }
    let parsed = Url::parse(origin_hdr).map_err(|_| {
        api_error(
            StatusCode::FORBIDDEN,
            "CSRF_REJECTED",
            "Nguồn gốc kết nối realtime không hợp lệ.",
        )
    })?;
    let parsed_host = match (parsed.host_str(), parsed.port()) {
        (Some(h), Some(p)) => format!("{h}:{p}").to_ascii_lowercase(),
        (Some(h), None) => h.to_ascii_lowercase(),
        _ => {
            return Err(api_error(
                StatusCode::FORBIDDEN,
                "CSRF_REJECTED",
                "Nguồn gốc kết nối realtime không hợp lệ.",
            ));
        }
    };
    if !allowed.contains(&parsed_host) {
        return Err(api_error(
            StatusCode::FORBIDDEN,
            "CSRF_REJECTED",
            "Nguồn gốc kết nối realtime không được phép.",
        ));
    }
    Ok(())
}

fn extract_ip_prefix(headers: &HeaderMap) -> Option<String> {
    headers
        .get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.split(',').next())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn extract_user_agent(headers: &HeaderMap) -> Option<String> {
    headers
        .get("user-agent")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.chars().take(255).collect())
}

#[allow(clippy::too_many_arguments)]
async fn insert_audit_log(
    pool: &sqlx::PgPool,
    user_id: Option<&str>,
    action: &str,
    resource_type: Option<&str>,
    resource_id: Option<&str>,
    outcome: &str,
    ip_prefix: Option<&str>,
    user_agent: Option<&str>,
    before_json: Option<Value>,
    after_json: Option<Value>,
    app_scope: &str,
) {
    let id = Uuid::new_v4().to_string();
    let _ = sqlx::query(
        r#"
        INSERT INTO audit_log
          (id, user_id, action, resource_type, resource_id, outcome, ip_prefix, user_agent, before_json, after_json, app_scope)
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)
        "#,
    )
    .bind(&id)
    .bind(user_id)
    .bind(action)
    .bind(resource_type)
    .bind(resource_id)
    .bind(outcome)
    .bind(ip_prefix)
    .bind(user_agent)
    .bind(before_json)
    .bind(after_json)
    .bind(app_scope)
    .execute(pool)
    .await;
}

fn db_err_response() -> Response {
    api_error(
        StatusCode::INTERNAL_SERVER_ERROR,
        "INTERNAL_ERROR",
        "Đã xảy ra lỗi hệ thống.",
    )
}

// ---------------------------------------------------------------------------
// 1-7. Moderation routes
// ---------------------------------------------------------------------------

async fn handle_moderation_reports_list(req: Request) -> Response {
    let state = get_state().await;
    let rl =
        match enforce_rate_limit(&state, "moderation.reports.list", req.headers(), 600, 60).await {
            Ok(v) => v,
            Err(r) => return r,
        };
    let user = match require_auth(&state, req.headers()).await {
        Ok(u) => u,
        Err(r) => return attach_rl(r, 600, rl),
    };

    let rows = match sqlx::query(
        r#"
        SELECT id, target_type, target_id, reason, details, status, created_at
        FROM ugc_reports
        WHERE reporter_id = $1
        ORDER BY created_at DESC
        LIMIT 50
        "#,
    )
    .bind(&user.id)
    .fetch_all(state.pool())
    .await
    {
        Ok(r) => r,
        Err(_) => return attach_rl(db_err_response(), 600, rl),
    };

    let reports: Vec<Value> = rows
        .into_iter()
        .map(|r| {
            let created_at: DateTime<Utc> = r.try_get("created_at").unwrap_or_else(|_| Utc::now());
            json!({
                "id": r.try_get::<String, _>("id").unwrap_or_default(),
                "targetType": r.try_get::<String, _>("target_type").unwrap_or_default(),
                "targetId": r.try_get::<String, _>("target_id").unwrap_or_default(),
                "reason": r.try_get::<String, _>("reason").unwrap_or_default(),
                "details": r.try_get::<Option<String>, _>("details").ok().flatten(),
                "status": r.try_get::<String, _>("status").unwrap_or_default(),
                "createdAt": created_at.to_rfc3339(),
            })
        })
        .collect();

    attach_rl(
        api_json(StatusCode::OK, json!({ "reports": reports })),
        600,
        rl,
    )
}

async fn handle_moderation_reports_create(req: Request) -> Response {
    let state = get_state().await;
    let headers = req.headers().clone();
    let method = req.method().clone();
    let rl = match enforce_rate_limit(&state, "moderation.reports.create", &headers, 600, 60).await
    {
        Ok(v) => v,
        Err(r) => return r,
    };
    if let Err(r) = check_csrf(&headers, &method, &state.config.web_app_url) {
        return attach_rl(r, 600, rl);
    }
    let user = match require_auth(&state, &headers).await {
        Ok(u) => u,
        Err(r) => return attach_rl(r, 600, rl),
    };
    if let Err(r) = require_verified(&user) {
        return attach_rl(r, 600, rl);
    }
    let body = match read_json_body(req).await {
        Ok(b) => b,
        Err(r) => return attach_rl(r, 600, rl),
    };

    let target_type = body
        .get("targetType")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let target_id = body
        .get("targetId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let reason = body
        .get("reason")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let details = body
        .get("details")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    if !matches!(target_type.as_str(), "post" | "comment" | "review" | "user") {
        return attach_rl(
            api_error(
                StatusCode::BAD_REQUEST,
                "VALIDATION_ERROR",
                "Loại đối tượng báo cáo không hợp lệ.",
            ),
            600,
            rl,
        );
    }
    if target_id.is_empty() || target_id.len() > 120 {
        return attach_rl(
            api_error(
                StatusCode::BAD_REQUEST,
                "VALIDATION_ERROR",
                "Thiếu mã đối tượng báo cáo.",
            ),
            600,
            rl,
        );
    }
    if !matches!(
        reason.as_str(),
        "spam" | "inappropriate" | "misinformation" | "harassment" | "copyright" | "other"
    ) {
        return attach_rl(
            api_error(
                StatusCode::BAD_REQUEST,
                "VALIDATION_ERROR",
                "Lý do báo cáo không hợp lệ.",
            ),
            600,
            rl,
        );
    }
    if let Some(ref d) = details
        && d.chars().count() > 500
    {
        return attach_rl(
            api_error(
                StatusCode::BAD_REQUEST,
                "VALIDATION_ERROR",
                "Chi tiết báo cáo tối đa 500 ký tự.",
            ),
            600,
            rl,
        );
    }

    let (allowed_rep, _, _) = state
        .check_rate_limit(
            &format!("blog:report:{}", user.id),
            10,
            Duration::from_secs(600),
        )
        .await;
    if !allowed_rep {
        return attach_rl(
            api_error(
                StatusCode::TOO_MANY_REQUESTS,
                "RATE_LIMITED",
                "Bạn đã gửi quá nhiều báo cáo trong thời gian ngắn. Vui lòng thử lại sau.",
            ),
            600,
            rl,
        );
    }

    let existing = sqlx::query(
        "SELECT id FROM ugc_reports WHERE reporter_id = $1 AND target_type = $2 AND target_id = $3 AND status = 'open' LIMIT 1",
    )
    .bind(&user.id)
    .bind(&target_type)
    .bind(&target_id)
    .fetch_optional(state.pool())
    .await;

    if let Ok(Some(_)) = existing {
        return attach_rl(
            api_error(
                StatusCode::CONFLICT,
                "CONFLICT",
                "Bạn đã gửi báo cáo cho nội dung này và hệ thống đang chờ xử lý.",
            ),
            600,
            rl,
        );
    }

    let id = Uuid::new_v4().to_string();
    let now = Utc::now();
    let mut tx: Transaction<'_, Postgres> = match state.pool().begin().await {
        Ok(t) => t,
        Err(_) => return attach_rl(db_err_response(), 600, rl),
    };

    if sqlx::query(
        r#"
        INSERT INTO ugc_reports (id, reporter_id, target_type, target_id, reason, details, status, created_at)
        VALUES ($1, $2, $3, $4, $5, $6, 'open', $7)
        "#,
    )
    .bind(&id)
    .bind(&user.id)
    .bind(&target_type)
    .bind(&target_id)
    .bind(&reason)
    .bind(&details)
    .bind(now)
    .execute(&mut *tx)
    .await
    .is_err()
    {
        return attach_rl(db_err_response(), 600, rl);
    }

    let mut quarantined_post = false;
    if target_type == "post" {
        let day_ago = now - chrono::Duration::hours(24);
        let distinct_count: i64 = sqlx::query_scalar(
            r#"
            SELECT COUNT(DISTINCT r.reporter_id)::bigint
            FROM ugc_reports r
            INNER JOIN users u ON r.reporter_id = u.id
            WHERE r.target_type = 'post'
              AND r.target_id = $1
              AND r.status = 'open'
              AND r.created_at >= $2
              AND u.email_verified_at IS NOT NULL
            "#,
        )
        .bind(&target_id)
        .bind(day_ago)
        .fetch_one(&mut *tx)
        .await
        .unwrap_or(0);

        let auto_q = std::env::var("EXPLORE_AUTO_QUARANTINE_ENABLED")
            .map(|v| v != "false")
            .unwrap_or(true);
        let should_quarantine = auto_q && distinct_count >= EXPLORE_AUTO_QUARANTINE_THRESHOLD;
        if should_quarantine {
            quarantined_post = true;
            let _ = sqlx::query(
                "UPDATE posts SET is_flagged_high_priority = true, quarantined_at = $1, updated_at = $1 WHERE id = $2",
            )
            .bind(now)
            .bind(&target_id)
            .execute(&mut *tx)
            .await;
        } else {
            let _ = sqlx::query(
                "UPDATE posts SET is_flagged_high_priority = true, updated_at = $1 WHERE id = $2",
            )
            .bind(now)
            .bind(&target_id)
            .execute(&mut *tx)
            .await;
        }
    }

    if tx.commit().await.is_err() {
        return attach_rl(db_err_response(), 600, rl);
    }

    crate::services::realtime::publish(
        &state,
        crate::services::realtime::RealtimeEnvelope::new(
            "moderation:queue",
            if quarantined_post {
                "report:auto_quarantine"
            } else {
                "report:high_priority"
            },
            json!({
                "resourceType": if target_type == "post" { "post" } else { "notification" },
                "resourceId": if target_type == "post" { target_id.clone() } else { id.clone() },
                "version": 1,
            }),
        ),
    );

    attach_rl(
        api_json(
            StatusCode::CREATED,
            json!({
                "report": {
                    "id": id,
                    "targetType": target_type,
                    "targetId": target_id,
                    "reason": reason,
                    "details": details,
                    "status": "open",
                    "createdAt": now.to_rfc3339(),
                }
            }),
        ),
        600,
        rl,
    )
}

async fn handle_moderation_report_resolve(req: Request, report_id: String) -> Response {
    let state = get_state().await;
    let headers = req.headers().clone();
    let method = req.method().clone();
    let rl = match enforce_rate_limit(&state, "moderation.report.resolve", &headers, 600, 60).await
    {
        Ok(v) => v,
        Err(r) => return r,
    };
    if let Err(r) = check_csrf(&headers, &method, &state.config.web_app_url) {
        return attach_rl(r, 600, rl);
    }
    let user = match require_auth(&state, &headers).await {
        Ok(u) => u,
        Err(r) => return attach_rl(r, 600, rl),
    };
    if let Err(r) = require_verified(&user) {
        return attach_rl(r, 600, rl);
    }
    if let Err(r) = require_roles(
        &user,
        &["moderator", "admin"],
        "Bạn không có quyền thực hiện thao tác này.",
    ) {
        return attach_rl(r, 600, rl);
    }
    let body = match read_json_body(req).await {
        Ok(b) => b,
        Err(r) => return attach_rl(r, 600, rl),
    };

    let status = body.get("status").and_then(Value::as_str).unwrap_or("");
    if status != "reviewed" && status != "dismissed" {
        return attach_rl(
            api_error(
                StatusCode::BAD_REQUEST,
                "VALIDATION_ERROR",
                "Trạng thái xử lý báo cáo không hợp lệ.",
            ),
            600,
            rl,
        );
    }
    let note = body
        .get("note")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    if let Some(ref n) = note
        && n.chars().count() > 500
    {
        return attach_rl(
            api_error(
                StatusCode::BAD_REQUEST,
                "VALIDATION_ERROR",
                "Ghi chú xử lý tối đa 500 ký tự.",
            ),
            600,
            rl,
        );
    }

    let now = Utc::now();
    let row = match sqlx::query(
        r#"
        UPDATE ugc_reports
        SET status = $1, reviewed_by = $2, reviewed_at = $3, resolution_note = $4
        WHERE id = $5
        RETURNING id, target_type, target_id, reason, details, status, created_at
        "#,
    )
    .bind(status)
    .bind(&user.id)
    .bind(now)
    .bind(&note)
    .bind(&report_id)
    .fetch_optional(state.pool())
    .await
    {
        Ok(Some(r)) => r,
        Ok(None) => {
            return attach_rl(
                api_error(
                    StatusCode::NOT_FOUND,
                    "NOT_FOUND",
                    "Không tìm thấy báo cáo vi phạm.",
                ),
                600,
                rl,
            );
        }
        Err(_) => return attach_rl(db_err_response(), 600, rl),
    };

    let ip_prefix = extract_ip_prefix(&headers);
    let ua = extract_user_agent(&headers);
    insert_audit_log(
        state.pool(),
        Some(&user.id),
        "ugc_report.resolve",
        Some("ugc_report"),
        Some(&report_id),
        "allowed",
        ip_prefix.as_deref(),
        ua.as_deref(),
        None,
        Some(json!({ "status": status })),
        "web",
    )
    .await;

    let created_at: DateTime<Utc> = row.try_get("created_at").unwrap_or(now);
    attach_rl(
        api_json(
            StatusCode::OK,
            json!({
                "report": {
                    "id": row.try_get::<String, _>("id").unwrap_or_default(),
                    "targetType": row.try_get::<String, _>("target_type").unwrap_or_default(),
                    "targetId": row.try_get::<String, _>("target_id").unwrap_or_default(),
                    "reason": row.try_get::<String, _>("reason").unwrap_or_default(),
                    "details": row.try_get::<Option<String>, _>("details").ok().flatten(),
                    "status": row.try_get::<String, _>("status").unwrap_or_default(),
                    "createdAt": created_at.to_rfc3339(),
                }
            }),
        ),
        600,
        rl,
    )
}

async fn handle_moderation_blocks_list(req: Request) -> Response {
    let state = get_state().await;
    let rl =
        match enforce_rate_limit(&state, "moderation.blocks.list", req.headers(), 600, 60).await {
            Ok(v) => v,
            Err(r) => return r,
        };
    let user = match require_auth(&state, req.headers()).await {
        Ok(u) => u,
        Err(r) => return attach_rl(r, 600, rl),
    };

    let rows = match sqlx::query(
        r#"
        SELECT b.blocked_user_id, b.reason, b.created_at, u.username, u.display_name
        FROM user_blocks b
        INNER JOIN users u ON b.blocked_user_id = u.id
        WHERE b.blocker_id = $1
        ORDER BY b.created_at DESC
        "#,
    )
    .bind(&user.id)
    .fetch_all(state.pool())
    .await
    {
        Ok(r) => r,
        Err(_) => return attach_rl(db_err_response(), 600, rl),
    };

    let blocks: Vec<Value> = rows
        .into_iter()
        .map(|r| {
            let username: String = r.try_get("username").unwrap_or_default();
            let display_name: String = r
                .try_get::<String, _>("display_name")
                .ok()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| username.clone());
            let created_at: DateTime<Utc> = r.try_get("created_at").unwrap_or_else(|_| Utc::now());
            json!({
                "blockedUserId": r.try_get::<String, _>("blocked_user_id").unwrap_or_default(),
                "username": username,
                "displayName": display_name,
                "reason": r.try_get::<Option<String>, _>("reason").ok().flatten(),
                "createdAt": created_at.to_rfc3339(),
            })
        })
        .collect();

    attach_rl(
        api_json(StatusCode::OK, json!({ "blocks": blocks })),
        600,
        rl,
    )
}

async fn handle_moderation_blocks_create(req: Request) -> Response {
    let state = get_state().await;
    let headers = req.headers().clone();
    let method = req.method().clone();
    let rl = match enforce_rate_limit(&state, "moderation.blocks.create", &headers, 600, 60).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    if let Err(r) = check_csrf(&headers, &method, &state.config.web_app_url) {
        return attach_rl(r, 600, rl);
    }
    let user = match require_auth(&state, &headers).await {
        Ok(u) => u,
        Err(r) => return attach_rl(r, 600, rl),
    };
    if let Err(r) = require_verified(&user) {
        return attach_rl(r, 600, rl);
    }
    let body = match read_json_body(req).await {
        Ok(b) => b,
        Err(r) => return attach_rl(r, 600, rl),
    };

    let blocked_user_id = body
        .get("blockedUserId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let reason = body
        .get("reason")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    if blocked_user_id.is_empty() || blocked_user_id.len() > 120 {
        return attach_rl(
            api_error(
                StatusCode::BAD_REQUEST,
                "VALIDATION_ERROR",
                "Thiếu mã người dùng cần chặn.",
            ),
            600,
            rl,
        );
    }
    if blocked_user_id == user.id {
        return attach_rl(
            api_error(
                StatusCode::BAD_REQUEST,
                "VALIDATION_ERROR",
                "Bạn không thể tự chặn chính mình.",
            ),
            600,
            rl,
        );
    }
    if let Some(ref r) = reason
        && r.chars().count() > 300
    {
        return attach_rl(
            api_error(
                StatusCode::BAD_REQUEST,
                "VALIDATION_ERROR",
                "Lý do chặn tối đa 300 ký tự.",
            ),
            600,
            rl,
        );
    }

    let target =
        match sqlx::query("SELECT id, username, display_name FROM users WHERE id = $1 LIMIT 1")
            .bind(&blocked_user_id)
            .fetch_optional(state.pool())
            .await
        {
            Ok(Some(r)) => r,
            Ok(None) => {
                return attach_rl(
                    api_error(
                        StatusCode::NOT_FOUND,
                        "NOT_FOUND",
                        "Không tìm thấy người dùng cần chặn.",
                    ),
                    600,
                    rl,
                );
            }
            Err(_) => return attach_rl(db_err_response(), 600, rl),
        };

    let now = Utc::now();
    if sqlx::query(
        "INSERT INTO user_blocks (blocker_id, blocked_user_id, reason, created_at) VALUES ($1, $2, $3, $4) ON CONFLICT DO NOTHING",
    )
    .bind(&user.id)
    .bind(&blocked_user_id)
    .bind(&reason)
    .bind(now)
    .execute(state.pool())
    .await
    .is_err()
    {
        return attach_rl(db_err_response(), 600, rl);
    }

    let username: String = target.try_get("username").unwrap_or_default();
    let display_name: String = target
        .try_get::<String, _>("display_name")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| username.clone());

    attach_rl(
        api_json(
            StatusCode::CREATED,
            json!({
                "block": {
                    "blockedUserId": blocked_user_id,
                    "username": username,
                    "displayName": display_name,
                    "reason": reason,
                    "createdAt": now.to_rfc3339(),
                }
            }),
        ),
        600,
        rl,
    )
}

async fn handle_moderation_blocks_delete(req: Request, blocked_user_id: String) -> Response {
    let state = get_state().await;
    let headers = req.headers().clone();
    let method = req.method().clone();
    let rl = match enforce_rate_limit(&state, "moderation.blocks.delete", &headers, 600, 60).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    if let Err(r) = check_csrf(&headers, &method, &state.config.web_app_url) {
        return attach_rl(r, 600, rl);
    }
    let user = match require_auth(&state, &headers).await {
        Ok(u) => u,
        Err(r) => return attach_rl(r, 600, rl),
    };
    if let Err(r) = require_verified(&user) {
        return attach_rl(r, 600, rl);
    }

    if sqlx::query("DELETE FROM user_blocks WHERE blocker_id = $1 AND blocked_user_id = $2")
        .bind(&user.id)
        .bind(&blocked_user_id)
        .execute(state.pool())
        .await
        .is_err()
    {
        return attach_rl(db_err_response(), 600, rl);
    }

    attach_rl(
        api_json(StatusCode::OK, json!({ "unblocked": true })),
        600,
        rl,
    )
}

async fn handle_moderation_queue(req: Request) -> Response {
    let state = get_state().await;
    let rl = match enforce_rate_limit(&state, "moderation.queue.read", req.headers(), 600, 60).await
    {
        Ok(v) => v,
        Err(r) => return r,
    };
    let user = match require_auth(&state, req.headers()).await {
        Ok(u) => u,
        Err(r) => return attach_rl(r, 600, rl),
    };
    if let Err(r) = require_roles(
        &user,
        &["moderator", "admin"],
        "Bạn không có quyền thực hiện thao tác này.",
    ) {
        return attach_rl(r, 600, rl);
    }

    let post_rows = sqlx::query(
        r#"
        SELECT p.id, p.slug, p.title, p.post_kind, p.purpose, p.is_flagged_high_priority,
               p.quarantined_at, p.status, p.version, p.author_id, p.review_note, p.updated_at,
               u.display_name, u.username
        FROM posts p
        INNER JOIN users u ON p.author_id = u.id
        WHERE p.deleted_at IS NULL AND p.status IN ('pending_review', 'approved', 'rejected')
        ORDER BY p.updated_at DESC
        LIMIT 100
        "#,
    )
    .fetch_all(state.pool())
    .await
    .unwrap_or_default();

    let content_rows = sqlx::query(
        r#"
        SELECT c.place_id, pl.name AS place_name, c.status, c.version, c.author_id, c.review_note, c.updated_at
        FROM place_content c
        INNER JOIN places pl ON c.place_id = pl.id
        WHERE c.status IN ('draft', 'pending_review', 'approved', 'rejected')
        ORDER BY c.updated_at DESC
        LIMIT 100
        "#,
    )
    .fetch_all(state.pool())
    .await
    .unwrap_or_default();

    let report_rows = sqlx::query(
        "SELECT id, target_type, target_id, reason, details, status, created_at FROM ugc_reports ORDER BY created_at DESC LIMIT 100",
    )
    .fetch_all(state.pool())
    .await
    .unwrap_or_default();

    let posts: Vec<Value> = post_rows
        .into_iter()
        .map(|r| {
            let username: String = r.try_get("username").unwrap_or_default();
            let display_name: String = r
                .try_get::<String, _>("display_name")
                .ok()
                .filter(|s| !s.is_empty())
                .unwrap_or(username);
            let quarantined: Option<DateTime<Utc>> = r.try_get("quarantined_at").ok().flatten();
            let updated_at: DateTime<Utc> = r.try_get("updated_at").unwrap_or_else(|_| Utc::now());
            json!({
                "id": r.try_get::<String, _>("id").unwrap_or_default(),
                "slug": r.try_get::<String, _>("slug").unwrap_or_default(),
                "title": r.try_get::<String, _>("title").unwrap_or_default(),
                "postKind": r.try_get::<String, _>("post_kind").unwrap_or_default(),
                "purpose": r.try_get::<Option<String>, _>("purpose").ok().flatten(),
                "isFlaggedHighPriority": r.try_get::<bool, _>("is_flagged_high_priority").unwrap_or(false),
                "quarantinedAt": quarantined.map(|d| d.to_rfc3339()),
                "status": r.try_get::<String, _>("status").unwrap_or_default(),
                "version": r.try_get::<i32, _>("version").unwrap_or(1),
                "authorId": r.try_get::<String, _>("author_id").unwrap_or_default(),
                "authorName": display_name,
                "reviewNote": r.try_get::<Option<String>, _>("review_note").ok().flatten(),
                "updatedAt": updated_at.to_rfc3339(),
            })
        })
        .collect();

    let place_contents: Vec<Value> = content_rows
        .into_iter()
        .map(|r| {
            let updated_at: DateTime<Utc> = r.try_get("updated_at").unwrap_or_else(|_| Utc::now());
            json!({
                "placeId": r.try_get::<String, _>("place_id").unwrap_or_default(),
                "placeName": r.try_get::<String, _>("place_name").unwrap_or_default(),
                "status": r.try_get::<String, _>("status").unwrap_or_default(),
                "version": r.try_get::<i32, _>("version").unwrap_or(1),
                "authorId": r.try_get::<Option<String>, _>("author_id").ok().flatten(),
                "reviewNote": r.try_get::<Option<String>, _>("review_note").ok().flatten(),
                "updatedAt": updated_at.to_rfc3339(),
            })
        })
        .collect();

    let reports: Vec<Value> = report_rows
        .into_iter()
        .map(|r| {
            let created_at: DateTime<Utc> = r.try_get("created_at").unwrap_or_else(|_| Utc::now());
            json!({
                "id": r.try_get::<String, _>("id").unwrap_or_default(),
                "targetType": r.try_get::<String, _>("target_type").unwrap_or_default(),
                "targetId": r.try_get::<String, _>("target_id").unwrap_or_default(),
                "reason": r.try_get::<String, _>("reason").unwrap_or_default(),
                "details": r.try_get::<Option<String>, _>("details").ok().flatten(),
                "status": r.try_get::<String, _>("status").unwrap_or_default(),
                "createdAt": created_at.to_rfc3339(),
            })
        })
        .collect();

    attach_rl(
        api_json(
            StatusCode::OK,
            json!({
                "posts": posts,
                "placeContents": place_contents,
                "reports": reports,
            }),
        ),
        600,
        rl,
    )
}

// ---------------------------------------------------------------------------
// 8-16. Notifications & Push routes
// ---------------------------------------------------------------------------

fn notification_category_kinds(category: &str) -> Option<&'static [&'static str]> {
    match category {
        "all" => None,
        "role" => Some(&["role_changed"]),
        "trip" => Some(&[
            "trip_member_joined",
            "trip_member_role_changed",
            "trip_member_removed",
            "trip_itinerary_updated",
            "proposal_created",
            "proposal_approved",
            "proposal_rejected",
        ]),
        "moderation" => Some(&[
            "moderation_post_approved",
            "moderation_post_rejected",
            "moderation_post_published",
            "moderation_post_unpublished",
            "moderation_place_approved",
            "moderation_place_rejected",
            "moderation_place_published",
            "moderation_place_unpublished",
        ]),
        "social" => Some(&[
            "blog_comment",
            "feedback_replied",
            "feedback_status_changed",
        ]),
        "reminder" => Some(&[
            "before_stop",
            "eve_early",
            "morning_summary",
            "departure",
            "overdue_checkin",
        ]),
        "system" => Some(&["test", "system"]),
        _ => Some(&[]),
    }
}

fn row_to_notification_json(r: &sqlx::postgres::PgRow) -> Value {
    let read_at: Option<DateTime<Utc>> = r.try_get("read_at").ok().flatten();
    let created_at: DateTime<Utc> = r.try_get("created_at").unwrap_or_else(|_| Utc::now());
    json!({
        "id": r.try_get::<String, _>("id").unwrap_or_default(),
        "userId": r.try_get::<String, _>("user_id").unwrap_or_default(),
        "tripId": r.try_get::<Option<String>, _>("trip_id").ok().flatten(),
        "stopId": r.try_get::<Option<String>, _>("stop_id").ok().flatten(),
        "kind": r.try_get::<String, _>("kind").unwrap_or_default(),
        "title": r.try_get::<String, _>("title").unwrap_or_default(),
        "body": r.try_get::<String, _>("body").unwrap_or_default(),
        "url": r.try_get::<Option<String>, _>("url").ok().flatten(),
        "readAt": read_at.map(|d| d.to_rfc3339()),
        "createdAt": created_at.to_rfc3339(),
    })
}

async fn handle_notifications_list(req: Request) -> Response {
    let state = get_state().await;
    let rl = match enforce_rate_limit(&state, "notifications.list", req.headers(), 600, 60).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let user = match require_auth(&state, req.headers()).await {
        Ok(u) => u,
        Err(r) => return attach_rl(r, 600, rl),
    };

    let limit: i64 = match query_param(req.uri(), "limit") {
        Some(s) => match s.parse::<i64>() {
            Ok(n) if (1..=100).contains(&n) => n,
            _ => {
                return attach_rl(
                    api_error(
                        StatusCode::BAD_REQUEST,
                        "VALIDATION_ERROR",
                        "Tham số lọc thông báo không hợp lệ.",
                    ),
                    600,
                    rl,
                );
            }
        },
        None => 40,
    };
    let category = query_param(req.uri(), "category").unwrap_or_else(|| "all".to_string());
    if !matches!(
        category.as_str(),
        "all" | "role" | "trip" | "moderation" | "social" | "reminder" | "system"
    ) {
        return attach_rl(
            api_error(
                StatusCode::BAD_REQUEST,
                "VALIDATION_ERROR",
                "Tham số lọc thông báo không hợp lệ.",
            ),
            600,
            rl,
        );
    }
    let unread_only = match query_param(req.uri(), "unreadOnly").as_deref() {
        None | Some("false") => false,
        Some("true") => true,
        Some(_) => {
            return attach_rl(
                api_error(
                    StatusCode::BAD_REQUEST,
                    "VALIDATION_ERROR",
                    "Tham số lọc thông báo không hợp lệ.",
                ),
                600,
                rl,
            );
        }
    };

    let unread_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)::bigint FROM notifications WHERE user_id = $1 AND read_at IS NULL",
    )
    .bind(&user.id)
    .fetch_one(state.pool())
    .await
    .unwrap_or(0);

    let kinds = notification_category_kinds(&category);
    let rows = if let Some(kind_list) = kinds {
        let kinds_vec: Vec<String> = kind_list.iter().map(|s| s.to_string()).collect();
        sqlx::query(
            r#"
            SELECT id, user_id, trip_id, stop_id, kind, title, body, url, read_at, created_at
            FROM notifications
            WHERE user_id = $1
              AND kind = ANY($2)
              AND ($3 = false OR read_at IS NULL)
            ORDER BY created_at DESC
            LIMIT $4
            "#,
        )
        .bind(&user.id)
        .bind(&kinds_vec)
        .bind(unread_only)
        .bind(limit)
        .fetch_all(state.pool())
        .await
        .unwrap_or_default()
    } else {
        sqlx::query(
            r#"
            SELECT id, user_id, trip_id, stop_id, kind, title, body, url, read_at, created_at
            FROM notifications
            WHERE user_id = $1
              AND ($2 = false OR read_at IS NULL)
            ORDER BY created_at DESC
            LIMIT $3
            "#,
        )
        .bind(&user.id)
        .bind(unread_only)
        .bind(limit)
        .fetch_all(state.pool())
        .await
        .unwrap_or_default()
    };

    let notifications: Vec<Value> = rows.iter().map(row_to_notification_json).collect();
    attach_rl(
        api_json(
            StatusCode::OK,
            json!({
                "notifications": notifications,
                "unreadCount": unread_count,
            }),
        ),
        600,
        rl,
    )
}

async fn handle_notification_mark_read(req: Request, id: String) -> Response {
    let state = get_state().await;
    let headers = req.headers().clone();
    let method = req.method().clone();
    let rl = match enforce_rate_limit(&state, "notifications.read", &headers, 600, 60).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    if let Err(r) = check_csrf(&headers, &method, &state.config.web_app_url) {
        return attach_rl(r, 600, rl);
    }
    let user = match require_auth(&state, &headers).await {
        Ok(u) => u,
        Err(r) => return attach_rl(r, 600, rl),
    };

    let row = match sqlx::query(
        r#"
        UPDATE notifications SET read_at = now()
        WHERE id = $1 AND user_id = $2
        RETURNING id, user_id, trip_id, stop_id, kind, title, body, url, read_at, created_at
        "#,
    )
    .bind(&id)
    .bind(&user.id)
    .fetch_optional(state.pool())
    .await
    {
        Ok(Some(r)) => r,
        Ok(None) => {
            return attach_rl(
                api_error(
                    StatusCode::NOT_FOUND,
                    "NOT_FOUND",
                    "Không tìm thấy thông báo.",
                ),
                600,
                rl,
            );
        }
        Err(_) => return attach_rl(db_err_response(), 600, rl),
    };

    attach_rl(
        api_json(
            StatusCode::OK,
            json!({ "notification": row_to_notification_json(&row) }),
        ),
        600,
        rl,
    )
}

pub(crate) const DEFAULT_REMINDER_ENABLED: bool = true;
pub(crate) const DEFAULT_BEFORE_STOP_ENABLED: bool = true;
pub(crate) const DEFAULT_BEFORE_STOP_MINUTES: i64 = 30;
pub(crate) const DEFAULT_DEPARTURE_ENABLED: bool = true;
pub(crate) const DEFAULT_QUIET_HOURS_ENABLED: bool = true;
pub(crate) const DEFAULT_QUIET_HOURS_START_MINUTES: i32 = 22 * 60;
pub(crate) const DEFAULT_QUIET_HOURS_END_MINUTES: i32 = 6 * 60;
pub(crate) const DEFAULT_ALLOW_EARLY_SUNRISE_IN_QUIET_HOURS: bool = true;

pub(crate) fn parse_hhmm_minutes(s: &str) -> Option<i32> {
    let trimmed = s.trim();
    if trimmed.len() != 5 || trimmed.as_bytes()[2] != b':' {
        return None;
    }
    let (h_str, m_str) = trimmed.split_once(':')?;
    if !h_str.bytes().all(|b| b.is_ascii_digit()) || !m_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let h: i32 = h_str.parse().ok()?;
    let m: i32 = m_str.parse().ok()?;
    if (0..=23).contains(&h) && (0..=59).contains(&m) {
        Some(h * 60 + m)
    } else {
        None
    }
}

fn format_hhmm_minutes(mins: i32) -> String {
    format!("{:02}:{:02}", mins / 60, mins % 60)
}

fn default_reminder_settings() -> Value {
    json!({
        "enabled": DEFAULT_REMINDER_ENABLED,
        "beforeStopEnabled": DEFAULT_BEFORE_STOP_ENABLED,
        "beforeStopMinutes": DEFAULT_BEFORE_STOP_MINUTES,
        "eveEarlyEnabled": true,
        "morningSummaryEnabled": true,
        "departureEnabled": DEFAULT_DEPARTURE_ENABLED,
        "overdueCheckinEnabled": true,
        "maxPerDay": 4,
        "quietHoursEnabled": DEFAULT_QUIET_HOURS_ENABLED,
        "quietHoursStart": format_hhmm_minutes(DEFAULT_QUIET_HOURS_START_MINUTES),
        "quietHoursEnd": format_hhmm_minutes(DEFAULT_QUIET_HOURS_END_MINUTES),
        "allowEarlySunriseInQuietHours": DEFAULT_ALLOW_EARLY_SUNRISE_IN_QUIET_HOURS,
        "mutedTripIds": [],
    })
}

async fn get_reminder_preferences(pool: &sqlx::PgPool, user_id: &str) -> Value {
    let mut base = default_reminder_settings();
    if let Ok(Some(settings)) = sqlx::query_scalar::<_, Value>(
        "SELECT settings FROM user_reminder_preferences WHERE user_id = $1 LIMIT 1",
    )
    .bind(user_id)
    .fetch_optional(pool)
    .await
        && let (Some(base_obj), Some(patch_obj)) = (base.as_object_mut(), settings.as_object())
    {
        for (k, v) in patch_obj {
            base_obj.insert(k.clone(), v.clone());
        }
    }
    base
}

async fn handle_notifications_prefs_get(req: Request) -> Response {
    let state = get_state().await;
    let rl = match enforce_rate_limit(
        &state,
        "notifications.preferences.get",
        req.headers(),
        600,
        60,
    )
    .await
    {
        Ok(v) => v,
        Err(r) => return r,
    };
    let user = match require_auth(&state, req.headers()).await {
        Ok(u) => u,
        Err(r) => return attach_rl(r, 600, rl),
    };

    let settings = get_reminder_preferences(state.pool(), &user.id).await;
    let push_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*)::bigint FROM push_subscriptions WHERE user_id = $1")
            .bind(&user.id)
            .fetch_one(state.pool())
            .await
            .unwrap_or(0);
    let vapid_pub = std::env::var("VAPID_PUBLIC_KEY")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    attach_rl(
        api_json(
            StatusCode::OK,
            json!({
                "settings": settings,
                "pushSubscriptionCount": push_count,
                "vapidPublicKey": vapid_pub,
            }),
        ),
        600,
        rl,
    )
}

async fn handle_notifications_prefs_patch(req: Request) -> Response {
    let state = get_state().await;
    let headers = req.headers().clone();
    let method = req.method().clone();
    let rl = match enforce_rate_limit(
        &state,
        "notifications.preferences.update",
        &headers,
        600,
        60,
    )
    .await
    {
        Ok(v) => v,
        Err(r) => return r,
    };
    if let Err(r) = check_csrf(&headers, &method, &state.config.web_app_url) {
        return attach_rl(r, 600, rl);
    }
    let user = match require_auth(&state, &headers).await {
        Ok(u) => u,
        Err(r) => return attach_rl(r, 600, rl),
    };
    let body = match read_json_body(req).await {
        Ok(b) => b,
        Err(r) => return attach_rl(r, 600, rl),
    };
    let Some(patch_obj) = body.as_object() else {
        return attach_rl(
            api_error(
                StatusCode::BAD_REQUEST,
                "VALIDATION_ERROR",
                "Dữ liệu cài đặt không hợp lệ.",
            ),
            600,
            rl,
        );
    };

    let mut merged = get_reminder_preferences(state.pool(), &user.id).await;
    if let Some(obj) = merged.as_object_mut() {
        for (k, v) in patch_obj {
            if !obj.contains_key(k) {
                continue;
            }
            match k.as_str() {
                "enabled"
                | "beforeStopEnabled"
                | "eveEarlyEnabled"
                | "morningSummaryEnabled"
                | "departureEnabled"
                | "overdueCheckinEnabled"
                | "quietHoursEnabled"
                | "allowEarlySunriseInQuietHours" => {
                    let Some(b) = v.as_bool() else {
                        return attach_rl(
                            api_error(
                                StatusCode::BAD_REQUEST,
                                "VALIDATION_ERROR",
                                &format!("Trường {k} phải là giá trị boolean."),
                            ),
                            600,
                            rl,
                        );
                    };
                    obj.insert(k.clone(), Value::Bool(b));
                }
                "beforeStopMinutes" => {
                    let Some(n) = v.as_i64().filter(|n| (5..=180).contains(n)) else {
                        return attach_rl(
                            api_error(
                                StatusCode::BAD_REQUEST,
                                "VALIDATION_ERROR",
                                "beforeStopMinutes phải nằm trong khoảng 5 đến 180 phút.",
                            ),
                            600,
                            rl,
                        );
                    };
                    obj.insert(k.clone(), json!(n));
                }
                "maxPerDay" => {
                    let Some(n) = v.as_i64().filter(|n| (1..=20).contains(n)) else {
                        return attach_rl(
                            api_error(
                                StatusCode::BAD_REQUEST,
                                "VALIDATION_ERROR",
                                "maxPerDay phải nằm trong khoảng 1 đến 20.",
                            ),
                            600,
                            rl,
                        );
                    };
                    obj.insert(k.clone(), json!(n));
                }
                "quietHoursStart" | "quietHoursEnd" => {
                    let Some(mins) = v.as_str().and_then(parse_hhmm_minutes) else {
                        return attach_rl(
                            api_error(
                                StatusCode::BAD_REQUEST,
                                "VALIDATION_ERROR",
                                &format!("{k} phải đúng định dạng HH:MM (00:00 đến 23:59)."),
                            ),
                            600,
                            rl,
                        );
                    };
                    obj.insert(k.clone(), Value::String(format_hhmm_minutes(mins)));
                }
                "mutedTripIds" => {
                    let Some(arr) = v.as_array().filter(|a| a.len() <= 100) else {
                        return attach_rl(
                            api_error(
                                StatusCode::BAD_REQUEST,
                                "VALIDATION_ERROR",
                                "mutedTripIds phải là mảng tối đa 100 mã chuyến đi.",
                            ),
                            600,
                            rl,
                        );
                    };
                    let mut cleaned = Vec::with_capacity(arr.len());
                    for item in arr {
                        let Some(s) = item
                            .as_str()
                            .map(str::trim)
                            .filter(|s| !s.is_empty() && s.len() <= 128)
                        else {
                            return attach_rl(
                                api_error(
                                    StatusCode::BAD_REQUEST,
                                    "VALIDATION_ERROR",
                                    "Mỗi phần tử trong mutedTripIds phải là chuỗi hợp lệ.",
                                ),
                                600,
                                rl,
                            );
                        };
                        cleaned.push(Value::String(s.to_string()));
                    }
                    obj.insert(k.clone(), Value::Array(cleaned));
                }
                _ => {
                    obj.insert(k.clone(), v.clone());
                }
            }
        }
    }

    if sqlx::query(
        r#"
        INSERT INTO user_reminder_preferences (user_id, settings, updated_at)
        VALUES ($1, $2, now())
        ON CONFLICT (user_id) DO UPDATE SET settings = $2, updated_at = now()
        "#,
    )
    .bind(&user.id)
    .bind(&merged)
    .execute(state.pool())
    .await
    .is_err()
    {
        return attach_rl(db_err_response(), 600, rl);
    }

    attach_rl(
        api_json(StatusCode::OK, json!({ "settings": merged })),
        600,
        rl,
    )
}

async fn handle_notifications_read_all(req: Request) -> Response {
    let state = get_state().await;
    let headers = req.headers().clone();
    let method = req.method().clone();
    let rl = match enforce_rate_limit(&state, "notifications.read_all", &headers, 600, 60).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    if let Err(r) = check_csrf(&headers, &method, &state.config.web_app_url) {
        return attach_rl(r, 600, rl);
    }
    let user = match require_auth(&state, &headers).await {
        Ok(u) => u,
        Err(r) => return attach_rl(r, 600, rl),
    };

    let res = sqlx::query(
        "UPDATE notifications SET read_at = now() WHERE user_id = $1 AND read_at IS NULL",
    )
    .bind(&user.id)
    .execute(state.pool())
    .await;
    let updated_count = match res {
        Ok(r) => r.rows_affected(),
        Err(_) => return attach_rl(db_err_response(), 600, rl),
    };

    attach_rl(
        api_json(StatusCode::OK, json!({ "updatedCount": updated_count })),
        600,
        rl,
    )
}

async fn handle_notifications_stream(req: Request) -> Response {
    let state = get_state().await;
    let rl = match enforce_rate_limit(&state, "notifications.stream", req.headers(), 600, 60).await
    {
        Ok(v) => v,
        Err(r) => return r,
    };
    let user = match require_auth(&state, req.headers()).await {
        Ok(u) => u,
        Err(r) => return attach_rl(r, 600, rl),
    };
    if let Err(r) = verify_realtime_origin(req.headers(), &state.config.web_app_url) {
        return attach_rl(r, 600, rl);
    }

    let user_id = user.id.clone();
    let rx = state.realtime_tx.subscribe();
    let initial = stream::once(async move {
        Ok::<Event, Infallible>(
            Event::default()
                .event("connected")
                .data(json!({ "userId": user_id }).to_string()),
        )
    });
    let target_channel = format!("user:{}", user.id);
    let updates = BroadcastStream::new(rx).filter_map(move |msg| {
        let target_channel = target_channel.clone();
        async move { crate::services::realtime::sse_event_from_broadcast(msg, &target_channel) }
    });

    let sse = Sse::new(initial.chain(updates)).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_millis(DEFAULT_REALTIME_HEARTBEAT_MS))
            .text("heartbeat"),
    );
    let mut res = sse.into_response();
    apply_security_headers(res.headers_mut(), false);
    res.headers_mut().insert(
        HeaderName::from_static("cache-control"),
        HeaderValue::from_static("no-cache, no-transform"),
    );
    res.headers_mut().insert(
        HeaderName::from_static("x-accel-buffering"),
        HeaderValue::from_static("no"),
    );
    attach_rl(res, 600, rl)
}

async fn handle_notifications_test(req: Request) -> Response {
    let state = get_state().await;
    let headers = req.headers().clone();
    let method = req.method().clone();
    let rl = match enforce_rate_limit(&state, "notifications.test", &headers, 600, 60).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    if let Err(r) = check_csrf(&headers, &method, &state.config.web_app_url) {
        return attach_rl(r, 600, rl);
    }
    let user = match require_auth(&state, &headers).await {
        Ok(u) => u,
        Err(r) => return attach_rl(r, 600, rl),
    };

    let id = Uuid::new_v4().to_string();
    let singleton_key = format!("test:{}:{}", user.id, id);
    let now = Utc::now();
    let title = "Thông báo thử từ Trip-Tracker";
    let body = "Hệ thống thông báo thời gian thực đang hoạt động bình thường.";

    let row = match sqlx::query(
        r#"
        INSERT INTO notifications (id, user_id, singleton_key, kind, title, body, url, created_at)
        VALUES ($1, $2, $3, 'test', $4, $5, '/me', $6)
        RETURNING id, user_id, trip_id, stop_id, kind, title, body, url, read_at, created_at
        "#,
    )
    .bind(&id)
    .bind(&user.id)
    .bind(&singleton_key)
    .bind(title)
    .bind(body)
    .bind(now)
    .fetch_one(state.pool())
    .await
    {
        Ok(r) => r,
        Err(_) => return attach_rl(db_err_response(), 600, rl),
    };

    let dto = row_to_notification_json(&row);
    crate::services::realtime::publish(
        &state,
        crate::services::realtime::RealtimeEnvelope::new(
            format!("user:{}", user.id),
            "notification",
            dto.clone(),
        ),
    );
    let push_report = crate::services::push::deliver_to_user(
        state.pool(),
        &user.id,
        &crate::services::push::PushPayload {
            title: title.to_string(),
            body: body.to_string(),
            url: "/me".to_string(),
            tag: "tt-test".to_string(),
        },
    )
    .await;

    let system_notify_email = crate::mail::system_notify_email();
    let mut email_delivery = if crate::mail::system_email_notify_enabled() {
        crate::mail::configured_mail_driver()
    } else {
        "disabled"
    };
    let mut email_sent_count = 0_usize;

    if crate::mail::system_email_notify_enabled() {
        let action_url = format!("{}/trips", state.config.web_app_url.trim_end_matches('/'));
        let (email_subject, email_text, email_html) =
            crate::mail::build_system_notify_email("test", title, body, &action_url);
        let mut recipients = vec![system_notify_email.clone()];
        let user_email_trimmed = user.email.trim();
        if crate::mail::is_valid_email_addr(user_email_trimmed)
            && !user_email_trimmed.eq_ignore_ascii_case(&system_notify_email)
        {
            recipients.push(user_email_trimmed.to_string());
        }
        for recipient in recipients {
            match crate::mail::send_email(
                &state,
                &recipient,
                &email_subject,
                &email_text,
                &email_html,
            )
            .await
            {
                Ok(delivery) => {
                    email_delivery = delivery.as_str();
                    email_sent_count += 1;
                }
                Err(err) => {
                    tracing::warn!(
                        recipient = %recipient,
                        error = %err,
                        "failed to send test notification email"
                    );
                }
            }
        }
    }

    attach_rl(
        api_json(
            StatusCode::CREATED,
            json!({
                "notification": dto,
                "pushDelivered": push_report.delivered,
                "emailDelivery": email_delivery,
                "emailSentCount": email_sent_count,
                "systemNotifyEmail": system_notify_email,
            }),
        ),
        600,
        rl,
    )
}

fn is_safe_web_push_endpoint(raw_url: &str) -> bool {
    crate::shared::is_safe_web_push_endpoint(raw_url)
}

async fn handle_push_subscriptions_post(req: Request) -> Response {
    let state = get_state().await;
    let headers = req.headers().clone();
    let method = req.method().clone();
    let rl = match enforce_rate_limit(&state, "push.subscriptions.create", &headers, 600, 60).await
    {
        Ok(v) => v,
        Err(r) => return r,
    };
    if let Err(r) = check_csrf(&headers, &method, &state.config.web_app_url) {
        return attach_rl(r, 600, rl);
    }
    let user = match require_auth(&state, &headers).await {
        Ok(u) => u,
        Err(r) => return attach_rl(r, 600, rl),
    };
    let ua = extract_user_agent(&headers).map(|s| s.chars().take(250).collect::<String>());
    let body = match read_json_body(req).await {
        Ok(b) => b,
        Err(r) => return attach_rl(r, 600, rl),
    };

    let endpoint = body
        .get("endpoint")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let p256dh = body
        .pointer("/keys/p256dh")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let auth_key = body
        .pointer("/keys/auth")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();

    if endpoint.len() < 10 || endpoint.len() > 2048 || !is_safe_web_push_endpoint(&endpoint) {
        return attach_rl(
            api_error(
                StatusCode::BAD_REQUEST,
                "VALIDATION_ERROR",
                "Endpoint Web Push phải là địa chỉ HTTPS công cộng hợp lệ.",
            ),
            600,
            rl,
        );
    }
    if p256dh.len() < 10 || p256dh.len() > 512 {
        return attach_rl(
            api_error(
                StatusCode::BAD_REQUEST,
                "VALIDATION_ERROR",
                "Thiếu khóa p256dh.",
            ),
            600,
            rl,
        );
    }
    if auth_key.len() < 6 || auth_key.len() > 256 {
        return attach_rl(
            api_error(
                StatusCode::BAD_REQUEST,
                "VALIDATION_ERROR",
                "Thiếu khóa auth.",
            ),
            600,
            rl,
        );
    }

    let id = Uuid::new_v4().to_string();
    let row = match sqlx::query(
        r#"
        INSERT INTO push_subscriptions (id, user_id, endpoint, p256dh, auth, user_agent, created_at, updated_at)
        VALUES ($1, $2, $3, $4, $5, $6, now(), now())
        ON CONFLICT (endpoint) DO UPDATE
        SET user_id = $2, p256dh = $4, auth = $5, user_agent = $6, updated_at = now()
        RETURNING id, endpoint
        "#,
    )
    .bind(&id)
    .bind(&user.id)
    .bind(&endpoint)
    .bind(&p256dh)
    .bind(&auth_key)
    .bind(&ua)
    .fetch_one(state.pool())
    .await
    {
        Ok(r) => r,
        Err(_) => return attach_rl(db_err_response(), 600, rl),
    };

    attach_rl(
        api_json(
            StatusCode::CREATED,
            json!({
                "subscription": {
                    "id": row.try_get::<String, _>("id").unwrap_or_default(),
                    "endpoint": row.try_get::<String, _>("endpoint").unwrap_or_default(),
                }
            }),
        ),
        600,
        rl,
    )
}

async fn handle_push_subscriptions_delete(req: Request) -> Response {
    let state = get_state().await;
    let headers = req.headers().clone();
    let method = req.method().clone();
    let rl = match enforce_rate_limit(&state, "push.subscriptions.delete", &headers, 600, 60).await
    {
        Ok(v) => v,
        Err(r) => return r,
    };
    if let Err(r) = check_csrf(&headers, &method, &state.config.web_app_url) {
        return attach_rl(r, 600, rl);
    }
    let user = match require_auth(&state, &headers).await {
        Ok(u) => u,
        Err(r) => return attach_rl(r, 600, rl),
    };
    let body = match read_json_body(req).await {
        Ok(b) => b,
        Err(r) => return attach_rl(r, 600, rl),
    };

    let endpoint = body
        .get("endpoint")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if endpoint.len() < 10 || endpoint.len() > 2048 {
        return attach_rl(
            api_error(
                StatusCode::BAD_REQUEST,
                "VALIDATION_ERROR",
                "Endpoint Web Push không hợp lệ.",
            ),
            600,
            rl,
        );
    }

    let deleted =
        match sqlx::query("DELETE FROM push_subscriptions WHERE user_id = $1 AND endpoint = $2")
            .bind(&user.id)
            .bind(&endpoint)
            .execute(state.pool())
            .await
        {
            Ok(r) => r.rows_affected() > 0,
            Err(_) => return attach_rl(db_err_response(), 600, rl),
        };

    attach_rl(
        api_json(StatusCode::OK, json!({ "deleted": deleted })),
        600,
        rl,
    )
}

// ---------------------------------------------------------------------------
// 17-18. Realtime routes
// ---------------------------------------------------------------------------

fn is_safe_channel_segment(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

async fn handle_realtime_stream(req: Request) -> Response {
    let state = get_state().await;
    let rl = match enforce_rate_limit(&state, "realtime.stream", req.headers(), 600, 60).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    if let Err(r) = verify_realtime_origin(req.headers(), &state.config.web_app_url) {
        return attach_rl(r, 600, rl);
    }

    let raw_channel = query_param(req.uri(), "channel").unwrap_or_default();
    let trimmed = raw_channel.trim();
    if trimmed.is_empty() || trimmed.len() > 180 {
        return attach_rl(
            api_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Kênh realtime không hợp lệ.",
            ),
            600,
            rl,
        );
    }

    let subscribe_channel: String;
    let mut user_id: Option<String> = None;

    if trimmed == "moderation:queue" {
        let user = match authenticate_request(&state, req.headers()).await {
            Some(u) => u,
            None => {
                return attach_rl(
                    api_error(
                        StatusCode::UNAUTHORIZED,
                        "UNAUTHORIZED",
                        "Vui lòng đăng nhập để kết nối kênh realtime.",
                    ),
                    600,
                    rl,
                );
            }
        };
        if let Err(r) = require_roles(
            &user,
            &["moderator", "admin"],
            "Bạn không có quyền truy cập hàng đợi kiểm duyệt.",
        ) {
            return attach_rl(r, 600, rl);
        }
        user_id = Some(user.id);
        subscribe_channel = "moderation:queue".to_string();
    } else if let Some((prefix, val)) = trimmed.split_once(':')
        && is_safe_channel_segment(val)
    {
        match prefix {
            "share" => {
                let mut hasher = Sha256::new();
                hasher.update(val.as_bytes());
                let token_hash = hex::encode(hasher.finalize());

                let link = sqlx::query(
                    "SELECT trip_id, revoked_at, expires_at, max_uses, use_count FROM share_links WHERE token_hash = $1 LIMIT 1",
                )
                .bind(&token_hash)
                .fetch_optional(state.pool())
                .await
                .ok()
                .flatten();

                if let Some(l) = link {
                    let revoked: Option<DateTime<Utc>> = l.try_get("revoked_at").ok().flatten();
                    let expires: DateTime<Utc> =
                        l.try_get("expires_at").unwrap_or_else(|_| Utc::now());
                    let max_uses: Option<i32> = l.try_get("max_uses").ok().flatten();
                    let use_count: i32 = l.try_get("use_count").unwrap_or(0);
                    let trip_id: String = l.try_get("trip_id").unwrap_or_default();
                    if revoked.is_some() {
                        return attach_rl(
                            api_error(
                                StatusCode::GONE,
                                "NOT_FOUND",
                                "Liên kết chia sẻ đã bị thu hồi.",
                            ),
                            600,
                            rl,
                        );
                    }
                    if expires <= Utc::now() {
                        return attach_rl(
                            api_error(
                                StatusCode::GONE,
                                "NOT_FOUND",
                                "Liên kết chia sẻ đã hết hạn.",
                            ),
                            600,
                            rl,
                        );
                    }
                    if let Some(m) = max_uses
                        && use_count >= m
                    {
                        return attach_rl(
                            api_error(
                                StatusCode::GONE,
                                "NOT_FOUND",
                                "Liên kết chia sẻ đã đạt giới hạn lượt sử dụng.",
                            ),
                            600,
                            rl,
                        );
                    }
                    let exists: Option<String> = sqlx::query_scalar(
                        "SELECT id FROM trips WHERE id = $1 AND deleted_at IS NULL LIMIT 1",
                    )
                    .bind(&trip_id)
                    .fetch_optional(state.pool())
                    .await
                    .ok()
                    .flatten();
                    if exists.is_none() {
                        return attach_rl(
                            api_error(
                                StatusCode::NOT_FOUND,
                                "NOT_FOUND",
                                "Không tìm thấy chuyến đi được chia sẻ.",
                            ),
                            600,
                            rl,
                        );
                    }
                    subscribe_channel = format!("trip:{trip_id}");
                } else {
                    let trip_row = sqlx::query(
                        "SELECT id, visibility FROM trips WHERE share_token_hash = $1 AND deleted_at IS NULL LIMIT 1",
                    )
                    .bind(&token_hash)
                    .fetch_optional(state.pool())
                    .await
                    .ok()
                    .flatten();
                    let Some(tr) = trip_row else {
                        return attach_rl(
                            api_error(
                                StatusCode::NOT_FOUND,
                                "NOT_FOUND",
                                "Liên kết chia sẻ không tồn tại hoặc đã bị tắt.",
                            ),
                            600,
                            rl,
                        );
                    };
                    let vis: String = tr.try_get("visibility").unwrap_or_default();
                    if vis != "link" && vis != "public" {
                        return attach_rl(
                            api_error(
                                StatusCode::NOT_FOUND,
                                "NOT_FOUND",
                                "Liên kết chia sẻ không tồn tại hoặc đã bị tắt.",
                            ),
                            600,
                            rl,
                        );
                    }
                    let tid: String = tr.try_get("id").unwrap_or_default();
                    subscribe_channel = format!("trip:{tid}");
                }
            }
            "user" => {
                let user = match authenticate_request(&state, req.headers()).await {
                    Some(u) => u,
                    None => {
                        return attach_rl(
                            api_error(
                                StatusCode::UNAUTHORIZED,
                                "UNAUTHORIZED",
                                "Vui lòng đăng nhập để kết nối kênh realtime.",
                            ),
                            600,
                            rl,
                        );
                    }
                };
                if user.id != val {
                    return attach_rl(
                        api_error(
                            StatusCode::NOT_FOUND,
                            "NOT_FOUND",
                            "Không tìm thấy kênh người dùng.",
                        ),
                        600,
                        rl,
                    );
                }
                user_id = Some(user.id);
                subscribe_channel = format!("user:{val}");
            }
            "trip" => {
                let user = match authenticate_request(&state, req.headers()).await {
                    Some(u) => u,
                    None => {
                        return attach_rl(
                            api_error(
                                StatusCode::UNAUTHORIZED,
                                "UNAUTHORIZED",
                                "Vui lòng đăng nhập để kết nối kênh realtime.",
                            ),
                            600,
                            rl,
                        );
                    }
                };
                let trip_access = sqlx::query_scalar::<_, String>(
                    r#"
                    SELECT t.id FROM trips t
                    LEFT JOIN trip_members m ON m.trip_id = t.id AND m.user_id = $2
                    WHERE t.id = $1 AND t.deleted_at IS NULL
                      AND (t.owner_id = $2 OR m.user_id IS NOT NULL OR t.visibility = 'public')
                    LIMIT 1
                    "#,
                )
                .bind(val)
                .bind(&user.id)
                .fetch_optional(state.pool())
                .await
                .ok()
                .flatten();
                if trip_access.is_none() {
                    return attach_rl(
                        api_error(
                            StatusCode::NOT_FOUND,
                            "NOT_FOUND",
                            "Không tìm thấy chuyến đi hoặc bạn không có quyền truy cập.",
                        ),
                        600,
                        rl,
                    );
                }
                user_id = Some(user.id);
                subscribe_channel = format!("trip:{val}");
            }
            _ => {
                return attach_rl(
                    api_error(
                        StatusCode::NOT_FOUND,
                        "NOT_FOUND",
                        "Kênh realtime không hợp lệ.",
                    ),
                    600,
                    rl,
                );
            }
        }
    } else {
        return attach_rl(
            api_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Kênh realtime không hợp lệ.",
            ),
            600,
            rl,
        );
    }

    let rx = state.realtime_tx.subscribe();
    let ch_init = subscribe_channel.clone();
    let initial = stream::once(async move {
        Ok::<Event, Infallible>(
            Event::default()
                .event("connected")
                .data(json!({ "channel": ch_init, "userId": user_id }).to_string()),
        )
    });
    let updates = BroadcastStream::new(rx).filter_map(move |msg| {
        let target_channel = subscribe_channel.clone();
        async move { crate::services::realtime::sse_event_from_broadcast(msg, &target_channel) }
    });

    let sse = Sse::new(initial.chain(updates)).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_millis(DEFAULT_REALTIME_HEARTBEAT_MS))
            .text("heartbeat"),
    );
    let mut res = sse.into_response();
    apply_security_headers(res.headers_mut(), false);
    res.headers_mut().insert(
        HeaderName::from_static("cache-control"),
        HeaderValue::from_static("no-cache, no-transform"),
    );
    res.headers_mut().insert(
        HeaderName::from_static("x-accel-buffering"),
        HeaderValue::from_static("no"),
    );
    attach_rl(res, 600, rl)
}

async fn handle_realtime_messages(req: Request) -> Response {
    let state = get_state().await;
    let headers = req.headers().clone();
    let method = req.method().clone();
    let rl = match enforce_rate_limit(&state, "realtime.messages", &headers, 600, 60).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    if let Err(r) = check_csrf(&headers, &method, &state.config.web_app_url) {
        return attach_rl(r, 600, rl);
    }
    let user = match require_auth(&state, &headers).await {
        Ok(u) => u,
        Err(r) => return attach_rl(r, 600, rl),
    };
    if let Err(r) = verify_realtime_origin(&headers, &state.config.web_app_url) {
        return attach_rl(r, 600, rl);
    }

    if let Some(len_hdr) = headers.get("content-length").and_then(|v| v.to_str().ok())
        && let Ok(len) = len_hdr.parse::<usize>()
        && len > MAX_REALTIME_MESSAGE_BYTES
    {
        return attach_rl(
            api_error(
                StatusCode::PAYLOAD_TOO_LARGE,
                "VALIDATION_ERROR",
                "Thông điệp vượt quá kích thước 4096 bytes.",
            ),
            600,
            rl,
        );
    }

    let bytes = match to_bytes(req.into_body(), MAX_REALTIME_MESSAGE_BYTES).await {
        Ok(b) => b,
        Err(_) => {
            return attach_rl(
                api_error(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "VALIDATION_ERROR",
                    "Thông điệp vượt quá kích thước 4096 bytes.",
                ),
                600,
                rl,
            );
        }
    };

    let now_ms = Utc::now().timestamp_millis();
    {
        let mut map = realtime_actor_rl().lock().await;
        let entry = map.entry(user.id.clone()).or_default();
        entry.retain(|ts| *ts > now_ms - 10_000);
        if entry.len() >= 30 {
            return attach_rl(
                api_error(
                    StatusCode::TOO_MANY_REQUESTS,
                    "RATE_LIMITED",
                    "Gửi thông điệp realtime quá nhanh.",
                ),
                600,
                rl,
            );
        }
        entry.push(now_ms);
    }

    let decoded: Value = match serde_json::from_slice(&bytes) {
        Ok(v) => v,
        Err(_) => {
            return attach_rl(
                api_error(
                    StatusCode::BAD_REQUEST,
                    "VALIDATION_ERROR",
                    "Thông điệp realtime không hợp lệ.",
                ),
                600,
                rl,
            );
        }
    };

    let msg_type = decoded.get("type").and_then(Value::as_str).unwrap_or("");
    let valid = match msg_type {
        "ping" => true,
        "presence:heartbeat" => decoded
            .get("tripId")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty() && s.trim().len() <= 128),
        "ack" => {
            decoded
                .get("channel")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.trim().is_empty() && s.trim().len() <= 180)
                && decoded
                    .get("lastEventId")
                    .and_then(Value::as_i64)
                    .is_some_and(|n| n >= 0)
        }
        _ => false,
    };

    if !valid {
        return attach_rl(
            api_error(
                StatusCode::BAD_REQUEST,
                "VALIDATION_ERROR",
                "Thông điệp realtime không hợp lệ.",
            ),
            600,
            rl,
        );
    }

    attach_rl(
        api_json(StatusCode::OK, json!({ "ok": true, "parsed": decoded })),
        600,
        rl,
    )
}

// ---------------------------------------------------------------------------
// 19-22. Events & Consent routes
// ---------------------------------------------------------------------------

async fn get_consent_dto(pool: &sqlx::PgPool, user_id: &str) -> Value {
    let row = sqlx::query(
        "SELECT consented, consent_version, consented_at, revoked_at FROM user_event_consents WHERE user_id = $1 LIMIT 1",
    )
    .bind(user_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();

    let Some(r) = row else {
        return json!({
            "consented": false,
            "consentVersion": CURRENT_ANALYTICS_CONSENT_VERSION,
            "consentedAt": null,
            "revokedAt": null,
        });
    };
    let consented: bool = r.try_get("consented").unwrap_or(false);
    let revoked_at: Option<DateTime<Utc>> = r.try_get("revoked_at").ok().flatten();
    let consented_at: Option<DateTime<Utc>> = r.try_get("consented_at").ok().flatten();
    let version: String = r
        .try_get::<String, _>("consent_version")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| CURRENT_ANALYTICS_CONSENT_VERSION.to_string());

    json!({
        "consented": consented && revoked_at.is_none(),
        "consentVersion": version,
        "consentedAt": consented_at.map(|d| d.to_rfc3339()),
        "revokedAt": revoked_at.map(|d| d.to_rfc3339()),
    })
}

async fn has_user_consented(pool: &sqlx::PgPool, user_id: &str) -> bool {
    sqlx::query_scalar::<_, bool>(
        "SELECT (consented = true AND revoked_at IS NULL) FROM user_event_consents WHERE user_id = $1 LIMIT 1",
    )
    .bind(user_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()
    .unwrap_or(false)
}

async fn handle_events_post(req: Request) -> Response {
    let state = get_state().await;
    let headers = req.headers().clone();
    let method = req.method().clone();
    let rl = match enforce_rate_limit(&state, "events.track", &headers, 600, 60).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    if let Err(r) = check_csrf(&headers, &method, &state.config.web_app_url) {
        return attach_rl(r, 600, rl);
    }

    let Some(user) = authenticate_request(&state, &headers).await else {
        let mut res = StatusCode::NO_CONTENT.into_response();
        apply_security_headers(res.headers_mut(), true);
        return attach_rl(res, 600, rl);
    };

    if !has_user_consented(state.pool(), &user.id).await {
        let mut res = StatusCode::NO_CONTENT.into_response();
        apply_security_headers(res.headers_mut(), true);
        return attach_rl(res, 600, rl);
    }

    let body = match read_json_body(req).await {
        Ok(b) => b,
        Err(r) => return attach_rl(r, 600, rl),
    };
    let Some(events) = body.get("events").and_then(Value::as_array) else {
        return attach_rl(
            api_error(
                StatusCode::BAD_REQUEST,
                "VALIDATION_ERROR",
                "Cần ít nhất một sự kiện hợp lệ.",
            ),
            600,
            rl,
        );
    };
    if events.is_empty() || events.len() > 100 {
        return attach_rl(
            api_error(
                StatusCode::BAD_REQUEST,
                "VALIDATION_ERROR",
                "Số lượng sự kiện phải từ 1 đến 100.",
            ),
            600,
            rl,
        );
    }

    let now = Utc::now();
    let today: NaiveDate = now.date_naive();
    let salt_hex: String = match sqlx::query_scalar::<_, String>(
        "SELECT salt_hex FROM analytics_daily_salts WHERE salt_date = $1 LIMIT 1",
    )
    .bind(today)
    .fetch_optional(state.pool())
    .await
    .ok()
    .flatten()
    {
        Some(s) => s,
        None => {
            let new_salt = hex::encode(Uuid::new_v4().as_bytes());
            let _ = sqlx::query(
                "INSERT INTO analytics_daily_salts (salt_date, salt_hex) VALUES ($1, $2) ON CONFLICT (salt_date) DO NOTHING",
            )
            .bind(today)
            .bind(&new_salt)
            .execute(state.pool())
            .await;
            new_salt
        }
    };

    let mut mac = <HmacSha256 as Mac>::new_from_slice(salt_hex.as_bytes())
        .unwrap_or_else(|_| <HmacSha256 as Mac>::new_from_slice(b"fallback").unwrap());
    mac.update(user.session_id.as_bytes());
    let session_bucket = hex::encode(mac.finalize().into_bytes());

    let mut recorded = 0usize;
    for ev in events {
        let domain = ev
            .get("domain")
            .and_then(Value::as_str)
            .unwrap_or("library");
        let event_name = ev
            .get("eventName")
            .and_then(Value::as_str)
            .or_else(|| ev.get("eventType").and_then(Value::as_str))
            .unwrap_or("library.view");
        let target_type = ev
            .get("targetType")
            .and_then(Value::as_str)
            .unwrap_or("place");
        let target_id = ev.get("targetId").and_then(Value::as_str);
        let region_id = ev.get("regionId").and_then(Value::as_str);
        let purpose = ev.get("purpose").and_then(Value::as_str);
        let dwell_ms = ev
            .get("dwellMs")
            .and_then(Value::as_i64)
            .map(|d| d.clamp(0, 600_000) as i32);
        let metadata = ev.get("metadata").cloned().unwrap_or_else(|| json!({}));

        if sqlx::query(
            r#"
            INSERT INTO web_analytics_events
              (id, occurred_at, user_id, session_bucket, domain, event_name, target_type, target_id, region_id, purpose, dwell_ms, metadata)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)
            "#,
        )
        .bind(Uuid::new_v4().to_string())
        .bind(now)
        .bind(&user.id)
        .bind(&session_bucket)
        .bind(domain)
        .bind(event_name)
        .bind(target_type)
        .bind(target_id)
        .bind(region_id)
        .bind(purpose)
        .bind(dwell_ms)
        .bind(&metadata)
        .execute(state.pool())
        .await
        .is_ok()
        {
            recorded += 1;
        }
    }

    attach_rl(
        api_json(StatusCode::OK, json!({ "ok": true, "recorded": recorded })),
        600,
        rl,
    )
}

async fn handle_events_consent_get(req: Request) -> Response {
    let state = get_state().await;
    let rl = match enforce_rate_limit(&state, "events.consent.read", req.headers(), 600, 60).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let user = match require_auth(&state, req.headers()).await {
        Ok(u) => u,
        Err(r) => return attach_rl(r, 600, rl),
    };

    let dto = get_consent_dto(state.pool(), &user.id).await;
    attach_rl(api_json(StatusCode::OK, dto), 600, rl)
}

async fn handle_events_consent_post(req: Request) -> Response {
    let state = get_state().await;
    let headers = req.headers().clone();
    let method = req.method().clone();
    let rl = match enforce_rate_limit(&state, "events.consent.update", &headers, 600, 60).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    if let Err(r) = check_csrf(&headers, &method, &state.config.web_app_url) {
        return attach_rl(r, 600, rl);
    }
    let user = match require_auth(&state, &headers).await {
        Ok(u) => u,
        Err(r) => return attach_rl(r, 600, rl),
    };
    let body = match read_json_body(req).await {
        Ok(b) => b,
        Err(r) => return attach_rl(r, 600, rl),
    };

    let Some(consented) = body.get("consent").and_then(Value::as_bool) else {
        return attach_rl(
            api_error(
                StatusCode::BAD_REQUEST,
                "VALIDATION_ERROR",
                "Vui lòng cung cấp trạng thái đồng ý theo dõi.",
            ),
            600,
            rl,
        );
    };
    let version = body
        .get("consentVersion")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| CURRENT_ANALYTICS_CONSENT_VERSION.to_string());
    if version.chars().count() > 32 {
        return attach_rl(
            api_error(
                StatusCode::BAD_REQUEST,
                "VALIDATION_ERROR",
                "Phiên bản chính sách đồng ý tối đa 32 ký tự.",
            ),
            600,
            rl,
        );
    }

    let now = Utc::now();
    let revoked_at = if consented { None } else { Some(now) };
    let user_ver = if consented {
        Some(version.as_str())
    } else {
        None
    };

    let mut tx = match state.pool().begin().await {
        Ok(t) => t,
        Err(_) => return attach_rl(db_err_response(), 600, rl),
    };
    if sqlx::query(
        r#"
        INSERT INTO user_event_consents (user_id, consented, consent_version, consented_at, revoked_at, updated_at)
        VALUES ($1, $2, $3, $4, $5, $4)
        ON CONFLICT (user_id) DO UPDATE
        SET consented = $2,
            consent_version = $3,
            consented_at = CASE WHEN $2 THEN $4 ELSE user_event_consents.consented_at END,
            revoked_at = $5,
            updated_at = $4
        "#,
    )
    .bind(&user.id)
    .bind(consented)
    .bind(&version)
    .bind(now)
    .bind(revoked_at)
    .execute(&mut *tx)
    .await
    .is_err()
    {
        return attach_rl(db_err_response(), 600, rl);
    }

    let _ = sqlx::query(
        "UPDATE users SET analytics_consent_version = $1, analytics_consent_updated_at = $2, updated_at = $2 WHERE id = $3",
    )
    .bind(user_ver)
    .bind(now)
    .bind(&user.id)
    .execute(&mut *tx)
    .await;

    if tx.commit().await.is_err() {
        return attach_rl(db_err_response(), 600, rl);
    }

    let mut updated = get_consent_dto(state.pool(), &user.id).await;
    if let Some(obj) = updated.as_object_mut() {
        obj.insert("ok".to_string(), json!(true));
    }
    attach_rl(api_json(StatusCode::OK, updated), 600, rl)
}

async fn handle_events_history_delete(req: Request) -> Response {
    let state = get_state().await;
    let headers = req.headers().clone();
    let method = req.method().clone();
    let rl = match enforce_rate_limit(&state, "events.history.delete", &headers, 600, 60).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    if let Err(r) = check_csrf(&headers, &method, &state.config.web_app_url) {
        return attach_rl(r, 600, rl);
    }
    let user = match require_auth(&state, &headers).await {
        Ok(u) => u,
        Err(r) => return attach_rl(r, 600, rl),
    };

    let deleted_web = sqlx::query("DELETE FROM web_analytics_events WHERE user_id = $1")
        .bind(&user.id)
        .execute(state.pool())
        .await
        .map(|r| r.rows_affected())
        .unwrap_or(0);
    let deleted_legacy = sqlx::query("DELETE FROM user_events WHERE user_id = $1")
        .bind(&user.id)
        .execute(state.pool())
        .await
        .map(|r| r.rows_affected())
        .unwrap_or(0);

    attach_rl(
        api_json(
            StatusCode::OK,
            json!({
                "ok": true,
                "deletedWebEvents": deleted_web,
                "deletedLegacyEvents": deleted_legacy,
            }),
        ),
        600,
        rl,
    )
}

// ---------------------------------------------------------------------------
// 23-26. Admin routes
// ---------------------------------------------------------------------------

async fn handle_admin_audit_logs(req: Request) -> Response {
    let state = get_state().await;
    let rl = match enforce_rate_limit(&state, "admin.audit.list", req.headers(), 600, 60).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let user = match require_auth(&state, req.headers()).await {
        Ok(u) => u,
        Err(r) => return attach_rl(r, 600, rl),
    };
    if let Err(r) = require_roles(
        &user,
        &["admin"],
        "Bạn không có quyền thực hiện thao tác này.",
    ) {
        return attach_rl(r, 600, rl);
    }

    let limit = query_param(req.uri(), "limit")
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(100)
        .clamp(1, 200);

    let rows = match sqlx::query(
        r#"
        SELECT id, user_id, action, resource_type, resource_id, outcome, ip_prefix, user_agent,
               metadata, before_json, after_json, request_id, created_at
        FROM audit_log
        ORDER BY created_at DESC
        LIMIT $1
        "#,
    )
    .bind(limit)
    .fetch_all(state.pool())
    .await
    {
        Ok(r) => r,
        Err(_) => return attach_rl(db_err_response(), 600, rl),
    };

    let logs: Vec<Value> = rows
        .into_iter()
        .map(|r| {
            let created_at: DateTime<Utc> = r.try_get("created_at").unwrap_or_else(|_| Utc::now());
            json!({
                "id": r.try_get::<String, _>("id").unwrap_or_default(),
                "userId": r.try_get::<Option<String>, _>("user_id").ok().flatten(),
                "action": r.try_get::<String, _>("action").unwrap_or_default(),
                "resourceType": r.try_get::<Option<String>, _>("resource_type").ok().flatten(),
                "resourceId": r.try_get::<Option<String>, _>("resource_id").ok().flatten(),
                "outcome": r.try_get::<String, _>("outcome").unwrap_or_default(),
                "ipPrefix": r.try_get::<Option<String>, _>("ip_prefix").ok().flatten(),
                "userAgent": r.try_get::<Option<String>, _>("user_agent").ok().flatten(),
                "metadata": r.try_get::<Option<Value>, _>("metadata").ok().flatten(),
                "beforeJson": r.try_get::<Option<Value>, _>("before_json").ok().flatten(),
                "afterJson": r.try_get::<Option<Value>, _>("after_json").ok().flatten(),
                "requestId": r.try_get::<Option<String>, _>("request_id").ok().flatten(),
                "createdAt": created_at.to_rfc3339(),
            })
        })
        .collect();

    attach_rl(api_json(StatusCode::OK, json!({ "logs": logs })), 600, rl)
}

async fn handle_admin_handoff(req: Request) -> Response {
    let state = get_state().await;
    let headers = req.headers().clone();
    let method = req.method().clone();
    let rl = match enforce_rate_limit(&state, "admin.portal.handoff", &headers, 20, 60).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    if let Err(r) = check_csrf(&headers, &method, &state.config.web_app_url) {
        return attach_rl(r, 20, rl);
    }
    let user = match require_auth(&state, &headers).await {
        Ok(u) => u,
        Err(r) => return attach_rl(r, 20, rl),
    };
    if let Err(r) = require_roles(
        &user,
        &["admin"],
        "Chỉ tài khoản Quản trị viên mới được phép truy cập Cổng Quản trị độc lập.",
    ) {
        return attach_rl(r, 20, rl);
    }

    let admin_public_url = state.config.admin_public_url.trim_end_matches('/');
    let auth_key = std::env::var("AUTH_ENCRYPTION_KEY")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| s.len() >= MIN_ADMIN_INTERNAL_SECRET_LENGTH)
        .unwrap_or_else(|| state.config.session_secret.clone());

    let token = match tt_auth::handoff::sign_admin_handoff_token(json!({
        "secret": auth_key,
        "sub": user.id,
        "email": user.email,
        "displayName": user.display_name,
    })) {
        Ok(t) => t,
        Err(_) => return attach_rl(db_err_response(), 20, rl),
    };

    let ip_prefix = extract_ip_prefix(&headers);
    let ua = extract_user_agent(&headers);
    insert_audit_log(
        state.pool(),
        Some(&user.id),
        "admin.portal.handoff_issued",
        Some("admin_session"),
        Some(&user.id),
        "allowed",
        ip_prefix.as_deref(),
        ua.as_deref(),
        None,
        None,
        "web",
    )
    .await;

    let encoded: String = url::form_urlencoded::byte_serialize(token.as_bytes()).collect();
    attach_rl(
        api_json(
            StatusCode::OK,
            json!({
                "redirectUrl": format!("{admin_public_url}/auth/handoff?token={encoded}"),
            }),
        ),
        20,
        rl,
    )
}

async fn handle_admin_users_list(req: Request) -> Response {
    let state = get_state().await;
    let rl = match enforce_rate_limit(&state, "admin.users.list", req.headers(), 600, 60).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let user = match require_auth(&state, req.headers()).await {
        Ok(u) => u,
        Err(r) => return attach_rl(r, 600, rl),
    };
    if let Err(r) = require_roles(
        &user,
        &["admin"],
        "Bạn không có quyền thực hiện thao tác này.",
    ) {
        return attach_rl(r, 600, rl);
    }

    let q = query_param(req.uri(), "q")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let role_filter = query_param(req.uri(), "role")
        .filter(|r| matches!(r.as_str(), "user" | "moderator" | "admin"));
    let pattern = q.as_ref().map(|s| format!("%{s}%"));

    let rows = match sqlx::query(
        r#"
        SELECT id, email::text AS email, username, display_name, role, email_verified_at, created_at
        FROM users
        WHERE deleted_at IS NULL
          AND ($1::text IS NULL OR role = $1)
          AND ($2::text IS NULL OR email::text ILIKE $2 OR username ILIKE $2 OR display_name ILIKE $2)
        ORDER BY created_at DESC
        LIMIT 200
        "#,
    )
    .bind(&role_filter)
    .bind(&pattern)
    .fetch_all(state.pool())
    .await
    {
        Ok(r) => r,
        Err(_) => return attach_rl(db_err_response(), 600, rl),
    };

    let users: Vec<Value> = rows
        .into_iter()
        .map(|r| {
            let verified_at: Option<DateTime<Utc>> = r.try_get("email_verified_at").ok().flatten();
            let created_at: DateTime<Utc> = r.try_get("created_at").unwrap_or_else(|_| Utc::now());
            json!({
                "id": r.try_get::<String, _>("id").unwrap_or_default(),
                "email": r.try_get::<String, _>("email").unwrap_or_default(),
                "username": r.try_get::<String, _>("username").unwrap_or_default(),
                "displayName": r.try_get::<String, _>("display_name").unwrap_or_default(),
                "role": r.try_get::<String, _>("role").unwrap_or_default(),
                "emailVerifiedAt": verified_at.map(|d| d.to_rfc3339()),
                "createdAt": created_at.to_rfc3339(),
            })
        })
        .collect();

    attach_rl(api_json(StatusCode::OK, json!({ "users": users })), 600, rl)
}

async fn handle_admin_user_role_patch(req: Request, target_user_id: String) -> Response {
    let state = get_state().await;
    let headers = req.headers().clone();
    let method = req.method().clone();
    let rl = match enforce_rate_limit(&state, "admin.users.role.change", &headers, 600, 60).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    if let Err(r) = check_csrf(&headers, &method, &state.config.web_app_url) {
        return attach_rl(r, 600, rl);
    }
    let admin = match require_auth(&state, &headers).await {
        Ok(u) => u,
        Err(r) => return attach_rl(r, 600, rl),
    };
    if let Err(r) = require_verified(&admin) {
        return attach_rl(r, 600, rl);
    }
    if let Err(r) = require_roles(
        &admin,
        &["admin"],
        "Bạn không có quyền thực hiện thao tác này.",
    ) {
        return attach_rl(r, 600, rl);
    }
    let body = match read_json_body(req).await {
        Ok(b) => b,
        Err(r) => return attach_rl(r, 600, rl),
    };
    let Some(new_role) = body.get("role").and_then(Value::as_str) else {
        return attach_rl(
            api_error(
                StatusCode::BAD_REQUEST,
                "VALIDATION_ERROR",
                "Vai trò hệ thống không hợp lệ.",
            ),
            600,
            rl,
        );
    };
    if !matches!(new_role, "user" | "moderator" | "admin") {
        return attach_rl(
            api_error(
                StatusCode::BAD_REQUEST,
                "VALIDATION_ERROR",
                "Vai trò hệ thống không hợp lệ.",
            ),
            600,
            rl,
        );
    }

    let mut tx = match state.pool().begin().await {
        Ok(t) => t,
        Err(_) => return attach_rl(db_err_response(), 600, rl),
    };
    let target = match sqlx::query(
        "SELECT id, email::text AS email, username, display_name, role, email_verified_at, created_at FROM users WHERE id = $1 AND deleted_at IS NULL LIMIT 1",
    )
    .bind(&target_user_id)
    .fetch_optional(&mut *tx)
    .await
    {
        Ok(Some(r)) => r,
        Ok(None) => {
            return attach_rl(
                api_error(StatusCode::NOT_FOUND, "NOT_FOUND", "Không tìm thấy người dùng."),
                600,
                rl,
            );
        }
        Err(_) => return attach_rl(db_err_response(), 600, rl),
    };

    let prev_role: String = target
        .try_get("role")
        .unwrap_or_else(|_| "user".to_string());
    if prev_role == "admin" && new_role != "admin" {
        let other_admins: i64 = sqlx::query_scalar(
            "SELECT COUNT(*)::bigint FROM users WHERE role = 'admin' AND id <> $1 AND deleted_at IS NULL",
        )
        .bind(&target_user_id)
        .fetch_one(&mut *tx)
        .await
        .unwrap_or(0);
        if other_admins == 0 {
            return attach_rl(
                api_error(
                    StatusCode::BAD_REQUEST,
                    "VALIDATION_ERROR",
                    "Không thể hạ cấp quản trị viên cuối cùng của hệ thống.",
                ),
                600,
                rl,
            );
        }
    }

    let updated = match sqlx::query(
        "UPDATE users SET role = $1, updated_at = now() WHERE id = $2 RETURNING id, email::text AS email, username, display_name, role, email_verified_at, created_at",
    )
    .bind(new_role)
    .bind(&target_user_id)
    .fetch_one(&mut *tx)
    .await
    {
        Ok(r) => r,
        Err(_) => return attach_rl(db_err_response(), 600, rl),
    };

    if new_role != "admin" {
        let _ = sqlx::query("DELETE FROM admin_sessions WHERE user_id = $1")
            .bind(&target_user_id)
            .execute(&mut *tx)
            .await;
    }

    if tx.commit().await.is_err() {
        return attach_rl(db_err_response(), 600, rl);
    }

    let ip_prefix = extract_ip_prefix(&headers);
    let ua = extract_user_agent(&headers);
    insert_audit_log(
        state.pool(),
        Some(&admin.id),
        "admin.role.change",
        Some("user"),
        Some(&target_user_id),
        "allowed",
        ip_prefix.as_deref(),
        ua.as_deref(),
        Some(json!({ "role": prev_role })),
        Some(json!({ "role": new_role })),
        "web",
    )
    .await;

    let verified_at: Option<DateTime<Utc>> = updated.try_get("email_verified_at").ok().flatten();
    let created_at: DateTime<Utc> = updated.try_get("created_at").unwrap_or_else(|_| Utc::now());

    attach_rl(
        api_json(
            StatusCode::OK,
            json!({
                "user": {
                    "id": updated.try_get::<String, _>("id").unwrap_or_default(),
                    "email": updated.try_get::<String, _>("email").unwrap_or_default(),
                    "username": updated.try_get::<String, _>("username").unwrap_or_default(),
                    "displayName": updated.try_get::<String, _>("display_name").unwrap_or_default(),
                    "role": updated.try_get::<String, _>("role").unwrap_or_default(),
                    "emailVerifiedAt": verified_at.map(|d| d.to_rfc3339()),
                    "createdAt": created_at.to_rfc3339(),
                }
            }),
        ),
        600,
        rl,
    )
}

// ---------------------------------------------------------------------------
// 27. Internal routes
// ---------------------------------------------------------------------------

fn resolve_admin_internal_secret(state: &AppState, node_env: &str, driver: &str) -> Option<String> {
    if let Ok(explicit) = std::env::var("ADMIN_INTERNAL_SECRET") {
        let trimmed = explicit.trim().to_string();
        if !trimmed.is_empty() {
            return Some(trimmed);
        }
    }
    if node_env == "production" || driver != "pglite" {
        return None;
    }
    let seed = std::env::var("AUTH_ENCRYPTION_KEY")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| state.config.session_secret.clone());
    let mut mac = <HmacSha256 as Mac>::new_from_slice(seed.as_bytes()).ok()?;
    mac.update(b"trip-tracker:admin-internal-rpc:pglite-dev");
    Some(hex::encode(mac.finalize().into_bytes()))
}

async fn consume_nonce(nonce: &str, now_ms: i64) -> bool {
    let mut store = nonce_store().lock().await;
    store.retain(|_, exp| *exp > now_ms);
    if store.len() >= NONCE_MAX_ENTRIES {
        let keys: Vec<String> = store
            .keys()
            .take(store.len() - NONCE_MAX_ENTRIES + 1)
            .cloned()
            .collect();
        for k in keys {
            store.remove(&k);
        }
    }
    if let Some(exp) = store.get(nonce)
        && *exp > now_ms
    {
        return false;
    }
    store.insert(nonce.to_string(), now_ms + NONCE_TTL_MS);
    true
}

async fn handle_internal_admin_rpc(req: Request, op: String) -> Response {
    let state = get_state().await;
    let node_env = std::env::var("NODE_ENV")
        .ok()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "development".to_string());
    let driver = std::env::var("DATABASE_DRIVER")
        .ok()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            if node_env == "production" {
                "postgres".to_string()
            } else {
                "pglite".to_string()
            }
        });

    if node_env == "production" || driver == "postgres" {
        return api_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "Không tìm thấy tài nguyên yêu cầu.",
        );
    }

    let headers = req.headers().clone();
    let method = req.method().clone();
    if let Some(proxy_header) = find_external_proxy_header(&headers) {
        return api_error(
            StatusCode::FORBIDDEN,
            "EXTERNAL_INGRESS_FORBIDDEN",
            &format!("Từ chối truy cập RPC nội bộ từ lưu lượng bên ngoài ({proxy_header})."),
        );
    }

    if method != Method::POST {
        return api_error(
            StatusCode::METHOD_NOT_ALLOWED,
            "METHOD_NOT_ALLOWED",
            "Cổng RPC quản trị chỉ hỗ trợ phương thức POST.",
        );
    }

    let Some(secret) = resolve_admin_internal_secret(&state, &node_env, &driver) else {
        return api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "INTERNAL_SECRET_NOT_CONFIGURED",
            "Khóa bí mật RPC quản trị chưa được cấu hình hợp lệ.",
        );
    };
    if secret.len() < MIN_ADMIN_INTERNAL_SECRET_LENGTH {
        return api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "INTERNAL_SECRET_NOT_CONFIGURED",
            "Khóa bí mật RPC quản trị chưa được cấu hình hợp lệ.",
        );
    }

    let ts_raw = headers
        .get("x-admin-timestamp")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .trim()
        .to_string();
    let nonce = headers
        .get("x-admin-nonce")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .trim()
        .to_string();
    let signature = headers
        .get("x-admin-signature")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .trim()
        .to_string();
    let actor_id = headers
        .get("x-admin-actor-id")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .trim()
        .to_string();
    let actor_role = headers
        .get("x-admin-actor-role")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .trim()
        .to_string();

    if ts_raw.is_empty()
        || nonce.is_empty()
        || signature.is_empty()
        || actor_id.is_empty()
        || actor_role.is_empty()
    {
        return api_error(
            StatusCode::UNAUTHORIZED,
            "HMAC_HEADERS_MISSING",
            "Thiếu tiêu đề xác thực chữ ký HMAC nội bộ.",
        );
    }

    if actor_role != "admin" && actor_role != "moderator" {
        return api_error(
            StatusCode::FORBIDDEN,
            "HMAC_ACTOR_INVALID",
            "Vai trò người vận hành trong yêu cầu nội bộ không hợp lệ.",
        );
    }

    let now_ms = Utc::now().timestamp_millis();
    let Ok(ts_ms) = ts_raw.parse::<i64>() else {
        return api_error(
            StatusCode::UNAUTHORIZED,
            "HMAC_TIMESTAMP_SKEW",
            "Dấu thời gian yêu cầu RPC nội bộ đã hết hạn hoặc lệch quá ngưỡng cho phép.",
        );
    };
    if (now_ms - ts_ms).abs() > DEFAULT_HMAC_MAX_SKEW_MS {
        return api_error(
            StatusCode::UNAUTHORIZED,
            "HMAC_TIMESTAMP_SKEW",
            "Dấu thời gian yêu cầu RPC nội bộ đã hết hạn hoặc lệch quá ngưỡng cho phép.",
        );
    }

    let raw_bytes = match to_bytes(req.into_body(), MAX_JSON_BODY_BYTES).await {
        Ok(b) => b,
        Err(_) => {
            return api_error(
                StatusCode::PAYLOAD_TOO_LARGE,
                "VALIDATION_ERROR",
                "Nội dung yêu cầu RPC vượt quá giới hạn.",
            );
        }
    };
    let mut hasher = Sha256::new();
    hasher.update(&raw_bytes);
    let body_sha256 = hex::encode(hasher.finalize());
    let rpc_path = format!("/api/internal/admin/{op}");
    let canonical =
        format!("POST\n{rpc_path}\n{ts_raw}\n{nonce}\n{actor_id}\n{actor_role}\n{body_sha256}");
    let Ok(mut mac) = <HmacSha256 as Mac>::new_from_slice(secret.as_bytes()) else {
        return db_err_response();
    };
    mac.update(canonical.as_bytes());
    let expected_sig = hex::encode(mac.finalize().into_bytes());
    if !constant_time_eq(expected_sig.as_bytes(), signature.as_bytes()) {
        return api_error(
            StatusCode::UNAUTHORIZED,
            "HMAC_SIGNATURE_INVALID",
            "Chữ ký xác thực RPC nội bộ không hợp lệ.",
        );
    }
    if !consume_nonce(&nonce, now_ms).await {
        return api_error(
            StatusCode::UNAUTHORIZED,
            "HMAC_REPLAY_DETECTED",
            "Yêu cầu RPC nội bộ bị phát hiện lặp lại nonce.",
        );
    }

    let body_json: Map<String, Value> = if raw_bytes.is_empty() {
        Map::new()
    } else {
        match serde_json::from_slice::<Value>(&raw_bytes) {
            Ok(Value::Object(m)) => m,
            Ok(_) => {
                return api_error(
                    StatusCode::BAD_REQUEST,
                    "VALIDATION_ERROR",
                    "Nội dung yêu cầu RPC phải là đối tượng JSON.",
                );
            }
            Err(_) => {
                return api_error(
                    StatusCode::BAD_REQUEST,
                    "VALIDATION_ERROR",
                    "Nội dung JSON của yêu cầu RPC không hợp lệ.",
                );
            }
        }
    };

    if actor_id != "system-handoff" {
        let db_role = sqlx::query_scalar::<_, String>(
            "SELECT role FROM users WHERE id = $1 AND deleted_at IS NULL LIMIT 1",
        )
        .bind(&actor_id)
        .fetch_optional(state.pool())
        .await
        .ok()
        .flatten();
        if !matches!(db_role.as_deref(), Some("admin" | "moderator")) {
            return api_error(
                StatusCode::FORBIDDEN,
                "FORBIDDEN",
                "Tài khoản vận hành không tồn tại hoặc không có quyền quản trị.",
            );
        }
    }

    match op.as_str() {
        "health-overview" => {
            let users_count: i64 =
                sqlx::query_scalar("SELECT COUNT(*)::bigint FROM users WHERE deleted_at IS NULL")
                    .fetch_one(state.pool())
                    .await
                    .unwrap_or(0);
            let trips_count: i64 =
                sqlx::query_scalar("SELECT COUNT(*)::bigint FROM trips WHERE deleted_at IS NULL")
                    .fetch_one(state.pool())
                    .await
                    .unwrap_or(0);
            api_json(
                StatusCode::OK,
                json!({
                    "data": {
                        "status": "ok",
                        "driver": driver,
                        "usersCount": users_count,
                        "tripsCount": trips_count,
                    }
                }),
            )
        }
        "users-stats" => {
            let total: i64 =
                sqlx::query_scalar("SELECT COUNT(*)::bigint FROM users WHERE deleted_at IS NULL")
                    .fetch_one(state.pool())
                    .await
                    .unwrap_or(0);
            api_json(StatusCode::OK, json!({ "data": { "totalUsers": total } }))
        }
        "audit-list" => {
            let limit = body_json
                .get("limit")
                .and_then(Value::as_i64)
                .unwrap_or(100)
                .clamp(1, 200);
            let rows = sqlx::query(
                "SELECT id, user_id, action, resource_type, resource_id, outcome, created_at FROM audit_log ORDER BY created_at DESC LIMIT $1",
            )
            .bind(limit)
            .fetch_all(state.pool())
            .await
            .unwrap_or_default();
            let logs: Vec<Value> = rows
                .into_iter()
                .map(|r| {
                    let created_at: DateTime<Utc> =
                        r.try_get("created_at").unwrap_or_else(|_| Utc::now());
                    json!({
                        "id": r.try_get::<String, _>("id").unwrap_or_default(),
                        "userId": r.try_get::<Option<String>, _>("user_id").ok().flatten(),
                        "action": r.try_get::<String, _>("action").unwrap_or_default(),
                        "resourceType": r.try_get::<Option<String>, _>("resource_type").ok().flatten(),
                        "resourceId": r.try_get::<Option<String>, _>("resource_id").ok().flatten(),
                        "outcome": r.try_get::<String, _>("outcome").unwrap_or_default(),
                        "createdAt": created_at.to_rfc3339(),
                    })
                })
                .collect();
            api_json(StatusCode::OK, json!({ "data": logs }))
        }
        _ => api_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            &format!("Không hỗ trợ thao tác RPC nội bộ \"{op}\"."),
        ),
    }
}

async fn handle_internal_analytics_rollup(req: Request) -> Response {
    let state = get_state().await;
    if let Err(r) = verify_worker_headers(&state, req.headers()) {
        return r;
    }

    let now = Utc::now();
    let window_start = now - chrono::Duration::days(1);
    let window_start_date = window_start.date_naive();

    let daily_upserted = sqlx::query(
        r#"
        INSERT INTO analytics_daily_metrics
          (metric_date, domain, event_name, region_key, purpose_key, event_count, unique_users, unique_sessions, total_dwell_ms, updated_at)
        SELECT
          (occurred_at AT TIME ZONE 'UTC')::date AS metric_date,
          domain,
          event_name,
          COALESCE(region_id, '__all__') AS region_key,
          COALESCE(purpose, '__all__') AS purpose_key,
          COUNT(*)::int AS event_count,
          COUNT(DISTINCT user_id)::int AS unique_users,
          COUNT(DISTINCT session_bucket)::int AS unique_sessions,
          COALESCE(SUM(dwell_ms), 0)::bigint AS total_dwell_ms,
          now()
        FROM web_analytics_events
        WHERE (occurred_at AT TIME ZONE 'UTC')::date >= $1
        GROUP BY 1, 2, 3, 4, 5
        ON CONFLICT (metric_date, domain, event_name, region_key, purpose_key) DO UPDATE
        SET event_count = EXCLUDED.event_count,
            unique_users = EXCLUDED.unique_users,
            unique_sessions = EXCLUDED.unique_sessions,
            total_dwell_ms = EXCLUDED.total_dwell_ms,
            updated_at = now()
        "#,
    )
    .bind(window_start_date)
    .execute(state.pool())
    .await
    .map(|r| r.rows_affected())
    .unwrap_or(0);

    api_json(
        StatusCode::OK,
        json!({
            "ok": true,
            "summary": {
                "windowStartDate": window_start_date.to_string(),
                "dailyMetricsUpserted": daily_upserted,
                "ranAt": now.to_rfc3339(),
            }
        }),
    )
}

async fn handle_internal_cleanup_run(req: Request) -> Response {
    let state = get_state().await;
    if let Err(r) = verify_worker_headers(&state, req.headers()) {
        return r;
    }

    let now = Utc::now();
    let seven_days_ago = now - chrono::Duration::days(7);
    let one_day_ago = now - chrono::Duration::days(1);
    let soft_delete_cutoff = now - chrono::Duration::days(30);

    let expired_sessions = sqlx::query("DELETE FROM sessions WHERE expires_at <= $1")
        .bind(now)
        .execute(state.pool())
        .await
        .map(|r| r.rows_affected())
        .unwrap_or(0);

    let _ = sqlx::query(
        "DELETE FROM admin_sessions WHERE expires_at <= $1 OR absolute_expires_at <= $1",
    )
    .bind(now)
    .execute(state.pool())
    .await;

    let expired_auth_tokens = sqlx::query(
        "DELETE FROM auth_tokens WHERE expires_at <= $1 OR (used_at IS NOT NULL AND used_at <= $2)",
    )
    .bind(now)
    .bind(seven_days_ago)
    .execute(state.pool())
    .await
    .map(|r| r.rows_affected())
    .unwrap_or(0);

    let expired_invites = sqlx::query(
        "DELETE FROM trip_invites WHERE expires_at <= $1 OR (revoked_at IS NOT NULL AND revoked_at <= $2)",
    )
    .bind(now)
    .bind(soft_delete_cutoff)
    .execute(state.pool())
    .await
    .map(|r| r.rows_affected())
    .unwrap_or(0);

    let stale_rate_limits = sqlx::query(
        "DELETE FROM rate_limits WHERE window_started_at <= $1 AND (blocked_until IS NULL OR blocked_until <= $2)",
    )
    .bind(one_day_ago)
    .bind(now)
    .execute(state.pool())
    .await
    .map(|r| r.rows_affected())
    .unwrap_or(0);

    let soft_deleted_posts =
        sqlx::query("DELETE FROM posts WHERE deleted_at IS NOT NULL AND deleted_at <= $1")
            .bind(soft_delete_cutoff)
            .execute(state.pool())
            .await
            .map(|r| r.rows_affected())
            .unwrap_or(0);

    let soft_deleted_trips =
        sqlx::query("DELETE FROM trips WHERE deleted_at IS NOT NULL AND deleted_at <= $1")
            .bind(soft_delete_cutoff)
            .execute(state.pool())
            .await
            .map(|r| r.rows_affected())
            .unwrap_or(0);

    let _ = sqlx::query("DELETE FROM photos WHERE deleted_at IS NOT NULL AND deleted_at <= $1")
        .bind(seven_days_ago)
        .execute(state.pool())
        .await;

    api_json(
        StatusCode::OK,
        json!({
            "ok": true,
            "summary": {
                "ranAt": now.to_rfc3339(),
                "expiredSessionsDeleted": expired_sessions,
                "expiredAuthTokensDeleted": expired_auth_tokens,
                "expiredInvitesDeleted": expired_invites,
                "staleRateLimitsDeleted": stale_rate_limits,
                "softDeletedPostsPurged": soft_deleted_posts,
                "softDeletedTripsPurged": soft_deleted_trips,
                "orphanPhotoFilesDeleted": 0,
            }
        }),
    )
}

async fn handle_internal_content_pipeline_process(req: Request) -> Response {
    let state = get_state().await;
    if let Err(r) = verify_worker_headers(&state, req.headers()) {
        return r;
    }

    let worker_id = format!("worker-{}", &Uuid::new_v4().to_string()[..8]);
    let mut tx = match state.pool().begin().await {
        Ok(t) => t,
        Err(_) => return db_err_response(),
    };

    let job_row = sqlx::query(
        r#"
        SELECT id, place_id, attempts, max_attempts
        FROM content_jobs
        WHERE status = 'queued' AND scheduled_for <= now()
        ORDER BY scheduled_for ASC
        LIMIT 1
        FOR UPDATE SKIP LOCKED
        "#,
    )
    .fetch_optional(&mut *tx)
    .await
    .ok()
    .flatten();

    let Some(job) = job_row else {
        let _ = tx.rollback().await;
        return api_json(
            StatusCode::OK,
            json!({
                "ok": true,
                "message": "Không có job nào trong hàng đợi.",
            }),
        );
    };

    let job_id: String = job.try_get("id").unwrap_or_default();
    let place_id: String = job.try_get("place_id").unwrap_or_default();
    let attempts: i32 = job.try_get("attempts").unwrap_or(0);
    let max_attempts: i32 = job.try_get("max_attempts").unwrap_or(3);
    let new_attempts = attempts + 1;

    if sqlx::query(
        "UPDATE content_jobs SET status = 'processing', locked_by = $1, locked_at = now(), attempts = $2, updated_at = now() WHERE id = $3",
    )
    .bind(&worker_id)
    .bind(new_attempts)
    .bind(&job_id)
    .execute(&mut *tx)
    .await
    .is_err()
    {
        let _ = tx.rollback().await;
        return db_err_response();
    }

    if tx.commit().await.is_err() {
        return db_err_response();
    }

    match crate::services::pipeline::execute_place_pipeline_run(state.pool(), &place_id, 2).await {
        Ok(result) => {
            if sqlx::query(
                "UPDATE content_jobs SET status = 'completed', locked_by = NULL, locked_at = NULL, last_error = NULL, updated_at = now() WHERE id = $1",
            )
            .bind(&job_id)
            .execute(state.pool())
            .await
            .is_err()
            {
                return db_err_response();
            }

            api_json(
                StatusCode::OK,
                json!({
                    "ok": true,
                    "jobId": job_id,
                    "runId": result.run_id,
                }),
            )
        }
        Err(err) => {
            let err_msg = err.to_string();
            let is_not_found =
                matches!(err, crate::services::pipeline::PipelineError::PlaceNotFound);
            let next_status = if is_not_found || new_attempts >= max_attempts {
                "failed"
            } else {
                "queued"
            };
            let _ = sqlx::query(
                r#"UPDATE content_jobs
                   SET status = $1,
                       locked_by = NULL,
                       locked_at = NULL,
                       last_error = $2,
                       scheduled_for = CASE
                           WHEN $1 = 'queued' THEN now() + interval '60 seconds'
                           ELSE scheduled_for
                       END,
                       updated_at = now()
                   WHERE id = $3"#,
            )
            .bind(next_status)
            .bind(&err_msg)
            .bind(&job_id)
            .execute(state.pool())
            .await;

            if is_not_found {
                api_json(
                    StatusCode::NOT_FOUND,
                    json!({
                        "ok": false,
                        "jobId": job_id,
                        "status": next_status,
                        "error": err_msg,
                    }),
                )
            } else {
                db_err_response()
            }
        }
    }
}

async fn handle_internal_reminders_scan(req: Request) -> Response {
    let state = get_state().await;
    if let Err(r) = verify_worker_headers(&state, req.headers()) {
        return r;
    }

    match crate::worker::run_reminders_scan_internal(state.clone()).await {
        Ok(summary) => api_json(
            StatusCode::OK,
            json!({
                "ok": true,
                "summary": {
                    "scannedTrips": summary.scanned_trips,
                    "createdCount": summary.created_count,
                    "skippedDuplicateCount": summary.skipped_duplicate_count,
                    "stopsMarkedCount": summary.stops_marked_count,
                    "pushDeliveredCount": summary.push_delivered_count,
                }
            }),
        ),
        Err(err) => {
            tracing::error!(error = %err, "internal reminders scan failed");
            db_err_response()
        }
    }
}
