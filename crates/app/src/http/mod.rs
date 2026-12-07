use std::collections::HashSet;
use std::time::Duration;

use axum::Json;
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use serde_json::{Value, json};
use sqlx::Row;
use url::Url;
use uuid::Uuid;

use crate::state::AppState;

#[derive(Debug, Clone)]
pub struct AuthUser {
    pub id: String,
    pub email: String,
    pub display_name: String,
    pub role: String,
    pub email_verified: bool,
    pub avatar_url: Option<String>,
    pub session_id: String,
}

#[allow(dead_code)]
#[derive(Debug, Serialize)]
pub struct ApiErrorBody<'a> {
    pub error: ApiErrorInner<'a>,
}

#[allow(dead_code)]
#[derive(Debug, Serialize)]
pub struct ApiErrorInner<'a> {
    pub code: &'a str,
    pub message: &'a str,
}

pub fn apply_security_headers(headers: &mut HeaderMap, is_api: bool) {
    apply_security_headers_inner(headers, is_api, true);
}

fn apply_security_headers_inner(headers: &mut HeaderMap, is_api: bool, include_request_id: bool) {
    let entries: &[(&str, &str)] = &[
        (
            "content-security-policy",
            "default-src 'self'; script-src 'self' 'unsafe-inline'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob: https:; font-src 'self' data:; connect-src 'self'; worker-src 'self'; manifest-src 'self'; object-src 'none'; base-uri 'self'; form-action 'self'; frame-ancestors 'none'",
        ),
        (
            "permissions-policy",
            "camera=(), microphone=(), geolocation=(self)",
        ),
        ("referrer-policy", "strict-origin-when-cross-origin"),
        (
            "strict-transport-security",
            "max-age=31536000; includeSubDomains",
        ),
        ("x-content-type-options", "nosniff"),
    ];
    for (k, v) in entries {
        if let (Ok(name), Ok(val)) = (
            HeaderName::from_bytes(k.as_bytes()),
            HeaderValue::from_str(v),
        ) {
            headers.insert(name, val);
        }
    }
    if is_api {
        headers.insert(
            HeaderName::from_static("x-robots-tag"),
            HeaderValue::from_static("noindex, nofollow, noarchive, nosnippet"),
        );
        headers.insert(
            HeaderName::from_static("vary"),
            HeaderValue::from_static(
                "rsc, next-router-state-tree, next-router-prefetch, next-router-segment-prefetch",
            ),
        );
    }
    if include_request_id && !headers.contains_key("x-request-id") {
        let req_id = Uuid::new_v4().to_string();
        if let Ok(val) = HeaderValue::from_str(&req_id) {
            headers.insert(HeaderName::from_static("x-request-id"), val);
        }
    }
}

pub fn api_json(status: StatusCode, body: Value) -> Response {
    let mut res = (status, Json(body)).into_response();
    apply_security_headers_inner(res.headers_mut(), true, true);
    res
}

pub fn api_middleware_json(status: StatusCode, body: Value) -> Response {
    let mut res = (status, Json(body)).into_response();
    apply_security_headers_inner(res.headers_mut(), false, false);
    res.headers_mut().insert(
        HeaderName::from_static("vary"),
        HeaderValue::from_static("Accept-Encoding"),
    );
    res
}

pub fn api_method_not_allowed() -> Response {
    let mut res = StatusCode::METHOD_NOT_ALLOWED.into_response();
    apply_security_headers_inner(res.headers_mut(), false, false);
    res.headers_mut().insert(
        HeaderName::from_static("x-robots-tag"),
        HeaderValue::from_static("noindex, nofollow, noarchive, nosnippet"),
    );
    res.headers_mut().insert(
        HeaderName::from_static("vary"),
        HeaderValue::from_static(
            "rsc, next-router-state-tree, next-router-prefetch, next-router-segment-prefetch",
        ),
    );
    res
}

pub fn api_error(status: StatusCode, code: &str, message: &str) -> Response {
    api_json(
        status,
        json!({
            "error": {
                "code": code,
                "message": message,
            }
        }),
    )
}

pub fn apply_rate_limit_headers(
    headers: &mut HeaderMap,
    limit: u32,
    remaining: u32,
    reset_epoch: u64,
) {
    if let Ok(v) = HeaderValue::from_str(&limit.to_string()) {
        headers.insert(HeaderName::from_static("ratelimit-limit"), v);
    }
    if let Ok(v) = HeaderValue::from_str(&remaining.to_string()) {
        headers.insert(HeaderName::from_static("ratelimit-remaining"), v);
    }
    if let Ok(v) = HeaderValue::from_str(&reset_epoch.to_string()) {
        headers.insert(HeaderName::from_static("ratelimit-reset"), v);
    }
}

pub fn check_csrf(headers: &HeaderMap, method: &Method, app_url: &str) -> Result<(), Response> {
    if matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS) {
        return Ok(());
    }

    if let Some(auth) = headers.get("authorization").and_then(|v| v.to_str().ok())
        && auth.to_ascii_lowercase().starts_with("bearer ")
        && !auth[7..].trim().is_empty()
    {
        return Ok(());
    }

    let mut allowed_hosts = HashSet::new();
    if let Ok(u) = Url::parse(app_url)
        && let Some(h) = u.host_str()
    {
        let host_port = match u.port() {
            Some(p) => format!("{h}:{p}").to_ascii_lowercase(),
            None => h.to_ascii_lowercase(),
        };
        allowed_hosts.insert(host_port);
    }
    if let Some(host) = headers.get("host").and_then(|v| v.to_str().ok()) {
        allowed_hosts.insert(host.trim().to_ascii_lowercase());
    }
    if let Some(fwd) = headers
        .get("x-forwarded-host")
        .and_then(|v| v.to_str().ok())
        && let Some(first) = fwd.split(',').next()
    {
        let trimmed = first.trim().to_ascii_lowercase();
        if !trimmed.is_empty() {
            allowed_hosts.insert(trimmed);
        }
    }

    let candidate = headers
        .get("origin")
        .and_then(|v| v.to_str().ok())
        .or_else(|| headers.get("referer").and_then(|v| v.to_str().ok()));

    let Some(candidate_url) = candidate else {
        return Err(api_error(
            StatusCode::FORBIDDEN,
            "CSRF_REJECTED",
            "Yêu cầu bị từ chối vì thiếu thông tin nguồn gốc (CSRF).",
        ));
    };

    let parsed = Url::parse(candidate_url).map_err(|_| {
        api_error(
            StatusCode::FORBIDDEN,
            "CSRF_REJECTED",
            "Nguồn gốc yêu cầu không hợp lệ (CSRF).",
        )
    })?;

    let parsed_host = match (parsed.host_str(), parsed.port()) {
        (Some(h), Some(p)) => format!("{h}:{p}").to_ascii_lowercase(),
        (Some(h), None) => h.to_ascii_lowercase(),
        _ => {
            return Err(api_error(
                StatusCode::FORBIDDEN,
                "CSRF_REJECTED",
                "Nguồn gốc yêu cầu không hợp lệ (CSRF).",
            ));
        }
    };

    if !allowed_hosts.contains(&parsed_host) {
        return Err(api_error(
            StatusCode::FORBIDDEN,
            "CSRF_REJECTED",
            "Nguồn gốc yêu cầu không khớp với máy chủ (CSRF).",
        ));
    }

    Ok(())
}

pub fn extract_cookie(headers: &HeaderMap, cookie_name: &str) -> Option<String> {
    let cookie_hdr = headers.get("cookie")?.to_str().ok()?;
    for part in cookie_hdr.split(';') {
        let trimmed = part.trim();
        if let Some((k, v)) = trimmed.split_once('=')
            && k.trim() == cookie_name
        {
            let raw = v.trim();
            let decoded = url::form_urlencoded::parse(format!("v={raw}").as_bytes())
                .find(|(dk, _)| dk == "v")
                .map(|(_, dv)| dv.into_owned())
                .unwrap_or_else(|| raw.to_string());
            return Some(decoded);
        }
    }
    None
}

pub fn extract_bearer_or_cookie(headers: &HeaderMap) -> Option<String> {
    if let Some(auth) = headers.get("authorization").and_then(|v| v.to_str().ok())
        && let Some(rest) = auth
            .strip_prefix("Bearer ")
            .or_else(|| auth.strip_prefix("bearer "))
    {
        let tok = rest.trim();
        if !tok.is_empty() {
            return Some(tok.to_string());
        }
    }
    extract_cookie(headers, "__Host-trip_session")
        .or_else(|| extract_cookie(headers, "trip_session"))
        .or_else(|| extract_cookie(headers, "tt_session"))
}

pub async fn authenticate_request(state: &AppState, headers: &HeaderMap) -> Option<AuthUser> {
    let raw_token = extract_bearer_or_cookie(headers)?;
    let token_hash = tt_auth::hash_token_sha256(&raw_token);
    let row = sqlx::query(
        r#"
        SELECT s.id AS session_id, u.id, u.email::text AS email, u.display_name, u.role, (u.email_verified_at IS NOT NULL) AS email_verified, u.avatar_url
        FROM sessions s
        JOIN users u ON u.id = s.user_id
        WHERE s.id = $1 AND s.expires_at > now() AND u.deleted_at IS NULL
        LIMIT 1
        "#,
    )
    .bind(&token_hash)
    .fetch_optional(state.pool())
    .await
    .ok()??;

    Some(AuthUser {
        id: row.try_get("id").ok()?,
        email: row.try_get("email").ok()?,
        display_name: row.try_get("display_name").ok()?,
        role: row.try_get("role").unwrap_or_else(|_| "user".to_string()),
        email_verified: row.try_get("email_verified").unwrap_or(false),
        avatar_url: row.try_get("avatar_url").ok().flatten(),
        session_id: row.try_get("session_id").ok()?,
    })
}

pub async fn require_auth(state: &AppState, headers: &HeaderMap) -> Result<AuthUser, Response> {
    authenticate_request(state, headers).await.ok_or_else(|| {
        api_error(
            StatusCode::UNAUTHORIZED,
            "UNAUTHORIZED",
            "Vui lòng đăng nhập để tiếp tục.",
        )
    })
}

pub fn client_ip_key(headers: &HeaderMap) -> String {
    headers
        .get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.split(',').next())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "127.0.0.1".to_string())
}

pub async fn enforce_rate_limit(
    state: &AppState,
    policy: &str,
    headers: &HeaderMap,
    max: u32,
    window_secs: u64,
) -> Result<(u32, u64), Response> {
    let key = format!("{policy}:{}", client_ip_key(headers));
    let (allowed, remaining, reset) = state
        .check_rate_limit(&key, max, Duration::from_secs(window_secs))
        .await;
    if !allowed {
        let mut res = api_error(
            StatusCode::TOO_MANY_REQUESTS,
            "RATE_LIMITED",
            "Bạn thao tác quá nhanh. Vui lòng thử lại sau ít phút.",
        );
        apply_rate_limit_headers(res.headers_mut(), max, 0, reset);
        return Err(res);
    }
    Ok((remaining, reset))
}
