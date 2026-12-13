//! Pure Rust implementation of Trip-Tracker's authentication API (`/api/auth/*`)
//! and local mail outbox viewer (`GET /api/dev/mail`).

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use axum::body::Bytes;
use axum::extract::Request;
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use sqlx::Row;
use tokio::fs;
use url::Url;
use uuid::Uuid;

use crate::http::{
    api_error, api_json, apply_rate_limit_headers, apply_security_headers, check_csrf,
    client_ip_key, enforce_rate_limit, extract_cookie,
};
use crate::state::{AppState, get_state};

const MAX_JSON_BYTES: usize = 256 * 1024;
const SESSION_DURATION_SECS: i64 = 30 * 24 * 60 * 60;
const MAX_ACTIVE_SESSIONS_PER_USER: usize = 10;
const VERIFY_EMAIL_TTL_SECS: i64 = 24 * 60 * 60;
const RESET_PASSWORD_TTL_SECS: i64 = 30 * 60;
const MAGIC_LINK_TTL_SECS: i64 = 15 * 60;
const MFA_CHALLENGE_TTL_SECS: i64 = 5 * 60;
const MFA_MAX_FAILURES: u32 = 5;
const MFA_IP_MAX_FAILURES: u32 = 15;
const MFA_WINDOW_SECS: u64 = 5 * 60;
const LOGIN_MAX_FAILURES: u32 = 5;
const LOGIN_IP_MAX_FAILURES: u32 = 20;
const LOGIN_WINDOW_SECS: u64 = 15 * 60;

const PROD_SESSION_COOKIE_NAME: &str = "__Host-trip_session";
const DEV_SESSION_COOKIE_NAME: &str = "trip_session";
const GOOGLE_OAUTH_STATE_COOKIE: &str = "trip_oauth_state";
const GOOGLE_OAUTH_VERIFIER_COOKIE: &str = "trip_oauth_verifier";
const GOOGLE_OAUTH_NEXT_COOKIE: &str = "trip_oauth_next";
const GOOGLE_OAUTH_COOKIE_MAX_AGE_SECS: i64 = 10 * 60;

const COMMON_WEAK_PASSWORDS: &[&str] = &[
    "1234567890",
    "12345678901",
    "123456789012",
    "0123456789",
    "0987654321",
    "9876543210",
    "1111111111",
    "0000000000",
    "password123",
    "password1234",
    "password12345",
    "qwerty1234",
    "qwerty12345",
    "qwertyuiop",
    "asdfghjkl1",
    "iloveyou123",
    "admin12345",
    "admin123456",
    "welcome123",
    "welcome1234",
    "letmein123",
    "letmein1234",
    "abc1234567",
    "abcd123456",
    "abcdef1234",
    "matkhau123",
    "matkhau1234",
    "matkhau12345",
    "khongcomatkhau",
    "triptracker",
    "triptracker123",
    "vietnam123",
    "vietnam1234",
    "saigon1234",
    "hanoi12345",
    "nhatrang123",
    "phuyen1234",
    "passw0rd123",
    "p@ssword123",
    "changeme123",
    "default123",
    "monkey1234",
    "dragon1234",
    "football123",
    "baseball123",
    "sunshine123",
    "princess123",
    "superman123",
    "trustno123",
    "zaq12wsxcde3",
];

#[derive(Debug, Clone)]
struct RequestMeta {
    ip_prefix: String,
    ip_hmac: String,
    user_agent: Option<String>,
}

#[derive(Debug, Clone)]
struct DbUser {
    id: String,
    email: String,
    email_verified_at: Option<DateTime<Utc>>,
    password_hash: Option<String>,
    username: String,
    display_name: String,
    avatar_url: Option<String>,
    bio: Option<String>,
    role: String,
    totp_secret_enc: Option<String>,
    created_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
struct DbSession {
    id: String,
    device_kind: String,
    expires_at: DateTime<Utc>,
}

#[derive(Debug, Serialize)]
struct ValidationField {
    path: String,
    message: String,
}

pub async fn handle(route_key: &str, params: HashMap<String, String>, req: Request) -> Response {
    let state = get_state().await;
    let (policy, rl_max, rl_window_secs) = match route_key {
        "POST /api/auth/register" => ("auth.register", 5, 15 * 60),
        "POST /api/auth/forgot-password" => ("auth.forgot_password", 5, 15 * 60),
        "POST /api/auth/magic-link/request" => ("auth.magic_link.request", 5, 15 * 60),
        "POST /api/auth/resend-verification" => ("auth.resend_verification", 5, 15 * 60),
        "POST /api/auth/login/2fa" => ("auth.login.2fa", 10, 5 * 60),
        "POST /api/auth/2fa/setup" => ("auth.2fa.setup", 600, 60),
        "POST /api/auth/2fa/enable" => ("auth.2fa.enable", 600, 60),
        "POST /api/auth/2fa/disable" => ("auth.2fa.disable", 600, 60),
        "GET /api/auth/sessions" => ("auth.sessions.list", 600, 60),
        "DELETE /api/auth/sessions/{id}"
        | "DELETE /api/auth/sessions/:id"
        | "DELETE /api/auth/sessions/[id]" => ("auth.sessions.revoke", 600, 60),
        "POST /api/auth/sessions/revoke-others" => ("auth.sessions.revoke_others", 600, 60),
        "GET /api/auth/me" => ("auth.me", 300, 60),
        "POST /api/auth/login" => ("auth.login", 300, 60),
        "POST /api/auth/mobile/login" => ("auth.mobile.login", 300, 60),
        "POST /api/auth/logout" => ("auth.logout", 300, 60),
        "POST /api/auth/reset-password" => ("auth.reset_password", 300, 60),
        "POST /api/auth/magic-link/verify" => ("auth.magic_link.verify", 300, 60),
        "POST /api/auth/verify-email" => ("auth.verify_email", 300, 60),
        "GET /api/auth/google" => ("auth.google", 300, 60),
        "GET /api/auth/google/callback" => ("auth.google.callback", 300, 60),
        "GET /api/dev/mail" => ("dev.mail", 300, 60),
        _ => {
            return api_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Không tìm thấy đường dẫn yêu cầu.",
            );
        }
    };

    let (rl_remaining, rl_reset) =
        match enforce_rate_limit(&state, policy, req.headers(), rl_max, rl_window_secs).await {
            Ok(v) => v,
            Err(res) => return res,
        };

    let mut res = match route_key {
        "GET /api/auth/me" => handle_me(&state, req).await,
        "POST /api/auth/login" => handle_login(&state, req).await,
        "POST /api/auth/login/2fa" => handle_login_2fa(&state, req).await,
        "POST /api/auth/mobile/login" => handle_mobile_login(&state, req).await,
        "POST /api/auth/register" => handle_register(&state, req).await,
        "POST /api/auth/logout" => handle_logout(&state, req).await,
        "POST /api/auth/forgot-password" => handle_forgot_password(&state, req).await,
        "POST /api/auth/reset-password" => handle_reset_password(&state, req).await,
        "POST /api/auth/magic-link/request" => handle_magic_link_request(&state, req).await,
        "POST /api/auth/magic-link/verify" => handle_magic_link_verify(&state, req).await,
        "POST /api/auth/verify-email" => handle_verify_email(&state, req).await,
        "POST /api/auth/resend-verification" => handle_resend_verification(&state, req).await,
        "POST /api/auth/2fa/setup" => handle_2fa_setup(&state, req).await,
        "POST /api/auth/2fa/enable" => handle_2fa_enable(&state, req).await,
        "POST /api/auth/2fa/disable" => handle_2fa_disable(&state, req).await,
        "GET /api/auth/sessions" => handle_sessions_list(&state, req).await,
        "DELETE /api/auth/sessions/{id}"
        | "DELETE /api/auth/sessions/:id"
        | "DELETE /api/auth/sessions/[id]" => handle_sessions_revoke(&state, params, req).await,
        "POST /api/auth/sessions/revoke-others" => handle_sessions_revoke_others(&state, req).await,
        "GET /api/auth/google" => handle_google_start(&state, req).await,
        "GET /api/auth/google/callback" => handle_google_callback(&state, req).await,
        "GET /api/dev/mail" => handle_dev_mail(&state, req).await,
        _ => unreachable!(),
    };

    apply_rate_limit_headers(res.headers_mut(), rl_max, rl_remaining, rl_reset);
    res
}

// ---------------------------------------------------------------------------
// Environment & Cookie Helpers
// ---------------------------------------------------------------------------

fn env_node_env() -> String {
    std::env::var("NODE_ENV").unwrap_or_else(|_| "production".to_string())
}

fn env_require_email_verification() -> bool {
    match std::env::var("REQUIRE_EMAIL_VERIFICATION") {
        Ok(v) if !v.trim().is_empty() => {
            let lower = v.trim().to_ascii_lowercase();
            lower == "true" || lower == "1"
        }
        _ => true,
    }
}

fn env_mail_driver() -> String {
    std::env::var("MAIL_DRIVER")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "local-outbox".to_string())
}

fn env_smtp_from() -> String {
    std::env::var("SMTP_FROM")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "Trip Tracker <noreply@triptracker.local>".to_string())
}

fn env_auth_encryption_key() -> Option<String> {
    std::env::var("AUTH_ENCRYPTION_KEY")
        .ok()
        .filter(|s| !s.trim().is_empty())
}

fn env_google_credentials() -> Option<(String, String)> {
    let id = std::env::var("GOOGLE_CLIENT_ID").ok()?.trim().to_string();
    let secret = std::env::var("GOOGLE_CLIENT_SECRET")
        .ok()?
        .trim()
        .to_string();
    if id.is_empty() || secret.is_empty() {
        None
    } else {
        Some((id, secret))
    }
}

fn is_https_app(state: &AppState) -> bool {
    env_node_env() == "production"
        && state
            .config
            .web_app_url
            .to_ascii_lowercase()
            .starts_with("https://")
}

fn session_cookie_name(state: &AppState) -> &'static str {
    if is_https_app(state) {
        PROD_SESSION_COOKIE_NAME
    } else {
        DEV_SESSION_COOKIE_NAME
    }
}

fn format_http_date(dt: DateTime<Utc>) -> String {
    dt.format("%a, %d %b %Y %H:%M:%S GMT").to_string()
}

fn build_session_set_cookie(
    state: &AppState,
    raw_token: &str,
    expires_at: DateTime<Utc>,
) -> String {
    let name = session_cookie_name(state);
    let encoded = url::form_urlencoded::byte_serialize(raw_token.as_bytes()).collect::<String>();
    let mut parts = vec![
        format!("{name}={encoded}"),
        "Path=/".to_string(),
        format!("Expires={}", format_http_date(expires_at)),
        "HttpOnly".to_string(),
        "SameSite=lax".to_string(),
    ];
    if is_https_app(state) {
        parts.push("Secure".to_string());
    }
    parts.join("; ")
}

pub(crate) fn build_clear_session_set_cookie(state: &AppState) -> String {
    let name = session_cookie_name(state);
    let mut parts = vec![
        format!("{name}="),
        "Path=/".to_string(),
        "Expires=Thu, 01 Jan 1970 00:00:00 GMT".to_string(),
        "HttpOnly".to_string(),
        "SameSite=lax".to_string(),
    ];
    if is_https_app(state) {
        parts.push("Secure".to_string());
    }
    parts.join("; ")
}

fn build_oauth_temp_cookie(state: &AppState, name: &str, value: &str, max_age_secs: i64) -> String {
    let encoded = url::form_urlencoded::byte_serialize(value.as_bytes()).collect::<String>();
    let mut parts = vec![
        format!("{name}={encoded}"),
        "Path=/".to_string(),
        format!("Max-Age={max_age_secs}"),
        "HttpOnly".to_string(),
        "SameSite=lax".to_string(),
    ];
    if is_https_app(state) {
        parts.push("Secure".to_string());
    }
    parts.join("; ")
}

pub(crate) fn append_set_cookie(res: &mut Response, cookie_val: &str) {
    if let Ok(val) = HeaderValue::from_str(cookie_val) {
        res.headers_mut()
            .append(HeaderName::from_static("set-cookie"), val);
    }
}

fn extract_meta(headers: &HeaderMap) -> RequestMeta {
    let raw_ip = client_ip_key(headers);
    let ip_prefix =
        tt_auth::extract_ip_prefix(Some(raw_ip.clone())).unwrap_or_else(|_| "unknown".to_string());
    let ip_hmac = tt_auth::compute_ip_hmac(raw_ip, env_auth_encryption_key())
        .unwrap_or_else(|_| "unknown".to_string());
    let user_agent = headers
        .get("user-agent")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.chars().take(255).collect());
    RequestMeta {
        ip_prefix,
        ip_hmac,
        user_agent,
    }
}

fn extract_auth_token(state: &AppState, headers: &HeaderMap) -> Option<String> {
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

    if let Some(prod) = extract_cookie(headers, PROD_SESSION_COOKIE_NAME)
        && !prod.is_empty()
    {
        return Some(decode_cookie_val(&prod));
    }
    if is_https_app(state) {
        return None;
    }
    if let Some(dev) = extract_cookie(headers, DEV_SESSION_COOKIE_NAME)
        && !dev.is_empty()
    {
        return Some(decode_cookie_val(&dev));
    }
    if let Some(tt) = extract_cookie(headers, "tt_session")
        && !tt.is_empty()
    {
        return Some(decode_cookie_val(&tt));
    }
    None
}

fn decode_cookie_val(raw: &str) -> String {
    url::form_urlencoded::parse(format!("v={raw}").as_bytes())
        .find(|(k, _)| k == "v")
        .map(|(_, v)| v.into_owned())
        .unwrap_or_else(|| raw.to_string())
}

// ---------------------------------------------------------------------------
// Session & User DB Helpers
// ---------------------------------------------------------------------------

async fn validate_session(state: &AppState, headers: &HeaderMap) -> Option<(DbSession, DbUser)> {
    let raw_token = extract_auth_token(state, headers)?;
    if raw_token.len() < 16 {
        return None;
    }
    let session_id = tt_auth::hash_token_sha256(&raw_token);
    let row = sqlx::query(
        r#"
        SELECT
            s.id AS session_id,
            s.device_kind,
            s.expires_at,
            u.id AS user_id,
            u.email::text AS email,
            u.email_verified_at,
            u.password_hash,
            u.username,
            u.display_name,
            u.avatar_url,
            u.bio,
            u.role,
            u.totp_secret_enc,
            u.created_at
        FROM sessions s
        JOIN users u ON u.id = s.user_id
        WHERE s.id = $1 AND s.expires_at > now() AND u.deleted_at IS NULL
        LIMIT 1
        "#,
    )
    .bind(&session_id)
    .fetch_optional(state.pool())
    .await
    .ok()??;

    let session = DbSession {
        id: row.try_get("session_id").ok()?,
        device_kind: row
            .try_get("device_kind")
            .unwrap_or_else(|_| "web".to_string()),
        expires_at: row.try_get("expires_at").ok()?,
    };
    let user = DbUser {
        id: row.try_get("user_id").ok()?,
        email: row.try_get("email").ok()?,
        email_verified_at: row.try_get("email_verified_at").ok().flatten(),
        password_hash: row.try_get("password_hash").ok().flatten(),
        username: row.try_get("username").ok()?,
        display_name: row.try_get("display_name").ok()?,
        avatar_url: row.try_get("avatar_url").ok().flatten(),
        bio: row.try_get("bio").ok().flatten(),
        role: row.try_get("role").unwrap_or_else(|_| "user".to_string()),
        totp_secret_enc: row.try_get("totp_secret_enc").ok().flatten(),
        created_at: row.try_get("created_at").ok()?,
    };
    Some((session, user))
}

async fn require_session(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<(DbSession, DbUser), Response> {
    let raw_token = extract_auth_token(state, headers).ok_or_else(|| {
        api_error(
            StatusCode::UNAUTHORIZED,
            "UNAUTHORIZED",
            "Vui lòng đăng nhập để tiếp tục.",
        )
    })?;
    if raw_token.len() < 16 {
        return Err(api_error(
            StatusCode::UNAUTHORIZED,
            "UNAUTHORIZED",
            "Phiên đăng nhập đã hết hạn, vui lòng đăng nhập lại.",
        ));
    }
    validate_session(state, headers).await.ok_or_else(|| {
        api_error(
            StatusCode::UNAUTHORIZED,
            "UNAUTHORIZED",
            "Phiên đăng nhập đã hết hạn, vui lòng đăng nhập lại.",
        )
    })
}

fn assert_verified_user(user: &DbUser) -> Result<(), Response> {
    if !env_require_email_verification() {
        return Ok(());
    }
    if user.email_verified_at.is_none() {
        return Err(api_error(
            StatusCode::FORBIDDEN,
            "EMAIL_NOT_VERIFIED",
            "Vui lòng xác minh địa chỉ email trước khi thực hiện thao tác ghi dữ liệu.",
        ));
    }
    Ok(())
}

fn to_public_user(user: &DbUser) -> Value {
    let effective_verified = if user.email_verified_at.is_some() {
        user.email_verified_at
    } else if !env_require_email_verification() {
        Some(user.created_at)
    } else {
        None
    };

    json!({
        "id": user.id,
        "email": user.email,
        "emailVerifiedAt": effective_verified.map(|dt| dt.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)),
        "username": user.username,
        "displayName": user.display_name,
        "avatarUrl": user.avatar_url,
        "bio": user.bio,
        "totpEnabled": user.totp_secret_enc.is_some(),
        "role": user.role,
    })
}

async fn create_session(
    state: &AppState,
    user_id: &str,
    device_kind: &str,
    meta: &RequestMeta,
) -> Result<(String, DbSession), Response> {
    let raw_token = tt_auth::generate_secure_token(Some(32.0)).map_err(|_| {
        api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL_ERROR",
            "Không thể tạo phiên đăng nhập.",
        )
    })?;
    let session_id = tt_auth::hash_token_sha256(&raw_token);
    let now = Utc::now();
    let expires_at = now + ChronoDuration::seconds(SESSION_DURATION_SECS);

    sqlx::query(
        r#"
        INSERT INTO sessions (id, user_id, expires_at, user_agent, ip_prefix, last_used_at, device_kind, created_at)
        VALUES ($1, $2, $3, $4, $5, $6, $7, $6)
        "#,
    )
    .bind(&session_id)
    .bind(user_id)
    .bind(expires_at)
    .bind(&meta.user_agent)
    .bind(&meta.ip_prefix)
    .bind(now)
    .bind(device_kind)
    .execute(state.pool())
    .await
    .map_err(|_| {
        api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL_ERROR",
            "Không thể lưu phiên đăng nhập.",
        )
    })?;

    // Evict oldest sessions beyond cap
    if let Ok(rows) = sqlx::query(
        r#"
        SELECT id FROM sessions
        WHERE user_id = $1
        ORDER BY last_used_at DESC, created_at DESC
        "#,
    )
    .bind(user_id)
    .fetch_all(state.pool())
    .await
        && rows.len() > MAX_ACTIVE_SESSIONS_PER_USER
    {
        for row in &rows[MAX_ACTIVE_SESSIONS_PER_USER..] {
            if let Ok(old_id) = row.try_get::<String, _>("id") {
                let _ = sqlx::query("DELETE FROM sessions WHERE id = $1")
                    .bind(old_id)
                    .execute(state.pool())
                    .await;
            }
        }
    }

    Ok((
        raw_token,
        DbSession {
            id: session_id,
            device_kind: device_kind.to_string(),
            expires_at,
        },
    ))
}

async fn create_auth_token(
    state: &AppState,
    user_id: &str,
    token_type: &str,
    ttl_secs: i64,
) -> Result<String, Response> {
    let raw_token = tt_auth::generate_secure_token(Some(32.0)).map_err(|_| {
        api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL_ERROR",
            "Không thể tạo mã xác thực.",
        )
    })?;
    let token_hash = tt_auth::hash_token_sha256(&raw_token);
    let now = Utc::now();
    let expires_at = now + ChronoDuration::seconds(ttl_secs);
    let id = Uuid::new_v4().to_string();

    sqlx::query(
        r#"
        INSERT INTO auth_tokens (id, user_id, type, token_hash, expires_at, used_at, created_at)
        VALUES ($1, $2, $3, $4, $5, NULL, $6)
        "#,
    )
    .bind(id)
    .bind(user_id)
    .bind(token_type)
    .bind(token_hash)
    .bind(expires_at)
    .bind(now)
    .execute(state.pool())
    .await
    .map_err(|_| {
        api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL_ERROR",
            "Không thể lưu mã xác thực.",
        )
    })?;

    Ok(raw_token)
}

async fn write_audit_log(
    state: &AppState,
    user_id: Option<&str>,
    action: &str,
    meta: &RequestMeta,
    metadata: Value,
) {
    let id = Uuid::new_v4().to_string();
    let _ = sqlx::query(
        r#"
        INSERT INTO audit_log (id, user_id, action, ip_prefix, user_agent, metadata, created_at)
        VALUES ($1, $2, $3, $4, $5, $6, now())
        "#,
    )
    .bind(id)
    .bind(user_id)
    .bind(action)
    .bind(&meta.ip_prefix)
    .bind(&meta.user_agent)
    .bind(metadata)
    .execute(state.pool())
    .await;
}

// ---------------------------------------------------------------------------
// Body Parsing & Validation Helpers
// ---------------------------------------------------------------------------

async fn read_json_body(req: Request) -> Result<(HeaderMap, Value), Response> {
    let (parts, body) = req.into_parts();
    if let Some(len_hdr) = parts
        .headers
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        && let Ok(len) = len_hdr.parse::<usize>()
        && len > MAX_JSON_BYTES
    {
        return Err(api_error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "PAYLOAD_TOO_LARGE",
            "Dữ liệu gửi lên vượt quá dung lượng cho phép.",
        ));
    }

    let bytes: Bytes = axum::body::to_bytes(body, MAX_JSON_BYTES + 1)
        .await
        .map_err(|_| {
            api_error(
                StatusCode::PAYLOAD_TOO_LARGE,
                "PAYLOAD_TOO_LARGE",
                "Dữ liệu gửi lên vượt quá dung lượng cho phép.",
            )
        })?;
    if bytes.len() > MAX_JSON_BYTES {
        return Err(api_error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "PAYLOAD_TOO_LARGE",
            "Dữ liệu gửi lên vượt quá dung lượng cho phép.",
        ));
    }

    let val: Value = serde_json::from_slice(&bytes).map_err(|_| {
        api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Nội dung JSON gửi lên không hợp lệ.",
        )
    })?;
    Ok((parts.headers, val))
}

fn validation_error(issues: Vec<ValidationField>) -> Response {
    let first_msg = issues
        .first()
        .map(|i| i.message.as_str())
        .unwrap_or("Dữ liệu đầu vào không hợp lệ.");
    api_json(
        StatusCode::BAD_REQUEST,
        json!({
            "error": {
                "code": "VALIDATION_ERROR",
                "message": first_msg,
                "fields": issues,
            }
        }),
    )
}

fn is_valid_email(s: &str) -> bool {
    let trimmed = s.trim();
    if trimmed.is_empty() || trimmed.len() > 254 || !trimmed.is_ascii() || trimmed.contains(' ') {
        return false;
    }
    let Some((local, domain)) = trimmed.split_once('@') else {
        return false;
    };
    if local.is_empty() || domain.is_empty() || domain.contains('@') {
        return false;
    }
    let Some((d_head, d_tail)) = domain.rsplit_once('.') else {
        return false;
    };
    !d_head.is_empty() && d_tail.len() >= 2
}

fn is_valid_username(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'.' | b'-'))
}

fn is_common_weak_password(password: &str) -> bool {
    let normalized = password.trim().to_ascii_lowercase();
    if COMMON_WEAK_PASSWORDS.contains(&normalized.as_str()) {
        return true;
    }
    let mut chars = normalized.chars();
    if let Some(first) = chars.next() {
        return chars.all(|c| c == first);
    }
    false
}

fn validate_email_field(val: Option<&Value>, path: &str) -> Result<String, ValidationField> {
    if val.is_none() || val.is_some_and(Value::is_null) {
        return Err(ValidationField {
            path: path.to_string(),
            message: "Required".to_string(),
        });
    }
    let Some(v) = val.and_then(|x| x.as_str()) else {
        return Err(ValidationField {
            path: path.to_string(),
            message: "Địa chỉ email không hợp lệ.".to_string(),
        });
    };
    let normalized = v.trim().to_ascii_lowercase();
    if normalized.len() > 254 {
        return Err(ValidationField {
            path: path.to_string(),
            message: "Email quá dài.".to_string(),
        });
    }
    if !is_valid_email(&normalized) {
        return Err(ValidationField {
            path: path.to_string(),
            message: "Địa chỉ email không hợp lệ.".to_string(),
        });
    }
    Ok(normalized)
}

fn validate_strong_password(val: Option<&Value>, path: &str) -> Result<String, ValidationField> {
    let Some(s) = val.and_then(|x| x.as_str()) else {
        return Err(ValidationField {
            path: path.to_string(),
            message: "Mật khẩu phải có ít nhất 10 ký tự.".to_string(),
        });
    };
    let char_len = s.chars().count();
    if char_len < 10 {
        return Err(ValidationField {
            path: path.to_string(),
            message: "Mật khẩu phải có ít nhất 10 ký tự.".to_string(),
        });
    }
    if char_len > 128 {
        return Err(ValidationField {
            path: path.to_string(),
            message: "Mật khẩu tối đa 128 ký tự.".to_string(),
        });
    }
    if is_common_weak_password(s) {
        return Err(ValidationField {
            path: path.to_string(),
            message: "Mật khẩu này quá phổ biến, vui lòng chọn mật khẩu khó đoán hơn.".to_string(),
        });
    }
    Ok(s.to_string())
}

fn validate_login_input(body: &Value) -> Result<(String, bool, String), Response> {
    let Some(obj) = body.as_object() else {
        return Err(validation_error(vec![ValidationField {
            path: "".to_string(),
            message: "Dữ liệu đầu vào không hợp lệ.".to_string(),
        }]));
    };

    let mut issues = Vec::new();
    let id_field_path = if obj.get("identifier").is_none() && obj.get("email").is_some() {
        "email"
    } else {
        "identifier"
    };
    let raw_id = obj
        .get("identifier")
        .or_else(|| obj.get("email"))
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_ascii_lowercase());

    let identifier = match raw_id {
        None => {
            issues.push(ValidationField {
                path: id_field_path.to_string(),
                message: "Vui lòng nhập email hoặc tên đăng nhập.".to_string(),
            });
            String::new()
        }
        Some(ref s) if s.is_empty() => {
            issues.push(ValidationField {
                path: id_field_path.to_string(),
                message: "Vui lòng nhập email hoặc tên đăng nhập hợp lệ.".to_string(),
            });
            String::new()
        }
        Some(ref s) if s.chars().count() < 3 => {
            issues.push(ValidationField {
                path: id_field_path.to_string(),
                message: "Vui lòng nhập email hoặc tên đăng nhập hợp lệ.".to_string(),
            });
            String::new()
        }
        Some(ref s) if s.chars().count() > 254 => {
            issues.push(ValidationField {
                path: id_field_path.to_string(),
                message: "Thông tin đăng nhập quá dài.".to_string(),
            });
            String::new()
        }
        Some(s) => {
            if s.contains('@') {
                if !is_valid_email(&s) {
                    issues.push(ValidationField {
                        path: id_field_path.to_string(),
                        message: "Địa chỉ email không hợp lệ.".to_string(),
                    });
                }
            } else if s.len() > 30 || !is_valid_username(&s) {
                issues.push(ValidationField {
                    path: id_field_path.to_string(),
                    message: "Tên đăng nhập không hợp lệ.".to_string(),
                });
            }
            s
        }
    };

    let password = match obj.get("password") {
        None | Some(Value::Null) => {
            return Err(validation_error(vec![ValidationField {
                path: "password".to_string(),
                message: "Required".to_string(),
            }]));
        }
        Some(v) => match v.as_str() {
            None | Some("") => {
                issues.push(ValidationField {
                    path: "password".to_string(),
                    message: "Vui lòng nhập mật khẩu.".to_string(),
                });
                String::new()
            }
            Some(p) if p.chars().count() > 128 => {
                issues.push(ValidationField {
                    path: "password".to_string(),
                    message: "Mật khẩu tối đa 128 ký tự.".to_string(),
                });
                String::new()
            }
            Some(p) => p.to_string(),
        },
    };

    if !issues.is_empty() {
        return Err(validation_error(issues));
    }
    let is_email = identifier.contains('@');
    Ok((identifier, is_email, password))
}

fn sanitize_next_path(raw: Option<&str>, fallback: &str) -> String {
    let Some(candidate) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return fallback.to_string();
    };
    if !candidate.starts_with('/') || candidate.starts_with("//") || candidate.contains('\\') {
        return fallback.to_string();
    }
    candidate.to_string()
}

fn slugify_username_base(raw: &str) -> String {
    let cleaned: String = raw
        .to_ascii_lowercase()
        .chars()
        .filter(|c| matches!(c, 'a'..='z' | '0'..='9' | '_' | '.' | '-'))
        .collect();
    let trimmed = cleaned.trim_matches(|c| matches!(c, '.' | '_' | '-'));
    if trimmed.len() >= 3 {
        trimmed.chars().take(22).collect()
    } else {
        format!("user{trimmed}")
    }
}

async fn resolve_unique_username(
    state: &AppState,
    preferred: Option<&str>,
    email_fallback: &str,
) -> String {
    let fallback_prefix = email_fallback.split('@').next().unwrap_or("traveler");
    let base = slugify_username_base(preferred.unwrap_or(fallback_prefix));
    let exists: Option<(String,)> =
        sqlx::query_as("SELECT id FROM users WHERE username = $1 LIMIT 1")
            .bind(&base)
            .fetch_optional(state.pool())
            .await
            .ok()
            .flatten();
    if exists.is_none() {
        return base;
    }
    for _ in 0..6 {
        let suffix = &Uuid::new_v4().simple().to_string()[..4];
        let prefix: String = base.chars().take(25).collect();
        let candidate = format!("{prefix}_{suffix}");
        let taken: Option<(String,)> =
            sqlx::query_as("SELECT id FROM users WHERE username = $1 LIMIT 1")
                .bind(&candidate)
                .fetch_optional(state.pool())
                .await
                .ok()
                .flatten();
        if taken.is_none() {
            return candidate;
        }
    }
    format!("u_{}", &Uuid::new_v4().simple().to_string()[..12])
}

// ---------------------------------------------------------------------------
// Local Mail Outbox Helpers
// ---------------------------------------------------------------------------

async fn write_outbox_email(
    state: &AppState,
    to: &str,
    subject: &str,
    text: &str,
    html: &str,
) -> Result<(), Response> {
    if env_mail_driver() == "smtp" {
        return Ok(());
    }
    let outbox_dir = &state.config.outbox_dir;
    fs::create_dir_all(outbox_dir).await.map_err(|_| {
        api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL_ERROR",
            "Không thể ghi thư vào hộp thư cục bộ.",
        )
    })?;
    let id = Uuid::new_v4().to_string();
    let ts_ms = Utc::now().timestamp_millis();
    let filename = format!("{ts_ms}-{id}.json");
    let file_path = outbox_dir.join(filename);
    let record = json!({
        "id": id,
        "from": env_smtp_from(),
        "to": to,
        "subject": subject,
        "text": text,
        "html": html,
        "sentAt": Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
    });
    let serialized = serde_json::to_string_pretty(&record).unwrap_or_default();
    fs::write(file_path, serialized).await.map_err(|_| {
        api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL_ERROR",
            "Không thể ghi thư vào hộp thư cục bộ.",
        )
    })?;
    Ok(())
}

fn escape_html(input: &str) -> String {
    input
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

async fn send_verify_email(state: &AppState, user_id: &str, email: &str, display_name: &str) {
    let Ok(raw_token) =
        create_auth_token(state, user_id, "verify_email", VERIFY_EMAIL_TTL_SECS).await
    else {
        return;
    };
    let base_url = state.config.web_app_url.trim_end_matches('/');
    let encoded: String = url::form_urlencoded::byte_serialize(raw_token.as_bytes()).collect();
    let verify_url = format!("{base_url}/verify-email?token={encoded}");
    let safe_name = escape_html(display_name);
    let safe_url = escape_html(&verify_url);
    let text = format!(
        "Xin chào {display_name},\n\nCảm ơn bạn đã đăng ký Trip Tracker.\nVui lòng mở liên kết dưới đây để xác minh email (có hiệu lực trong 24 giờ, chỉ dùng 1 lần):\n{verify_url}\n\nNếu bạn không thực hiện yêu cầu này, hãy bỏ qua email này."
    );
    let html = format!(
        "<div style=\"font-family:system-ui,-apple-system,sans-serif;line-height:1.6;color:#0f172a;max-width:560px\"><h2 style=\"color:#0b6e99;margin-bottom:12px\">Xác minh email Trip Tracker</h2><p>Xin chào <strong>{safe_name}</strong>,</p><p>Nhấn vào nút bên dưới để xác minh địa chỉ email của bạn. Liên kết có hiệu lực trong <strong>24 giờ</strong> và chỉ sử dụng 1 lần.</p><p style=\"margin:24px 0\"><a href=\"{safe_url}\" style=\"display:inline-block;padding:12px 20px;background:#0b6e99;color:#ffffff;text-decoration:none;border-radius:10px;font-weight:600\">Xác minh email</a></p><p style=\"font-size:13px;color:#475569\">Hoặc sao chép liên kết: <a href=\"{safe_url}\">{safe_url}</a></p></div>"
    );
    let _ = write_outbox_email(
        state,
        email,
        "Xác minh địa chỉ email — Trip Tracker",
        &text,
        &html,
    )
    .await;
}

// ---------------------------------------------------------------------------
// Route Handlers
// ---------------------------------------------------------------------------

async fn handle_me(state: &AppState, req: Request) -> Response {
    let headers = req.headers().clone();
    let google_enabled = env_google_credentials().is_some();
    let local_mail_outbox = env_node_env() != "production" && env_mail_driver() == "local-outbox";
    let email_verification = env_require_email_verification();
    let features = json!({
        "googleOAuth": google_enabled,
        "localMailOutbox": local_mail_outbox,
        "emailVerification": email_verification,
    });

    match validate_session(state, &headers).await {
        None => api_json(
            StatusCode::OK,
            json!({
                "authenticated": false,
                "user": null,
                "features": features,
            }),
        ),
        Some((session, user)) => api_json(
            StatusCode::OK,
            json!({
                "authenticated": true,
                "user": to_public_user(&user),
                "session": {
                    "id": session.id,
                    "deviceKind": session.device_kind,
                    "expiresAt": session.expires_at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                },
                "features": features,
            }),
        ),
    }
}

async fn handle_login(state: &AppState, req: Request) -> Response {
    if let Err(res) = check_csrf(req.headers(), req.method(), &state.config.web_app_url) {
        return res;
    }
    let (headers, body) = match read_json_body(req).await {
        Ok(v) => v,
        Err(res) => return res,
    };
    execute_login(state, &headers, &body, "web", true).await
}

async fn handle_mobile_login(state: &AppState, req: Request) -> Response {
    let (headers, body) = match read_json_body(req).await {
        Ok(v) => v,
        Err(res) => return res,
    };
    execute_login(state, &headers, &body, "ios", false).await
}

async fn execute_login(
    state: &AppState,
    headers: &HeaderMap,
    body: &Value,
    device_kind: &str,
    set_cookie: bool,
) -> Response {
    let (identifier, is_email, password) = match validate_login_input(body) {
        Ok(v) => v,
        Err(res) => return res,
    };
    let meta = extract_meta(headers);
    let rate_key = format!("login:{}:{}", meta.ip_hmac, identifier);
    let ip_rate_key = format!("login_ip:{}", meta.ip_hmac);

    // Check existing rate limits without consuming on valid login
    let (rate_ok, _, rate_reset) = state
        .check_rate_limit(
            &rate_key,
            LOGIN_MAX_FAILURES + 1,
            std::time::Duration::from_secs(LOGIN_WINDOW_SECS),
        )
        .await;
    let (ip_ok, _, ip_reset) = state
        .check_rate_limit(
            &ip_rate_key,
            LOGIN_IP_MAX_FAILURES + 1,
            std::time::Duration::from_secs(LOGIN_WINDOW_SECS),
        )
        .await;
    if !rate_ok || !ip_ok {
        let reset = rate_reset.max(ip_reset);
        write_audit_log(
            state,
            None,
            "auth.login_rate_limited",
            &meta,
            json!({ "deviceKind": device_kind }),
        )
        .await;
        let mut res = api_error(
            StatusCode::TOO_MANY_REQUESTS,
            "RATE_LIMITED",
            "Bạn đã thử đăng nhập sai quá nhiều lần. Vui lòng thử lại sau 15 phút.",
        );
        apply_rate_limit_headers(res.headers_mut(), LOGIN_MAX_FAILURES, 0, reset);
        return res;
    }

    let query_sql = if is_email {
        "SELECT id, email::text AS email, email_verified_at, password_hash, username, display_name, avatar_url, bio, role, totp_secret_enc, created_at FROM users WHERE email = $1 AND deleted_at IS NULL LIMIT 1"
    } else {
        "SELECT id, email::text AS email, email_verified_at, password_hash, username, display_name, avatar_url, bio, role, totp_secret_enc, created_at FROM users WHERE username = $1 AND deleted_at IS NULL LIMIT 1"
    };

    let user_row = sqlx::query(query_sql)
        .bind(&identifier)
        .fetch_optional(state.pool())
        .await
        .ok()
        .flatten();

    let user = user_row.and_then(|row| {
        Some(DbUser {
            id: row.try_get("id").ok()?,
            email: row.try_get("email").ok()?,
            email_verified_at: row.try_get("email_verified_at").ok().flatten(),
            password_hash: row.try_get("password_hash").ok().flatten(),
            username: row.try_get("username").ok()?,
            display_name: row.try_get("display_name").ok()?,
            avatar_url: row.try_get("avatar_url").ok().flatten(),
            bio: row.try_get("bio").ok().flatten(),
            role: row.try_get("role").unwrap_or_else(|_| "user".to_string()),
            totp_secret_enc: row.try_get("totp_secret_enc").ok().flatten(),
            created_at: row.try_get("created_at").ok()?,
        })
    });

    let stored_hash = user.as_ref().and_then(|u| u.password_hash.clone());
    let candidate_pw = password.clone();
    let password_valid = tokio::task::spawn_blocking(move || {
        let rt = tokio::runtime::Handle::current();
        rt.block_on(tt_auth::verify_password_constant_time(
            stored_hash.as_deref(),
            &candidate_pw,
        ))
    })
    .await
    .unwrap_or(false);

    let Some(user) = user.filter(|_| password_valid) else {
        write_audit_log(
            state,
            None,
            "auth.login_failed",
            &meta,
            json!({ "deviceKind": device_kind }),
        )
        .await;
        return api_error(
            StatusCode::UNAUTHORIZED,
            "INVALID_CREDENTIALS",
            "Thông tin đăng nhập hoặc mật khẩu không đúng.",
        );
    };

    if user.totp_secret_enc.is_some() {
        let challenge_token =
            match create_auth_token(state, &user.id, "mfa_challenge", MFA_CHALLENGE_TTL_SECS).await
            {
                Ok(t) => t,
                Err(res) => return res,
            };
        write_audit_log(
            state,
            Some(&user.id),
            "auth.login_mfa_challenge",
            &meta,
            json!({ "deviceKind": device_kind }),
        )
        .await;
        return api_json(
            StatusCode::OK,
            json!({
                "requiresMfa": true,
                "challengeToken": challenge_token,
            }),
        );
    }

    let (raw_token, session) = match create_session(state, &user.id, device_kind, &meta).await {
        Ok(v) => v,
        Err(res) => return res,
    };
    write_audit_log(
        state,
        Some(&user.id),
        "auth.login_success",
        &meta,
        json!({ "deviceKind": device_kind, "method": "password" }),
    )
    .await;

    if set_cookie {
        let mut res = api_json(
            StatusCode::OK,
            json!({
                "requiresMfa": false,
                "user": to_public_user(&user),
            }),
        );
        append_set_cookie(
            &mut res,
            &build_session_set_cookie(state, &raw_token, session.expires_at),
        );
        res
    } else {
        api_json(
            StatusCode::OK,
            json!({
                "requiresMfa": false,
                "accessToken": raw_token,
                "tokenType": "Bearer",
                "expiresAt": session.expires_at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                "user": to_public_user(&user),
            }),
        )
    }
}

async fn handle_login_2fa(state: &AppState, req: Request) -> Response {
    let headers_pre = req.headers().clone();
    let is_mobile = headers_pre
        .get("x-client-kind")
        .and_then(|v| v.to_str().ok())
        == Some("ios");
    let is_pure_mobile = is_mobile
        && !headers_pre.contains_key("origin")
        && !headers_pre.contains_key("referer")
        && !headers_pre.contains_key("cookie");

    if !is_pure_mobile
        && let Err(res) = check_csrf(&headers_pre, req.method(), &state.config.web_app_url)
    {
        return res;
    }

    let (headers, body) = match read_json_body(req).await {
        Ok(v) => v,
        Err(res) => return res,
    };

    let Some(obj) = body.as_object() else {
        return validation_error(vec![ValidationField {
            path: "".to_string(),
            message: "Dữ liệu đầu vào không hợp lệ.".to_string(),
        }]);
    };

    let mut issues = Vec::new();
    let challenge_token = obj
        .get("challengeToken")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or("");
    if challenge_token.len() < 16 || challenge_token.len() > 256 {
        issues.push(ValidationField {
            path: "challengeToken".to_string(),
            message: "Phiên xác thực 2FA không hợp lệ.".to_string(),
        });
    }
    let code = obj
        .get("code")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or("");
    if code.len() < 6 || code.len() > 32 {
        issues.push(ValidationField {
            path: "code".to_string(),
            message: "Vui lòng nhập mã 6 số hoặc mã dự phòng.".to_string(),
        });
    }
    if !issues.is_empty() {
        return validation_error(issues);
    }

    let meta = extract_meta(&headers);
    let token_hash = tt_auth::hash_token_sha256(challenge_token);
    let challenge_rl = format!("mfa_challenge:{token_hash}");
    let ip_rl = format!("mfa_ip:{}", meta.ip_hmac);
    let (c_ok, _, _) = state
        .check_rate_limit(
            &challenge_rl,
            MFA_MAX_FAILURES + 1,
            std::time::Duration::from_secs(MFA_WINDOW_SECS),
        )
        .await;
    let (ip_ok, _, _) = state
        .check_rate_limit(
            &ip_rl,
            MFA_IP_MAX_FAILURES + 1,
            std::time::Duration::from_secs(MFA_WINDOW_SECS),
        )
        .await;
    if !c_ok || !ip_ok {
        return api_error(
            StatusCode::TOO_MANY_REQUESTS,
            "RATE_LIMITED",
            "Bạn đã nhập sai mã xác thực 2FA quá nhiều lần. Vui lòng thử lại sau ít phút.",
        );
    }

    let row = sqlx::query(
        r#"
        SELECT
            t.id AS token_id,
            u.id AS user_id,
            u.email::text AS email,
            u.email_verified_at,
            u.password_hash,
            u.username,
            u.display_name,
            u.avatar_url,
            u.bio,
            u.role,
            u.totp_secret_enc,
            u.created_at
        FROM auth_tokens t
        JOIN users u ON u.id = t.user_id
        WHERE t.token_hash = $1
          AND t.type = 'mfa_challenge'
          AND t.used_at IS NULL
          AND t.expires_at > now()
          AND u.deleted_at IS NULL
        LIMIT 1
        "#,
    )
    .bind(&token_hash)
    .fetch_optional(state.pool())
    .await
    .ok()
    .flatten();

    let Some(row) = row else {
        return api_error(
            StatusCode::BAD_REQUEST,
            "INVALID_OR_EXPIRED_TOKEN",
            "Phiên xác thực 2FA không hợp lệ hoặc đã hết hạn, vui lòng đăng nhập lại.",
        );
    };

    let token_id: String = row.try_get("token_id").unwrap_or_default();
    let totp_enc: Option<String> = row.try_get("totp_secret_enc").ok().flatten();
    let Some(totp_enc) = totp_enc else {
        return api_error(
            StatusCode::BAD_REQUEST,
            "INVALID_OR_EXPIRED_TOKEN",
            "Phiên xác thực 2FA không hợp lệ hoặc đã hết hạn, vui lòng đăng nhập lại.",
        );
    };

    let user = DbUser {
        id: row.try_get("user_id").unwrap_or_default(),
        email: row.try_get("email").unwrap_or_default(),
        email_verified_at: row.try_get("email_verified_at").ok().flatten(),
        password_hash: row.try_get("password_hash").ok().flatten(),
        username: row.try_get("username").unwrap_or_default(),
        display_name: row.try_get("display_name").unwrap_or_default(),
        avatar_url: row.try_get("avatar_url").ok().flatten(),
        bio: row.try_get("bio").ok().flatten(),
        role: row.try_get("role").unwrap_or_else(|_| "user".to_string()),
        totp_secret_enc: Some(totp_enc.clone()),
        created_at: row.try_get("created_at").unwrap_or_else(|_| Utc::now()),
    };

    let secret_base32 = match tt_auth::decrypt_secret(totp_enc, env_auth_encryption_key()) {
        Ok(s) => s,
        Err(_) => {
            return api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL_ERROR",
                "Không thể giải mã khóa xác thực 2FA.",
            );
        }
    };

    let totp_ok = tt_auth::verify_totp_code(secret_base32, code.to_string()).unwrap_or(false);
    let mut used_recovery_code = false;

    if !totp_ok {
        let normalized_rc = tt_auth::normalize_recovery_code(code.to_string()).unwrap_or_default();
        let rc_matched = if normalized_rc.len() >= 6 {
            let code_hash = tt_auth::hash_token_sha256(&normalized_rc);
            let claimed = sqlx::query(
                r#"
                UPDATE recovery_codes
                SET used_at = now()
                WHERE user_id = $1 AND code_hash = $2 AND used_at IS NULL
                RETURNING id
                "#,
            )
            .bind(&user.id)
            .bind(&code_hash)
            .fetch_optional(state.pool())
            .await
            .ok()
            .flatten();
            claimed.is_some()
        } else {
            false
        };

        if !rc_matched {
            write_audit_log(
                state,
                Some(&user.id),
                "auth.mfa_failed",
                &meta,
                json!({ "deviceKind": if is_mobile { "ios" } else { "web" } }),
            )
            .await;
            return api_error(
                StatusCode::UNAUTHORIZED,
                "INVALID_MFA_CODE",
                "Mã xác thực 2FA hoặc mã dự phòng không đúng.",
            );
        }
        used_recovery_code = true;
    }

    let claimed_token = sqlx::query(
        r#"
        UPDATE auth_tokens
        SET used_at = now()
        WHERE id = $1 AND used_at IS NULL AND expires_at > now()
        RETURNING id
        "#,
    )
    .bind(&token_id)
    .fetch_optional(state.pool())
    .await
    .ok()
    .flatten();
    if claimed_token.is_none() {
        return api_error(
            StatusCode::BAD_REQUEST,
            "INVALID_OR_EXPIRED_TOKEN",
            "Phiên xác thực 2FA không hợp lệ hoặc đã hết hạn, vui lòng đăng nhập lại.",
        );
    }

    let device_kind = if is_mobile { "ios" } else { "web" };
    let (raw_token, session) = match create_session(state, &user.id, device_kind, &meta).await {
        Ok(v) => v,
        Err(res) => return res,
    };

    write_audit_log(
        state,
        Some(&user.id),
        "auth.login_success",
        &meta,
        json!({
            "deviceKind": device_kind,
            "method": if used_recovery_code { "recovery_code" } else { "totp" }
        }),
    )
    .await;

    if is_mobile {
        api_json(
            StatusCode::OK,
            json!({
                "accessToken": raw_token,
                "tokenType": "Bearer",
                "expiresAt": session.expires_at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                "user": to_public_user(&user),
                "usedRecoveryCode": used_recovery_code,
            }),
        )
    } else {
        let mut res = api_json(
            StatusCode::OK,
            json!({
                "user": to_public_user(&user),
                "usedRecoveryCode": used_recovery_code,
            }),
        );
        append_set_cookie(
            &mut res,
            &build_session_set_cookie(state, &raw_token, session.expires_at),
        );
        res
    }
}

async fn handle_register(state: &AppState, req: Request) -> Response {
    if let Err(res) = check_csrf(req.headers(), req.method(), &state.config.web_app_url) {
        return res;
    }
    let (headers, body) = match read_json_body(req).await {
        Ok(v) => v,
        Err(res) => return res,
    };

    let Some(obj) = body.as_object() else {
        return api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Bạn cần đồng ý với Điều khoản sử dụng và Chính sách bảo vệ dữ liệu cá nhân để đăng ký.",
        );
    };

    if obj.get("acceptedTerms").and_then(|v| v.as_bool()) != Some(true) {
        return api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Bạn cần đồng ý với Điều khoản sử dụng và Chính sách bảo vệ dữ liệu cá nhân để đăng ký.",
        );
    }

    let mut issues = Vec::new();
    let email = match validate_email_field(obj.get("email"), "email") {
        Ok(e) => e,
        Err(f) => {
            issues.push(f);
            String::new()
        }
    };
    let password = match validate_strong_password(obj.get("password"), "password") {
        Ok(p) => p,
        Err(f) => {
            issues.push(f);
            String::new()
        }
    };
    let display_name = match obj
        .get("displayName")
        .and_then(|v| v.as_str())
        .map(str::trim)
    {
        None | Some("") => {
            issues.push(ValidationField {
                path: "displayName".to_string(),
                message: "Vui lòng nhập tên hiển thị.".to_string(),
            });
            String::new()
        }
        Some(s) if s.chars().count() > 80 => {
            issues.push(ValidationField {
                path: "displayName".to_string(),
                message: "Tên hiển thị tối đa 80 ký tự.".to_string(),
            });
            String::new()
        }
        Some(s) => s.to_string(),
    };
    let preferred_username = match obj.get("username") {
        None | Some(Value::Null) => None,
        Some(v) => {
            match v.as_str().map(|s| s.trim().to_ascii_lowercase()) {
                None => {
                    issues.push(ValidationField {
                        path: "username".to_string(),
                        message: "Tên đăng nhập tối thiểu 3 ký tự.".to_string(),
                    });
                    None
                }
                Some(ref s) if s.chars().count() < 3 => {
                    issues.push(ValidationField {
                        path: "username".to_string(),
                        message: "Tên đăng nhập tối thiểu 3 ký tự.".to_string(),
                    });
                    None
                }
                Some(ref s) if s.chars().count() > 30 => {
                    issues.push(ValidationField {
                        path: "username".to_string(),
                        message: "Tên đăng nhập tối đa 30 ký tự.".to_string(),
                    });
                    None
                }
                Some(ref s) if !is_valid_username(s) => {
                    issues.push(ValidationField {
                    path: "username".to_string(),
                    message: "Tên đăng nhập chỉ gồm chữ thường, số, dấu gạch dưới, chấm hoặc gạch ngang.".to_string(),
                });
                    None
                }
                Some(s) => Some(s),
            }
        }
    };

    if !issues.is_empty() {
        return validation_error(issues);
    }

    let meta = extract_meta(&headers);
    let require_verification = env_require_email_verification();
    let uniform_msg = if require_verification {
        "Yêu cầu đăng ký đã được tiếp nhận. Vui lòng kiểm tra hộp thư để xác minh địa chỉ email của bạn."
    } else {
        "Yêu cầu đăng ký đã được tiếp nhận. Bạn có thể đăng nhập ngay bây giờ."
    };

    let existing = sqlx::query(
        "SELECT id, email::text AS email, display_name, email_verified_at, deleted_at FROM users WHERE email = $1 LIMIT 1",
    )
    .bind(&email)
    .fetch_optional(state.pool())
    .await
    .ok()
    .flatten();

    if let Some(row) = existing {
        let pw_clone = password.clone();
        let _ = tokio::task::spawn_blocking(move || {
            let rt = tokio::runtime::Handle::current();
            rt.block_on(tt_auth::verify_password_constant_time(None, &pw_clone))
        })
        .await;

        let existing_id: String = row.try_get("id").unwrap_or_default();
        let existing_email: String = row.try_get("email").unwrap_or_default();
        let existing_name: String = row.try_get("display_name").unwrap_or_default();
        let verified_at: Option<DateTime<Utc>> = row.try_get("email_verified_at").ok().flatten();
        let deleted_at: Option<DateTime<Utc>> = row.try_get("deleted_at").ok().flatten();

        if require_verification && verified_at.is_none() && deleted_at.is_none() {
            send_verify_email(state, &existing_id, &existing_email, &existing_name).await;
        }
        write_audit_log(
            state,
            Some(&existing_id),
            "auth.register_duplicate_attempt",
            &meta,
            json!({ "status": "ignored" }),
        )
        .await;
        return api_json(
            StatusCode::CREATED,
            json!({
                "accepted": true,
                "message": uniform_msg,
            }),
        );
    }

    let pw_clone = password.clone();
    let password_hash =
        match tokio::task::spawn_blocking(move || tt_auth::hash_password(&pw_clone)).await {
            Ok(Ok(h)) => h,
            _ => {
                return api_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "INTERNAL_ERROR",
                    "Không thể xử lý mật khẩu.",
                );
            }
        };

    let username = resolve_unique_username(state, preferred_username.as_deref(), &email).await;
    let user_id = Uuid::new_v4().to_string();
    let now = Utc::now();
    let verified_at = if require_verification {
        None
    } else {
        Some(now)
    };
    let terms_version = obj
        .get("termsVersion")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("2026-04");

    let insert_res = sqlx::query(
        r#"
        INSERT INTO users (
            id, email, email_verified_at, password_hash, username, display_name,
            avatar_url, bio, totp_secret_enc, terms_accepted_at, terms_accepted_version,
            deleted_at, created_at, updated_at
        )
        VALUES ($1, $2, $3, $4, $5, $6, NULL, NULL, NULL, $7, $8, NULL, $7, $7)
        "#,
    )
    .bind(&user_id)
    .bind(&email)
    .bind(verified_at)
    .bind(&password_hash)
    .bind(&username)
    .bind(&display_name)
    .bind(now)
    .bind(terms_version)
    .execute(state.pool())
    .await;

    if insert_res.is_err() {
        return api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL_ERROR",
            "Không thể tạo tài khoản.",
        );
    }

    if require_verification {
        send_verify_email(state, &user_id, &email, &display_name).await;
    }

    write_audit_log(
        state,
        Some(&user_id),
        "auth.register",
        &meta,
        json!({
            "method": "password",
            "autoVerified": !require_verification,
            "termsAcceptedVersion": terms_version,
        }),
    )
    .await;

    api_json(
        StatusCode::CREATED,
        json!({
            "accepted": true,
            "message": uniform_msg,
        }),
    )
}

async fn handle_logout(state: &AppState, req: Request) -> Response {
    if let Err(res) = check_csrf(req.headers(), req.method(), &state.config.web_app_url) {
        return res;
    }
    let headers = req.headers().clone();
    let meta = extract_meta(&headers);
    if let Some((session, user)) = validate_session(state, &headers).await {
        let _ = sqlx::query("DELETE FROM sessions WHERE id = $1 AND user_id = $2")
            .bind(&session.id)
            .bind(&user.id)
            .execute(state.pool())
            .await;
        write_audit_log(state, Some(&user.id), "auth.logout", &meta, json!({})).await;
    }

    let mut res = api_json(StatusCode::OK, json!({ "loggedOut": true }));
    res.headers_mut().insert(
        axum::http::HeaderName::from_static("clear-site-data"),
        axum::http::HeaderValue::from_static("\"cache\""),
    );
    append_set_cookie(&mut res, &build_clear_session_set_cookie(state));
    res.headers_mut().insert(
        axum::http::HeaderName::from_static("clear-site-data"),
        axum::http::HeaderValue::from_static("\"cache\""),
    );
    res
}

async fn handle_forgot_password(state: &AppState, req: Request) -> Response {
    if let Err(res) = check_csrf(req.headers(), req.method(), &state.config.web_app_url) {
        return res;
    }
    let (headers, body) = match read_json_body(req).await {
        Ok(v) => v,
        Err(res) => return res,
    };
    let email = match validate_email_field(body.get("email"), "email") {
        Ok(e) => e,
        Err(f) => return validation_error(vec![f]),
    };

    let meta = extract_meta(&headers);
    if let Ok(Some(row)) = sqlx::query(
        "SELECT id, email::text AS email, display_name FROM users WHERE email = $1 AND deleted_at IS NULL LIMIT 1",
    )
    .bind(&email)
    .fetch_optional(state.pool())
    .await
    {
        let user_id: String = row.try_get("id").unwrap_or_default();
        let user_email: String = row.try_get("email").unwrap_or_default();
        let display_name: String = row.try_get("display_name").unwrap_or_default();
        if let Ok(raw_token) =
            create_auth_token(state, &user_id, "reset_password", RESET_PASSWORD_TTL_SECS).await
        {
            let base_url = state.config.web_app_url.trim_end_matches('/');
            let encoded: String =
                url::form_urlencoded::byte_serialize(raw_token.as_bytes()).collect();
            let reset_url = format!("{base_url}/reset-password?token={encoded}");
            let safe_name = escape_html(&display_name);
            let safe_url = escape_html(&reset_url);
            let text = format!(
                "Xin chào {display_name},\n\nChúng tôi nhận được yêu cầu đặt lại mật khẩu cho tài khoản Trip Tracker của bạn.\nMở liên kết dưới đây trong vòng 30 phút (chỉ dùng 1 lần):\n{reset_url}\n\nSau khi đặt lại mật khẩu, toàn bộ phiên đăng nhập trên các thiết bị khác sẽ tự động đăng xuất."
            );
            let html = format!(
                "<div style=\"font-family:system-ui,-apple-system,sans-serif;line-height:1.6;color:#0f172a;max-width:560px\"><h2 style=\"color:#0b6e99;margin-bottom:12px\">Đặt lại mật khẩu Trip Tracker</h2><p>Xin chào <strong>{safe_name}</strong>,</p><p>Nhấn vào nút dưới đây để tạo mật khẩu mới. Liên kết chỉ có hiệu lực trong <strong>30 phút</strong> và dùng 1 lần.</p><p style=\"margin:24px 0\"><a href=\"{safe_url}\" style=\"display:inline-block;padding:12px 20px;background:#0b6e99;color:#ffffff;text-decoration:none;border-radius:10px;font-weight:600\">Đặt lại mật khẩu</a></p><p style=\"font-size:13px;color:#475569\">Liên kết trực tiếp: <a href=\"{safe_url}\">{safe_url}</a></p></div>"
            );
            let _ = write_outbox_email(
                state,
                &user_email,
                "Đặt lại mật khẩu — Trip Tracker",
                &text,
                &html,
            )
            .await;
            write_audit_log(
                state,
                Some(&user_id),
                "auth.password_reset_requested",
                &meta,
                json!({}),
            )
            .await;
        }
    }

    api_json(
        StatusCode::OK,
        json!({
            "accepted": true,
            "message": "Nếu địa chỉ email tồn tại trong hệ thống, chúng tôi đã gửi liên kết đặt lại mật khẩu.",
        }),
    )
}

async fn handle_reset_password(state: &AppState, req: Request) -> Response {
    if let Err(res) = check_csrf(req.headers(), req.method(), &state.config.web_app_url) {
        return res;
    }
    let (headers, body) = match read_json_body(req).await {
        Ok(v) => v,
        Err(res) => return res,
    };

    let mut issues = Vec::new();
    let token = body
        .get("token")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or("");
    if token.len() < 16 || token.len() > 256 {
        issues.push(ValidationField {
            path: "token".to_string(),
            message: "Liên kết đặt lại mật khẩu không hợp lệ.".to_string(),
        });
    }
    let new_password = match validate_strong_password(body.get("newPassword"), "newPassword") {
        Ok(p) => p,
        Err(f) => {
            issues.push(f);
            String::new()
        }
    };
    if !issues.is_empty() {
        return validation_error(issues);
    }

    let token_hash = tt_auth::hash_token_sha256(token);
    let claimed = sqlx::query(
        r#"
        UPDATE auth_tokens
        SET used_at = now()
        WHERE token_hash = $1 AND type = 'reset_password' AND used_at IS NULL AND expires_at > now()
        RETURNING user_id
        "#,
    )
    .bind(&token_hash)
    .fetch_optional(state.pool())
    .await
    .ok()
    .flatten();

    let Some(row) = claimed else {
        return api_error(
            StatusCode::BAD_REQUEST,
            "INVALID_OR_EXPIRED_TOKEN",
            "Liên kết đặt lại mật khẩu không hợp lệ, đã sử dụng hoặc đã hết hạn.",
        );
    };
    let user_id: String = row.try_get("user_id").unwrap_or_default();

    let pw_clone = new_password.clone();
    let new_hash =
        match tokio::task::spawn_blocking(move || tt_auth::hash_password(&pw_clone)).await {
            Ok(Ok(h)) => h,
            _ => {
                return api_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "INTERNAL_ERROR",
                    "Không thể xử lý mật khẩu mới.",
                );
            }
        };

    let _ = sqlx::query("UPDATE users SET password_hash = $1, updated_at = now() WHERE id = $2")
        .bind(&new_hash)
        .bind(&user_id)
        .execute(state.pool())
        .await;
    let _ = sqlx::query(
        "UPDATE auth_tokens SET used_at = now() WHERE user_id = $1 AND type = 'reset_password' AND used_at IS NULL",
    )
    .bind(&user_id)
    .execute(state.pool())
    .await;
    let _ = sqlx::query("DELETE FROM sessions WHERE user_id = $1")
        .bind(&user_id)
        .execute(state.pool())
        .await;
    let _ = sqlx::query("DELETE FROM admin_sessions WHERE user_id = $1")
        .bind(&user_id)
        .execute(state.pool())
        .await;

    let meta = extract_meta(&headers);
    write_audit_log(
        state,
        Some(&user_id),
        "auth.password_reset_completed",
        &meta,
        json!({ "revokedAllSessions": true, "revokedAdminSessions": true }),
    )
    .await;

    let mut res = api_json(StatusCode::OK, json!({ "reset": true }));
    append_set_cookie(&mut res, &build_clear_session_set_cookie(state));
    res
}

async fn handle_magic_link_request(state: &AppState, req: Request) -> Response {
    if let Err(res) = check_csrf(req.headers(), req.method(), &state.config.web_app_url) {
        return res;
    }
    let (headers, body) = match read_json_body(req).await {
        Ok(v) => v,
        Err(res) => return res,
    };
    let email = match validate_email_field(body.get("email"), "email") {
        Ok(e) => e,
        Err(f) => return validation_error(vec![f]),
    };
    let raw_next = body.get("next").and_then(|v| v.as_str());
    let safe_next = sanitize_next_path(raw_next, "/trips");

    let meta = extract_meta(&headers);
    if let Ok(Some(row)) = sqlx::query(
        "SELECT id, email::text AS email, display_name FROM users WHERE email = $1 AND deleted_at IS NULL LIMIT 1",
    )
    .bind(&email)
    .fetch_optional(state.pool())
    .await
    {
        let user_id: String = row.try_get("id").unwrap_or_default();
        let user_email: String = row.try_get("email").unwrap_or_default();
        let display_name: String = row.try_get("display_name").unwrap_or_default();
        if let Ok(raw_token) =
            create_auth_token(state, &user_id, "magic_link", MAGIC_LINK_TTL_SECS).await
        {
            let base_url = state.config.web_app_url.trim_end_matches('/');
            let encoded_tok: String =
                url::form_urlencoded::byte_serialize(raw_token.as_bytes()).collect();
            let next_q = if safe_next != "/trips" {
                let enc_next: String =
                    url::form_urlencoded::byte_serialize(safe_next.as_bytes()).collect();
                format!("&next={enc_next}")
            } else {
                String::new()
            };
            let magic_url = format!("{base_url}/magic-link?token={encoded_tok}{next_q}");
            let safe_name = escape_html(&display_name);
            let safe_url = escape_html(&magic_url);
            let text = format!(
                "Xin chào {display_name},\n\nNhấn vào liên kết sau để đăng nhập nhanh vào Trip Tracker (có hiệu lực 15 phút, dùng 1 lần):\n{magic_url}\n\nNếu bạn không yêu cầu đăng nhập, hãy bỏ qua email này."
            );
            let html = format!(
                "<div style=\"font-family:system-ui,-apple-system,sans-serif;line-height:1.6;color:#0f172a;max-width:560px\"><h2 style=\"color:#0b6e99;margin-bottom:12px\">Đăng nhập nhanh Trip Tracker</h2><p>Xin chào <strong>{safe_name}</strong>,</p><p>Nhấn vào nút dưới đây để đăng nhập ngay không cần mật khẩu. Liên kết có hiệu lực trong <strong>15 phút</strong> và chỉ dùng 1 lần.</p><p style=\"margin:24px 0\"><a href=\"{safe_url}\" style=\"display:inline-block;padding:12px 20px;background:#0b6e99;color:#ffffff;text-decoration:none;border-radius:10px;font-weight:600\">Đăng nhập Trip Tracker</a></p><p style=\"font-size:13px;color:#475569\">Liên kết trực tiếp: <a href=\"{safe_url}\">{safe_url}</a></p></div>"
            );
            let _ = write_outbox_email(
                state,
                &user_email,
                "Liên kết đăng nhập nhanh — Trip Tracker",
                &text,
                &html,
            )
            .await;
            write_audit_log(
                state,
                Some(&user_id),
                "auth.magic_link_requested",
                &meta,
                json!({}),
            )
            .await;
        }
    }

    api_json(
        StatusCode::OK,
        json!({
            "accepted": true,
            "message": "Nếu địa chỉ email đã đăng ký, liên kết đăng nhập nhanh đã được gửi tới hộp thư của bạn.",
        }),
    )
}

async fn handle_magic_link_verify(state: &AppState, req: Request) -> Response {
    if let Err(res) = check_csrf(req.headers(), req.method(), &state.config.web_app_url) {
        return res;
    }
    let (headers, body) = match read_json_body(req).await {
        Ok(v) => v,
        Err(res) => return res,
    };
    let token = body
        .get("token")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or("");
    if token.len() < 16 || token.len() > 256 {
        return validation_error(vec![ValidationField {
            path: "token".to_string(),
            message: "Liên kết đăng nhập không hợp lệ.".to_string(),
        }]);
    }

    let token_hash = tt_auth::hash_token_sha256(token);
    let claimed = sqlx::query(
        r#"
        UPDATE auth_tokens
        SET used_at = now()
        WHERE token_hash = $1 AND type = 'magic_link' AND used_at IS NULL AND expires_at > now()
        RETURNING user_id
        "#,
    )
    .bind(&token_hash)
    .fetch_optional(state.pool())
    .await
    .ok()
    .flatten();

    let Some(token_row) = claimed else {
        return api_error(
            StatusCode::BAD_REQUEST,
            "INVALID_OR_EXPIRED_TOKEN",
            "Liên kết đăng nhập nhanh không hợp lệ, đã sử dụng hoặc đã hết hạn.",
        );
    };
    let user_id: String = token_row.try_get("user_id").unwrap_or_default();

    let user_row = sqlx::query(
        "SELECT id, email::text AS email, email_verified_at, password_hash, username, display_name, avatar_url, bio, role, totp_secret_enc, created_at FROM users WHERE id = $1 AND deleted_at IS NULL LIMIT 1",
    )
    .bind(&user_id)
    .fetch_optional(state.pool())
    .await
    .ok()
    .flatten();

    let Some(row) = user_row else {
        return api_error(
            StatusCode::BAD_REQUEST,
            "INVALID_OR_EXPIRED_TOKEN",
            "Liên kết đăng nhập nhanh không hợp lệ, đã sử dụng hoặc đã hết hạn.",
        );
    };

    let mut user = DbUser {
        id: row.try_get("id").unwrap_or_default(),
        email: row.try_get("email").unwrap_or_default(),
        email_verified_at: row.try_get("email_verified_at").ok().flatten(),
        password_hash: row.try_get("password_hash").ok().flatten(),
        username: row.try_get("username").unwrap_or_default(),
        display_name: row.try_get("display_name").unwrap_or_default(),
        avatar_url: row.try_get("avatar_url").ok().flatten(),
        bio: row.try_get("bio").ok().flatten(),
        role: row.try_get("role").unwrap_or_else(|_| "user".to_string()),
        totp_secret_enc: row.try_get("totp_secret_enc").ok().flatten(),
        created_at: row.try_get("created_at").unwrap_or_else(|_| Utc::now()),
    };

    if user.email_verified_at.is_none() {
        let now = Utc::now();
        let _ =
            sqlx::query("UPDATE users SET email_verified_at = $1, updated_at = $1 WHERE id = $2")
                .bind(now)
                .bind(&user.id)
                .execute(state.pool())
                .await;
        user.email_verified_at = Some(now);
    }

    let meta = extract_meta(&headers);
    if user.totp_secret_enc.is_some() {
        let challenge_token =
            match create_auth_token(state, &user.id, "mfa_challenge", MFA_CHALLENGE_TTL_SECS).await
            {
                Ok(t) => t,
                Err(res) => return res,
            };
        write_audit_log(
            state,
            Some(&user.id),
            "auth.magic_link_mfa_challenge",
            &meta,
            json!({ "deviceKind": "web" }),
        )
        .await;
        return api_json(
            StatusCode::OK,
            json!({
                "requiresMfa": true,
                "challengeToken": challenge_token,
            }),
        );
    }

    let (raw_token, session) = match create_session(state, &user.id, "web", &meta).await {
        Ok(v) => v,
        Err(res) => return res,
    };
    write_audit_log(
        state,
        Some(&user.id),
        "auth.magic_link_login",
        &meta,
        json!({ "deviceKind": "web" }),
    )
    .await;

    let mut res = api_json(
        StatusCode::OK,
        json!({
            "requiresMfa": false,
            "user": to_public_user(&user),
        }),
    );
    append_set_cookie(
        &mut res,
        &build_session_set_cookie(state, &raw_token, session.expires_at),
    );
    res
}

async fn handle_verify_email(state: &AppState, req: Request) -> Response {
    if let Err(res) = check_csrf(req.headers(), req.method(), &state.config.web_app_url) {
        return res;
    }
    let (headers, body) = match read_json_body(req).await {
        Ok(v) => v,
        Err(res) => return res,
    };
    let token = body
        .get("token")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or("");
    if token.len() < 16 || token.len() > 256 {
        return validation_error(vec![ValidationField {
            path: "token".to_string(),
            message: "Liên kết xác minh không hợp lệ.".to_string(),
        }]);
    }

    let token_hash = tt_auth::hash_token_sha256(token);
    let claimed = sqlx::query(
        r#"
        UPDATE auth_tokens
        SET used_at = now()
        WHERE token_hash = $1 AND type = 'verify_email' AND used_at IS NULL AND expires_at > now()
        RETURNING user_id
        "#,
    )
    .bind(&token_hash)
    .fetch_optional(state.pool())
    .await
    .ok()
    .flatten();

    let Some(row) = claimed else {
        return api_error(
            StatusCode::BAD_REQUEST,
            "INVALID_OR_EXPIRED_TOKEN",
            "Liên kết xác minh email không hợp lệ, đã sử dụng hoặc đã hết hạn.",
        );
    };
    let user_id: String = row.try_get("user_id").unwrap_or_default();

    let _ = sqlx::query(
        "UPDATE users SET email_verified_at = now(), updated_at = now() WHERE id = $1 AND email_verified_at IS NULL",
    )
    .bind(&user_id)
    .execute(state.pool())
    .await;

    let meta = extract_meta(&headers);
    write_audit_log(state, Some(&user_id), "auth.verify_email", &meta, json!({})).await;
    api_json(StatusCode::OK, json!({ "verified": true }))
}

async fn handle_resend_verification(state: &AppState, req: Request) -> Response {
    if let Err(res) = check_csrf(req.headers(), req.method(), &state.config.web_app_url) {
        return res;
    }
    if !env_require_email_verification() {
        return api_json(
            StatusCode::OK,
            json!({
                "accepted": true,
                "message": "Tính năng xác minh email hiện đang tạm tắt; bạn có thể sử dụng tài khoản ngay.",
            }),
        );
    }

    let (headers, body) = match read_json_body(req).await {
        Ok(v) => v,
        Err(res) => return res,
    };
    let email = match validate_email_field(body.get("email"), "email") {
        Ok(e) => e,
        Err(f) => return validation_error(vec![f]),
    };

    let meta = extract_meta(&headers);
    if let Ok(Some(row)) = sqlx::query(
        "SELECT id, email::text AS email, display_name, email_verified_at FROM users WHERE email = $1 AND deleted_at IS NULL LIMIT 1",
    )
    .bind(&email)
    .fetch_optional(state.pool())
    .await
    {
        let verified: Option<DateTime<Utc>> = row.try_get("email_verified_at").ok().flatten();
        if verified.is_none() {
            let user_id: String = row.try_get("id").unwrap_or_default();
            let user_email: String = row.try_get("email").unwrap_or_default();
            let display_name: String = row.try_get("display_name").unwrap_or_default();
            send_verify_email(state, &user_id, &user_email, &display_name).await;
            write_audit_log(
                state,
                Some(&user_id),
                "auth.verify_email_resent",
                &meta,
                json!({}),
            )
            .await;
        }
    }

    api_json(
        StatusCode::OK,
        json!({
            "accepted": true,
            "message": "Nếu tài khoản chưa được xác minh, liên kết xác minh mới đã được gửi tới email của bạn.",
        }),
    )
}

async fn handle_2fa_setup(state: &AppState, req: Request) -> Response {
    if let Err(res) = check_csrf(req.headers(), req.method(), &state.config.web_app_url) {
        return res;
    }
    let (_, user) = match require_session(state, req.headers()).await {
        Ok(v) => v,
        Err(res) => return res,
    };
    if let Err(res) = assert_verified_user(&user) {
        return res;
    }

    let secret_base32 = tt_auth::generate_totp_secret_base32();
    let otpauth_uri = tt_auth::build_totp_uri(json!({
        "email": user.email,
        "secretBase32": secret_base32,
    }))
    .unwrap_or_default();

    api_json(
        StatusCode::OK,
        json!({
            "secretBase32": secret_base32,
            "otpauthUri": otpauth_uri,
        }),
    )
}

async fn handle_2fa_enable(state: &AppState, req: Request) -> Response {
    if let Err(res) = check_csrf(req.headers(), req.method(), &state.config.web_app_url) {
        return res;
    }
    let headers_pre = req.headers().clone();
    let (_, user) = match require_session(state, &headers_pre).await {
        Ok(v) => v,
        Err(res) => return res,
    };
    if let Err(res) = assert_verified_user(&user) {
        return res;
    }

    let (headers, body) = match read_json_body(req).await {
        Ok(v) => v,
        Err(res) => return res,
    };
    let mut issues = Vec::new();
    let secret_base32 = body
        .get("secretBase32")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or("");
    if secret_base32.len() < 16 || secret_base32.len() > 128 {
        issues.push(ValidationField {
            path: "secretBase32".to_string(),
            message: "Khóa bí mật 2FA không hợp lệ.".to_string(),
        });
    }
    let code = body
        .get("code")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or("");
    if code.len() != 6 || !code.bytes().all(|b| b.is_ascii_digit()) {
        issues.push(ValidationField {
            path: "code".to_string(),
            message: "Mã xác thực 2FA phải gồm đúng 6 chữ số.".to_string(),
        });
    }
    if !issues.is_empty() {
        return validation_error(issues);
    }

    if !tt_auth::verify_totp_code(secret_base32.to_string(), code.to_string()).unwrap_or(false) {
        return api_error(
            StatusCode::BAD_REQUEST,
            "INVALID_MFA_CODE",
            "Mã xác thực 6 chữ số không đúng. Vui lòng kiểm tra lại đồng hồ trên thiết bị.",
        );
    }

    let encrypted_secret =
        match tt_auth::encrypt_secret(secret_base32.to_string(), env_auth_encryption_key()) {
            Ok(s) => s,
            Err(_) => {
                return api_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "INTERNAL_ERROR",
                    "Không thể mã hóa khóa 2FA.",
                );
            }
        };
    let recovery_codes = tt_auth::generate_recovery_codes(Some(8.0)).unwrap_or_default();
    let now = Utc::now();

    let _ = sqlx::query("UPDATE users SET totp_secret_enc = $1, updated_at = $2 WHERE id = $3")
        .bind(&encrypted_secret)
        .bind(now)
        .bind(&user.id)
        .execute(state.pool())
        .await;

    let _ = sqlx::query("DELETE FROM recovery_codes WHERE user_id = $1")
        .bind(&user.id)
        .execute(state.pool())
        .await;

    for rc in &recovery_codes {
        let norm = tt_auth::normalize_recovery_code(rc.clone()).unwrap_or_default();
        let code_hash = tt_auth::hash_token_sha256(&norm);
        let _ = sqlx::query(
            "INSERT INTO recovery_codes (id, user_id, code_hash, used_at, created_at) VALUES ($1, $2, $3, NULL, $4)",
        )
        .bind(Uuid::new_v4().to_string())
        .bind(&user.id)
        .bind(code_hash)
        .bind(now)
        .execute(state.pool())
        .await;
    }

    let meta = extract_meta(&headers);
    write_audit_log(
        state,
        Some(&user.id),
        "auth.2fa_enabled",
        &meta,
        json!({ "recoveryCodesCount": recovery_codes.len() }),
    )
    .await;

    api_json(
        StatusCode::OK,
        json!({
            "enabled": true,
            "recoveryCodes": recovery_codes,
        }),
    )
}

async fn handle_2fa_disable(state: &AppState, req: Request) -> Response {
    if let Err(res) = check_csrf(req.headers(), req.method(), &state.config.web_app_url) {
        return res;
    }
    let headers_pre = req.headers().clone();
    let (_, user) = match require_session(state, &headers_pre).await {
        Ok(v) => v,
        Err(res) => return res,
    };
    if let Err(res) = assert_verified_user(&user) {
        return res;
    }

    let (headers, body) = match read_json_body(req).await {
        Ok(v) => v,
        Err(res) => return res,
    };
    let code = body
        .get("code")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or("");
    if code.len() < 6 || code.len() > 32 {
        return validation_error(vec![ValidationField {
            path: "code".to_string(),
            message: "Vui lòng nhập mã TOTP hoặc mã dự phòng.".to_string(),
        }]);
    }

    let Some(totp_enc) = user.totp_secret_enc.clone() else {
        return api_json(StatusCode::OK, json!({ "enabled": false }));
    };

    let secret_base32 = match tt_auth::decrypt_secret(totp_enc, env_auth_encryption_key()) {
        Ok(s) => s,
        Err(_) => {
            return api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL_ERROR",
                "Không thể giải mã khóa xác thực 2FA.",
            );
        }
    };

    let totp_ok = tt_auth::verify_totp_code(secret_base32, code.to_string()).unwrap_or(false);
    let rc_ok = if !totp_ok {
        let norm = tt_auth::normalize_recovery_code(code.to_string()).unwrap_or_default();
        if norm.len() >= 6 {
            let code_hash = tt_auth::hash_token_sha256(&norm);
            sqlx::query(
                "UPDATE recovery_codes SET used_at = now() WHERE user_id = $1 AND code_hash = $2 AND used_at IS NULL RETURNING id",
            )
            .bind(&user.id)
            .bind(&code_hash)
            .fetch_optional(state.pool())
            .await
            .ok()
            .flatten()
            .is_some()
        } else {
            false
        }
    } else {
        false
    };

    if !totp_ok && !rc_ok {
        return api_error(
            StatusCode::UNAUTHORIZED,
            "INVALID_MFA_CODE",
            "Mã xác thực 2FA hoặc mã dự phòng không đúng.",
        );
    }

    let _ =
        sqlx::query("UPDATE users SET totp_secret_enc = NULL, updated_at = now() WHERE id = $1")
            .bind(&user.id)
            .execute(state.pool())
            .await;
    let _ = sqlx::query("DELETE FROM recovery_codes WHERE user_id = $1")
        .bind(&user.id)
        .execute(state.pool())
        .await;

    let meta = extract_meta(&headers);
    write_audit_log(state, Some(&user.id), "auth.2fa_disabled", &meta, json!({})).await;
    api_json(StatusCode::OK, json!({ "enabled": false }))
}

async fn handle_sessions_list(state: &AppState, req: Request) -> Response {
    let (session, user) = match require_session(state, req.headers()).await {
        Ok(v) => v,
        Err(res) => return res,
    };

    let rows = sqlx::query(
        r#"
        SELECT id, device_kind, user_agent, ip_prefix, last_used_at, expires_at, created_at
        FROM sessions
        WHERE user_id = $1 AND expires_at > now()
        ORDER BY last_used_at DESC
        "#,
    )
    .bind(&user.id)
    .fetch_all(state.pool())
    .await
    .unwrap_or_default();

    let items: Vec<Value> = rows
        .into_iter()
        .filter_map(|row| {
            let id: String = row.try_get("id").ok()?;
            let device_kind: String = row.try_get("device_kind").ok()?;
            let user_agent: Option<String> = row.try_get("user_agent").ok().flatten();
            let ip_prefix: Option<String> = row.try_get("ip_prefix").ok().flatten();
            let last_used_at: DateTime<Utc> = row.try_get("last_used_at").ok()?;
            let expires_at: DateTime<Utc> = row.try_get("expires_at").ok()?;
            let created_at: DateTime<Utc> = row.try_get("created_at").ok()?;
            Some(json!({
                "id": id,
                "deviceKind": device_kind,
                "userAgent": user_agent,
                "ipPrefix": ip_prefix,
                "lastUsedAt": last_used_at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                "expiresAt": expires_at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                "createdAt": created_at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                "isCurrent": id == session.id,
            }))
        })
        .collect();

    api_json(StatusCode::OK, json!({ "sessions": items }))
}

async fn handle_sessions_revoke(
    state: &AppState,
    params: HashMap<String, String>,
    req: Request,
) -> Response {
    if let Err(res) = check_csrf(req.headers(), req.method(), &state.config.web_app_url) {
        return res;
    }
    let headers = req.headers().clone();
    let (session, user) = match require_session(state, &headers).await {
        Ok(v) => v,
        Err(res) => return res,
    };
    let Some(target_id) = params.get("id").cloned().filter(|s| !s.is_empty()) else {
        return api_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "Không tìm thấy phiên đăng nhập cần thu hồi.",
        );
    };

    let deleted = sqlx::query("DELETE FROM sessions WHERE id = $1 AND user_id = $2 RETURNING id")
        .bind(&target_id)
        .bind(&user.id)
        .fetch_optional(state.pool())
        .await
        .ok()
        .flatten();

    if deleted.is_none() {
        return api_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "Không tìm thấy phiên đăng nhập cần thu hồi.",
        );
    }

    let meta = extract_meta(&headers);
    let prefix: String = target_id.chars().take(8).collect();
    write_audit_log(
        state,
        Some(&user.id),
        "auth.session_revoked",
        &meta,
        json!({ "revokedSessionIdPrefix": prefix }),
    )
    .await;

    let mut res = api_json(StatusCode::OK, json!({ "revoked": true, "id": target_id }));
    if target_id == session.id {
        append_set_cookie(&mut res, &build_clear_session_set_cookie(state));
    }
    res
}

async fn handle_sessions_revoke_others(state: &AppState, req: Request) -> Response {
    if let Err(res) = check_csrf(req.headers(), req.method(), &state.config.web_app_url) {
        return res;
    }
    let headers = req.headers().clone();
    let (session, user) = match require_session(state, &headers).await {
        Ok(v) => v,
        Err(res) => return res,
    };

    let deleted = sqlx::query("DELETE FROM sessions WHERE user_id = $1 AND id <> $2 RETURNING id")
        .bind(&user.id)
        .bind(&session.id)
        .fetch_all(state.pool())
        .await
        .unwrap_or_default();

    let revoked_count = deleted.len();
    let meta = extract_meta(&headers);
    write_audit_log(
        state,
        Some(&user.id),
        "auth.sessions_revoked_others",
        &meta,
        json!({ "revokedCount": revoked_count }),
    )
    .await;

    api_json(StatusCode::OK, json!({ "revokedCount": revoked_count }))
}

// ---------------------------------------------------------------------------
// Google OAuth Handlers
// ---------------------------------------------------------------------------

async fn handle_google_start(state: &AppState, req: Request) -> Response {
    let Some((client_id, _)) = env_google_credentials() else {
        return api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "OAUTH_NOT_CONFIGURED",
            "Đăng nhập bằng Google hiện chưa khả dụng trên máy chủ này.",
        );
    };

    let raw_next = req.uri().query().and_then(|q| {
        url::form_urlencoded::parse(q.as_bytes())
            .find(|(k, _)| k == "next")
            .map(|(_, v)| v.into_owned())
    });
    let safe_next = sanitize_next_path(raw_next.as_deref(), "/trips");

    let oauth_state = tt_auth::generate_secure_token(Some(24.0)).unwrap_or_default();
    let code_verifier = tt_auth::generate_secure_token(Some(32.0)).unwrap_or_default();
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(code_verifier.as_bytes()));
    let redirect_uri = format!(
        "{}/api/auth/google/callback",
        state.config.web_app_url.trim_end_matches('/')
    );

    let mut auth_url =
        Url::parse("https://accounts.google.com/o/oauth2/v2/auth").expect("valid google auth url");
    auth_url
        .query_pairs_mut()
        .append_pair("response_type", "code")
        .append_pair("client_id", &client_id)
        .append_pair("redirect_uri", &redirect_uri)
        .append_pair("state", &oauth_state)
        .append_pair("scope", "openid profile email")
        .append_pair("code_challenge", &challenge)
        .append_pair("code_challenge_method", "S256");

    let mut res = (StatusCode::TEMPORARY_REDIRECT, "").into_response();
    apply_security_headers(res.headers_mut(), true);
    if let Ok(loc) = HeaderValue::from_str(auth_url.as_str()) {
        res.headers_mut()
            .insert(HeaderName::from_static("location"), loc);
    }
    append_set_cookie(
        &mut res,
        &build_oauth_temp_cookie(
            state,
            GOOGLE_OAUTH_STATE_COOKIE,
            &oauth_state,
            GOOGLE_OAUTH_COOKIE_MAX_AGE_SECS,
        ),
    );
    append_set_cookie(
        &mut res,
        &build_oauth_temp_cookie(
            state,
            GOOGLE_OAUTH_VERIFIER_COOKIE,
            &code_verifier,
            GOOGLE_OAUTH_COOKIE_MAX_AGE_SECS,
        ),
    );
    append_set_cookie(
        &mut res,
        &build_oauth_temp_cookie(
            state,
            GOOGLE_OAUTH_NEXT_COOKIE,
            &safe_next,
            GOOGLE_OAUTH_COOKIE_MAX_AGE_SECS,
        ),
    );
    res
}

async fn handle_google_callback(state: &AppState, req: Request) -> Response {
    let base_app_url = state.config.web_app_url.trim_end_matches('/');
    let headers = req.headers().clone();
    let next_path = extract_cookie(&headers, GOOGLE_OAUTH_NEXT_COOKIE)
        .map(|v| sanitize_next_path(Some(&decode_cookie_val(&v)), "/trips"))
        .unwrap_or_else(|| "/trips".to_string());

    let redirect_with_error = |error_code: &str, message: &str| -> Response {
        let mut target = Url::parse(&format!("{base_app_url}/login"))
            .unwrap_or_else(|_| Url::parse("http://localhost:3000/login").expect("fallback url"));
        {
            let mut qp = target.query_pairs_mut();
            qp.append_pair("oauth_error", error_code);
            qp.append_pair("message", message);
            if next_path != "/trips" {
                qp.append_pair("next", &next_path);
            }
        }
        let mut res = (StatusCode::TEMPORARY_REDIRECT, "").into_response();
        apply_security_headers(res.headers_mut(), true);
        if let Ok(loc) = HeaderValue::from_str(target.as_str()) {
            res.headers_mut()
                .insert(HeaderName::from_static("location"), loc);
        }
        for name in [
            GOOGLE_OAUTH_STATE_COOKIE,
            GOOGLE_OAUTH_VERIFIER_COOKIE,
            GOOGLE_OAUTH_NEXT_COOKIE,
        ] {
            append_set_cookie(&mut res, &build_oauth_temp_cookie(state, name, "", 0));
        }
        res
    };

    let Some((client_id, client_secret)) = env_google_credentials() else {
        return redirect_with_error(
            "OAUTH_NOT_CONFIGURED",
            "Đăng nhập bằng Google hiện chưa khả dụng trên máy chủ này.",
        );
    };

    let query_map: HashMap<String, String> = req
        .uri()
        .query()
        .map(|q| {
            url::form_urlencoded::parse(q.as_bytes())
                .into_owned()
                .collect()
        })
        .unwrap_or_default();

    let code = query_map.get("code").map(String::as_str).unwrap_or("");
    let state_param = query_map.get("state").map(String::as_str).unwrap_or("");
    let stored_state = extract_cookie(&headers, GOOGLE_OAUTH_STATE_COOKIE)
        .map(|v| decode_cookie_val(&v))
        .unwrap_or_default();
    let code_verifier = extract_cookie(&headers, GOOGLE_OAUTH_VERIFIER_COOKIE)
        .map(|v| decode_cookie_val(&v))
        .unwrap_or_default();

    let state_ok = !code.is_empty()
        && !state_param.is_empty()
        && !stored_state.is_empty()
        && !code_verifier.is_empty()
        && tt_auth::constant_time_equals(state_param.to_string(), stored_state).unwrap_or(false);

    if !state_ok {
        return redirect_with_error(
            "OAUTH_STATE_MISMATCH",
            "Phiên đăng nhập Google không hợp lệ hoặc đã hết hạn. Vui lòng thử lại.",
        );
    }

    let redirect_uri = format!("{base_app_url}/api/auth/google/callback");
    let client = tt_auth::reqwest::Client::new();
    let token_res = client
        .post("https://oauth2.googleapis.com/token")
        .form(&[
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", &redirect_uri),
            ("client_id", &client_id),
            ("client_secret", &client_secret),
            ("code_verifier", &code_verifier),
        ])
        .send()
        .await;

    let Ok(resp) = token_res else {
        return redirect_with_error(
            "OAUTH_FAILED",
            "Không thể xác thực mã đăng nhập từ Google, vui lòng thử lại.",
        );
    };
    if !resp.status().is_success() {
        return redirect_with_error(
            "OAUTH_FAILED",
            "Không thể xác thực mã đăng nhập từ Google, vui lòng thử lại.",
        );
    }
    let Ok(token_json) = resp.json::<Value>().await else {
        return redirect_with_error(
            "OAUTH_FAILED",
            "Dữ liệu hồ sơ từ Google không hợp lệ, vui lòng thử lại.",
        );
    };
    let Some(id_token) = token_json.get("id_token").and_then(|v| v.as_str()) else {
        return redirect_with_error(
            "OAUTH_FAILED",
            "Dữ liệu hồ sơ từ Google không hợp lệ, vui lòng thử lại.",
        );
    };
    let parts: Vec<&str> = id_token.split('.').collect();
    if parts.len() != 3 {
        return redirect_with_error(
            "OAUTH_FAILED",
            "Dữ liệu hồ sơ từ Google không hợp lệ, vui lòng thử lại.",
        );
    }
    let Ok(claims_bytes) = URL_SAFE_NO_PAD.decode(parts[1].as_bytes()) else {
        return redirect_with_error(
            "OAUTH_FAILED",
            "Dữ liệu hồ sơ từ Google không hợp lệ, vui lòng thử lại.",
        );
    };
    let Ok(claims) = serde_json::from_slice::<Value>(&claims_bytes) else {
        return redirect_with_error(
            "OAUTH_FAILED",
            "Dữ liệu hồ sơ từ Google không hợp lệ, vui lòng thử lại.",
        );
    };

    let sub = claims.get("sub").and_then(|v| v.as_str()).unwrap_or("");
    let email = claims
        .get("email")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_default();
    let email_verified = claims
        .get("email_verified")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if sub.is_empty() || !is_valid_email(&email) {
        return redirect_with_error(
            "OAUTH_FAILED",
            "Dữ liệu hồ sơ từ Google không hợp lệ, vui lòng thử lại.",
        );
    }
    if !email_verified {
        return redirect_with_error(
            "OAUTH_FAILED",
            "Tài khoản Google của bạn chưa xác minh địa chỉ email.",
        );
    }

    let display_name = claims
        .get("name")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| email.split('@').next().unwrap_or("Người dùng"))
        .to_string();
    let avatar_url = claims
        .get("picture")
        .and_then(|v| v.as_str())
        .map(str::to_string);

    let meta = extract_meta(&headers);
    let now = Utc::now();

    // 1. Check existing linked OAuth account
    let linked = sqlx::query(
        r#"
        SELECT u.id
        FROM oauth_accounts oa
        JOIN users u ON u.id = oa.user_id
        WHERE oa.provider = 'google' AND oa.provider_user_id = $1 AND u.deleted_at IS NULL
        LIMIT 1
        "#,
    )
    .bind(sub)
    .fetch_optional(state.pool())
    .await
    .ok()
    .flatten();

    let user_id = if let Some(row) = linked {
        let uid: String = row.try_get("id").unwrap_or_default();
        write_audit_log(
            state,
            Some(&uid),
            "auth.oauth_google_login",
            &meta,
            json!({ "deviceKind": "web" }),
        )
        .await;
        uid
    } else if let Some(existing_row) = sqlx::query(
        "SELECT id, email_verified_at FROM users WHERE email = $1 AND deleted_at IS NULL LIMIT 1",
    )
    .bind(&email)
    .fetch_optional(state.pool())
    .await
    .ok()
    .flatten()
    {
        let uid: String = existing_row.try_get("id").unwrap_or_default();
        let verified_at: Option<DateTime<Utc>> =
            existing_row.try_get("email_verified_at").ok().flatten();
        if verified_at.is_none() {
            write_audit_log(
                state,
                Some(&uid),
                "auth.oauth_link_blocked_unverified",
                &meta,
                json!({ "provider": "google" }),
            )
            .await;
            return redirect_with_error(
                "OAUTH_UNVERIFIED_LINK_BLOCKED",
                "Email này đã được đăng ký nhưng chưa xác minh. Vui lòng xác minh email trước khi liên kết với Google.",
            );
        }
        let _ = sqlx::query(
            "INSERT INTO oauth_accounts (provider, provider_user_id, user_id, created_at) VALUES ('google', $1, $2, $3)",
        )
        .bind(sub)
        .bind(&uid)
        .bind(now)
        .execute(state.pool())
        .await;
        write_audit_log(
            state,
            Some(&uid),
            "auth.oauth_google_linked",
            &meta,
            json!({ "deviceKind": "web" }),
        )
        .await;
        uid
    } else {
        let uid = Uuid::new_v4().to_string();
        let username = resolve_unique_username(state, None, &email).await;
        let inserted = sqlx::query(
            r#"
            INSERT INTO users (id, email, email_verified_at, password_hash, username, display_name, avatar_url, bio, totp_secret_enc, deleted_at, created_at, updated_at)
            VALUES ($1, $2, $3, NULL, $4, $5, $6, NULL, NULL, NULL, $3, $3)
            "#,
        )
        .bind(&uid)
        .bind(&email)
        .bind(now)
        .bind(&username)
        .bind(&display_name)
        .bind(&avatar_url)
        .execute(state.pool())
        .await;
        if inserted.is_err() {
            return redirect_with_error(
                "OAUTH_FAILED",
                "Đăng nhập bằng Google thất bại, vui lòng thử lại.",
            );
        }
        let _ = sqlx::query(
            "INSERT INTO oauth_accounts (provider, provider_user_id, user_id, created_at) VALUES ('google', $1, $2, $3)",
        )
        .bind(sub)
        .bind(&uid)
        .bind(now)
        .execute(state.pool())
        .await;
        write_audit_log(
            state,
            Some(&uid),
            "auth.oauth_google_register",
            &meta,
            json!({ "deviceKind": "web" }),
        )
        .await;
        uid
    };

    let Ok((raw_token, session)) = create_session(state, &user_id, "web", &meta).await else {
        return redirect_with_error(
            "OAUTH_FAILED",
            "Đăng nhập bằng Google thất bại, vui lòng thử lại.",
        );
    };

    let target = format!("{base_app_url}{next_path}");
    let mut res = (StatusCode::TEMPORARY_REDIRECT, "").into_response();
    apply_security_headers(res.headers_mut(), true);
    if let Ok(loc) = HeaderValue::from_str(&target) {
        res.headers_mut()
            .insert(HeaderName::from_static("location"), loc);
    }
    append_set_cookie(
        &mut res,
        &build_session_set_cookie(state, &raw_token, session.expires_at),
    );
    for name in [
        GOOGLE_OAUTH_STATE_COOKIE,
        GOOGLE_OAUTH_VERIFIER_COOKIE,
        GOOGLE_OAUTH_NEXT_COOKIE,
    ] {
        append_set_cookie(&mut res, &build_oauth_temp_cookie(state, name, "", 0));
    }
    res
}

// ---------------------------------------------------------------------------
// Dev Mail Outbox Viewer
// ---------------------------------------------------------------------------

async fn handle_dev_mail(state: &AppState, _req: Request) -> Response {
    if env_node_env() == "production" || env_mail_driver() != "local-outbox" {
        return api_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "Không khả dụng ở môi trường hiện tại.",
        );
    }

    let outbox_dir: &Path = &state.config.outbox_dir;
    let mut dir_entries = match fs::read_dir(outbox_dir).await {
        Ok(d) => d,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return api_json(StatusCode::OK, json!({ "emails": [] }));
        }
        Err(_) => {
            return api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL_ERROR",
                "Không thể đọc hộp thư cục bộ.",
            );
        }
    };

    let mut json_files: Vec<PathBuf> = Vec::new();
    while let Ok(Some(entry)) = dir_entries.next_entry().await {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) == Some("json") {
            json_files.push(path);
        }
    }
    json_files.sort();
    json_files.reverse();
    json_files.truncate(30);

    let mut emails: Vec<Value> = Vec::with_capacity(json_files.len());
    for path in json_files {
        if let Ok(raw) = fs::read_to_string(&path).await
            && let Ok(parsed) = serde_json::from_str::<Value>(&raw)
        {
            emails.push(parsed);
        }
    }

    api_json(StatusCode::OK, json!({ "emails": emails }))
}
