use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use axum::Json;
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::Utc;
use hmac::{Hmac, Mac};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};
use tokio::sync::Mutex;
use url::Url;
use uuid::Uuid;

use crate::http::{api_error, api_json, apply_security_headers, enforce_rate_limit};
use crate::state::{AppState, get_state};

pub const ADMIN_PROD_SESSION_COOKIE_NAME: &str = "__Host-trip_admin_session";
pub const ADMIN_DEV_SESSION_COOKIE_NAME: &str = "trip_admin_session";
pub const ADMIN_SLIDING_TTL_SECS: i64 = 15 * 60;
pub const ADMIN_ABSOLUTE_TTL_SECS: i64 = 8 * 60 * 60;
pub const ADMIN_MAX_SESSIONS_PER_USER: usize = 3;
const MIN_ADMIN_SECRET_LEN: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdminDeploymentMode {
    Loopback,
    CloudflareAccess,
    SessionHandoff,
}

impl AdminDeploymentMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Loopback => "loopback",
            Self::CloudflareAccess => "cloudflare-access",
            Self::SessionHandoff => "session-handoff",
        }
    }
}

#[derive(Debug, Clone)]
pub struct ValidatedAdminSecurityConfig {
    pub mode: AdminDeploymentMode,
    pub node_env: String,
    pub cf_access_team_domain: Option<String>,
    pub cf_access_policy_aud: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AdminActor {
    pub id: String,
    pub email: String,
    pub role: String,
}

pub fn validate_admin_startup_security() -> Result<ValidatedAdminSecurityConfig, (String, String)> {
    let node_env = std::env::var("NODE_ENV")
        .unwrap_or_else(|_| "development".to_string())
        .trim()
        .to_ascii_lowercase();
    let is_prod = node_env == "production";

    let raw_mode = std::env::var("ADMIN_DEPLOYMENT_MODE")
        .unwrap_or_else(|_| {
            if is_prod {
                String::new()
            } else {
                "loopback".to_string()
            }
        })
        .trim()
        .to_ascii_lowercase();

    let mode = match raw_mode.as_str() {
        "loopback" => AdminDeploymentMode::Loopback,
        "cloudflare-access" => AdminDeploymentMode::CloudflareAccess,
        "session-handoff" => AdminDeploymentMode::SessionHandoff,
        _ => {
            return Err((
                "INVALID_DEPLOYMENT_MODE".to_string(),
                "ADMIN_DEPLOYMENT_MODE phải là \"loopback\", \"cloudflare-access\" hoặc \"session-handoff\" (fail-closed).".to_string(),
            ));
        }
    };

    if is_prod {
        let auth_key = std::env::var("AUTH_ENCRYPTION_KEY").unwrap_or_default();
        let media_key = std::env::var("MEDIA_SIGNING_SECRET").unwrap_or_default();
        if auth_key.trim().is_empty() || media_key.trim().is_empty() {
            return Err((
                "MISSING_SIGNING_SECRETS".to_string(),
                "Môi trường production bắt buộc cấu hình AUTH_ENCRYPTION_KEY và MEDIA_SIGNING_SECRET.".to_string(),
            ));
        }
    }

    let mut cf_domain = None;
    let mut cf_aud = None;
    if mode == AdminDeploymentMode::CloudflareAccess {
        let domain = std::env::var("CF_ACCESS_TEAM_DOMAIN")
            .unwrap_or_default()
            .trim()
            .trim_start_matches("https://")
            .trim_start_matches("http://")
            .trim_end_matches('/')
            .to_string();
        let aud = std::env::var("CF_ACCESS_POLICY_AUD")
            .unwrap_or_default()
            .trim()
            .to_string();
        if domain.is_empty() || !domain.contains('.') || aud.is_empty() {
            return Err((
                "MISSING_CF_ACCESS_CONFIG".to_string(),
                "Chế độ cloudflare-access bắt buộc cấu hình hợp lệ CF_ACCESS_TEAM_DOMAIN và CF_ACCESS_POLICY_AUD.".to_string(),
            ));
        }
        cf_domain = Some(domain);
        cf_aud = Some(aud);
    }

    if mode == AdminDeploymentMode::SessionHandoff {
        let auth_key = std::env::var("AUTH_ENCRYPTION_KEY").unwrap_or_default();
        if auth_key.trim().len() < MIN_ADMIN_SECRET_LEN {
            return Err((
                "MISSING_SIGNING_SECRETS".to_string(),
                format!(
                    "Chế độ session-handoff bắt buộc cấu hình AUTH_ENCRYPTION_KEY tối thiểu {MIN_ADMIN_SECRET_LEN} ký tự."
                ),
            ));
        }
    }

    Ok(ValidatedAdminSecurityConfig {
        mode,
        node_env,
        cf_access_team_domain: cf_domain,
        cf_access_policy_aud: cf_aud,
    })
}

fn is_loopback_address(addr: &str) -> bool {
    let clean = addr.trim().to_ascii_lowercase();
    matches!(
        clean.as_str(),
        "127.0.0.1" | "::1" | "::ffff:127.0.0.1" | "localhost"
    )
}

fn find_external_proxy_header(headers: &HeaderMap) -> Option<&'static str> {
    const PROXY_HEADERS: &[&str] = &[
        "x-forwarded-for",
        "x-forwarded-host",
        "x-forwarded-proto",
        "x-real-ip",
        "cf-connecting-ip",
        "cf-ray",
        "cf-visitor",
        "forwarded",
        "via",
    ];
    for name in PROXY_HEADERS {
        if let Some(v) = headers.get(*name).and_then(|hv| hv.to_str().ok())
            && !v.trim().is_empty()
        {
            return Some(name);
        }
    }
    None
}

/// Same-Origin CSRF verifier for `apps/admin` state-changing requests.
/// Unlike consumer routes, admin BFF mutations NEVER allow Bearer-token CSRF exemptions.
pub fn verify_admin_csrf_origin(
    headers: &HeaderMap,
    method: &Method,
    admin_app_url: &str,
) -> Result<(), Response> {
    if matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS) {
        return Ok(());
    }

    let mut allowed_hosts = HashSet::new();
    if let Ok(u) = Url::parse(admin_app_url)
        && let Some(h) = u.host_str()
    {
        let hp = match u.port() {
            Some(p) => format!("{h}:{p}").to_ascii_lowercase(),
            None => h.to_ascii_lowercase(),
        };
        allowed_hosts.insert(hp);
    }
    if let Some(host) = headers.get("host").and_then(|v| v.to_str().ok()) {
        allowed_hosts.insert(host.trim().to_ascii_lowercase());
    }
    if let Some(fwd) = headers
        .get("x-forwarded-host")
        .and_then(|v| v.to_str().ok())
        && let Some(first) = fwd.split(',').next()
    {
        let t = first.trim().to_ascii_lowercase();
        if !t.is_empty() {
            allowed_hosts.insert(t);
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
            "Yêu cầu quản trị bị từ chối vì thiếu thông tin nguồn gốc (CSRF).",
        ));
    };

    let parsed = Url::parse(candidate_url).map_err(|_| {
        api_error(
            StatusCode::FORBIDDEN,
            "CSRF_REJECTED",
            "Nguồn gốc yêu cầu quản trị không hợp lệ (CSRF).",
        )
    })?;

    let parsed_host = match (parsed.host_str(), parsed.port()) {
        (Some(h), Some(p)) => format!("{h}:{p}").to_ascii_lowercase(),
        (Some(h), None) => h.to_ascii_lowercase(),
        _ => {
            return Err(api_error(
                StatusCode::FORBIDDEN,
                "CSRF_REJECTED",
                "Nguồn gốc yêu cầu quản trị không hợp lệ (CSRF).",
            ));
        }
    };

    if !allowed_hosts.contains(&parsed_host) {
        return Err(api_error(
            StatusCode::FORBIDDEN,
            "CSRF_REJECTED",
            "Nguồn gốc yêu cầu quản trị không khớp với máy chủ (CSRF).",
        ));
    }

    Ok(())
}

fn is_https_admin_app(admin_app_url: &str, node_env: &str) -> bool {
    node_env == "production" && admin_app_url.to_ascii_lowercase().starts_with("https://")
}

fn requires_strict_host_admin_cookie(
    admin_app_url: &str,
    node_env: &str,
    headers: &HeaderMap,
) -> bool {
    if is_https_admin_app(admin_app_url, node_env) {
        return true;
    }
    let proto = headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.split(',').next())
        .map(|s| s.trim().to_ascii_lowercase());
    node_env == "production" && proto.as_deref() == Some("https")
}

fn extract_strict_admin_session_cookie(
    headers: &HeaderMap,
    strict_host_only: bool,
) -> Option<String> {
    let cookie_hdr = headers.get("cookie")?.to_str().ok()?;
    let mut prod_tok = None;
    let mut dev_tok = None;
    for part in cookie_hdr.split(';') {
        if let Some((k, v)) = part.trim().split_once('=') {
            let key = k.trim();
            let val = v.trim();
            if val.is_empty() {
                continue;
            }
            if key == ADMIN_PROD_SESSION_COOKIE_NAME {
                prod_tok = Some(val.to_string());
            } else if key == ADMIN_DEV_SESSION_COOKIE_NAME {
                dev_tok = Some(val.to_string());
            }
        }
    }
    if prod_tok.is_some() {
        return prod_tok;
    }
    if strict_host_only { None } else { dev_tok }
}

pub async fn require_admin_bff_access(
    state: &AppState,
    headers: &HeaderMap,
    method: &Method,
    require_admin_role: bool,
    check_csrf: bool,
) -> Result<AdminActor, Response> {
    let config = validate_admin_startup_security()
        .map_err(|(code, msg)| api_error(StatusCode::INTERNAL_SERVER_ERROR, &code, &msg))?;

    if check_csrf {
        verify_admin_csrf_origin(headers, method, &state.config.admin_app_url)?;
    }

    match config.mode {
        AdminDeploymentMode::Loopback => {
            if config.node_env == "production" {
                return Err(api_error(
                    StatusCode::FORBIDDEN,
                    "FORBIDDEN",
                    "Chế độ loopback không được phép hoạt động trên môi trường production.",
                ));
            }
            if let Some(proxy_hdr) = find_external_proxy_header(headers) {
                return Err(api_error(
                    StatusCode::FORBIDDEN,
                    "LOOPBACK_ONLY",
                    &format!(
                        "Cổng quản trị đang ở chế độ nội bộ loopback, từ chối yêu cầu đi qua proxy ({proxy_hdr})."
                    ),
                ));
            }
            if let Some(host_hdr) = headers.get("host").and_then(|v| v.to_str().ok()) {
                let h = host_hdr.trim().to_ascii_lowercase();
                if !h.is_empty() {
                    let hostname_only = if h.starts_with('[') {
                        h.find(']').map(|idx| &h[1..idx]).unwrap_or(&h)
                    } else {
                        h.split(':').next().unwrap_or(&h)
                    };
                    if !is_loopback_address(hostname_only) {
                        return Err(api_error(
                            StatusCode::FORBIDDEN,
                            "LOOPBACK_ONLY",
                            "Tên máy chủ không thuộc phạm vi loopback nội bộ.",
                        ));
                    }
                }
            }
            Ok(AdminActor {
                id: "loopback".to_string(),
                email: "local-operator@localhost".to_string(),
                role: "admin".to_string(),
            })
        }
        AdminDeploymentMode::SessionHandoff => {
            let strict = requires_strict_host_admin_cookie(
                &state.config.admin_app_url,
                &config.node_env,
                headers,
            );
            let Some(raw_cookie) = extract_strict_admin_session_cookie(headers, strict) else {
                return Err(api_error(
                    StatusCode::FORBIDDEN,
                    "EDGE_IDENTITY_REQUIRED",
                    "Vui lòng đăng nhập từ tài khoản Quản trị viên trên Trip-Tracker để truy cập cổng quản trị.",
                ));
            };

            let token_hash = tt_auth::handoff::hash_admin_session_token(raw_cookie)
                .map_err(|e| api_error(StatusCode::INTERNAL_SERVER_ERROR, "INTERNAL_ERROR", &e))?;

            let actor = verify_admin_session_token(state.pool(), &token_hash)
                .await
                .map_err(|_| {
                    api_error(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "INTERNAL_ERROR",
                        "Đã xảy ra lỗi hệ thống, vui lòng thử lại sau.",
                    )
                })?
                .ok_or_else(|| {
                    api_error(
                        StatusCode::UNAUTHORIZED,
                        "UNAUTHORIZED",
                        "Phiên quản trị không hợp lệ hoặc đã hết hạn. Vui lòng mở lại từ Trip-Tracker.",
                    )
                })?;

            if require_admin_role && actor.role != "admin" {
                return Err(api_error(
                    StatusCode::FORBIDDEN,
                    "FORBIDDEN",
                    "Chỉ quản trị viên mới được phép thực hiện thao tác này.",
                ));
            }
            Ok(actor)
        }
        AdminDeploymentMode::CloudflareAccess => {
            let team_domain = config.cf_access_team_domain.as_deref().unwrap_or_default();
            let policy_aud = config.cf_access_policy_aud.as_deref().unwrap_or_default();
            let jwt = headers
                .get("cf-access-jwt-assertion")
                .and_then(|v| v.to_str().ok())
                .map(str::trim)
                .unwrap_or("");

            if jwt.is_empty() || team_domain.is_empty() || policy_aud.is_empty() {
                return Err(api_error(
                    StatusCode::FORBIDDEN,
                    "EDGE_IDENTITY_REQUIRED",
                    "Yêu cầu xác thực Cloudflare Access hợp lệ để truy cập cổng quản trị.",
                ));
            }

            let email = verify_cf_access_jwt(jwt, team_domain, policy_aud)
                .await
                .map_err(|_| {
                    api_error(
                        StatusCode::FORBIDDEN,
                        "EDGE_IDENTITY_REQUIRED",
                        "Token Cloudflare Access không hợp lệ hoặc không thể xác minh khóa JWKS.",
                    )
                })?;

            let normalized_email = email.trim().to_ascii_lowercase();
            let row = sqlx::query(
                r#"
                SELECT id, email::text AS email, role
                FROM users
                WHERE lower(email::text) = $1
                  AND deleted_at IS NULL
                  AND role IN ('admin', 'moderator')
                LIMIT 1
                "#,
            )
            .bind(&normalized_email)
            .fetch_optional(state.pool())
            .await
            .map_err(|_| {
                api_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "INTERNAL_ERROR",
                    "Đã xảy ra lỗi hệ thống, vui lòng thử lại sau.",
                )
            })?
            .ok_or_else(|| {
                api_error(
                    StatusCode::FORBIDDEN,
                    "FORBIDDEN",
                    "Tài khoản Cloudflare Access không có quyền truy cập Cổng Quản trị.",
                )
            })?;

            let actor = AdminActor {
                id: row.try_get("id").unwrap_or_default(),
                email: row.try_get("email").unwrap_or_default(),
                role: row.try_get("role").unwrap_or_default(),
            };
            if require_admin_role && actor.role != "admin" {
                return Err(api_error(
                    StatusCode::FORBIDDEN,
                    "FORBIDDEN",
                    "Chỉ quản trị viên mới được phép thực hiện thao tác này.",
                ));
            }
            Ok(actor)
        }
    }
}

async fn verify_admin_session_token(
    pool: &PgPool,
    token_hash: &str,
) -> Result<Option<AdminActor>, sqlx::Error> {
    let clean = token_hash.trim();
    if clean.is_empty() {
        return Ok(None);
    }

    let row = sqlx::query(
        r#"
        SELECT u.id, u.email::text AS email, u.role, s.last_used_at
        FROM admin_sessions s
        INNER JOIN users u ON u.id = s.user_id
        WHERE s.id = $1
          AND s.expires_at > now()
          AND s.absolute_expires_at > now()
          AND u.deleted_at IS NULL
          AND u.role = 'admin'
        LIMIT 1
        "#,
    )
    .bind(clean)
    .fetch_optional(pool)
    .await?;

    let Some(row) = row else {
        return Ok(None);
    };

    let last_used: Option<chrono::DateTime<Utc>> = row.try_get("last_used_at").ok().flatten();
    let should_touch = match last_used {
        Some(ts) => (Utc::now() - ts).num_seconds() >= 60,
        None => true,
    };
    if should_touch {
        let next_exp = Utc::now() + chrono::Duration::seconds(ADMIN_SLIDING_TTL_SECS);
        let _ = sqlx::query(
            r#"
            UPDATE admin_sessions
            SET last_used_at = now(),
                expires_at = LEAST(absolute_expires_at, $2)
            WHERE id = $1
            "#,
        )
        .bind(clean)
        .bind(next_exp)
        .execute(pool)
        .await;
    }

    Ok(Some(AdminActor {
        id: row.try_get("id").unwrap_or_default(),
        email: row.try_get("email").unwrap_or_default(),
        role: "admin".to_string(),
    }))
}

#[derive(Debug, Clone, Deserialize)]
struct JwkKey {
    kid: Option<String>,
    kty: Option<String>,
    n: Option<String>,
    e: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct JwksResponse {
    keys: Vec<JwkKey>,
}

struct CachedJwks {
    keys: Vec<JwkKey>,
    expires_at: Instant,
}

static JWKS_CACHE: OnceLock<Mutex<HashMap<String, CachedJwks>>> = OnceLock::new();

async fn fetch_jwks(team_domain: &str) -> Result<Vec<JwkKey>, String> {
    let cache = JWKS_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    {
        let guard = cache.lock().await;
        if let Some(entry) = guard.get(team_domain)
            && entry.expires_at > Instant::now()
        {
            return Ok(entry.keys.clone());
        }
    }

    let url = format!("https://{team_domain}/cdn-cgi/access/certs");
    let client = tt_auth::reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
        .map_err(|e| e.to_string())?;
    let resp = client.get(&url).send().await.map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("jwks http {}", resp.status()));
    }
    let body: JwksResponse = resp.json().await.map_err(|e| e.to_string())?;
    let mut guard = cache.lock().await;
    guard.insert(
        team_domain.to_string(),
        CachedJwks {
            keys: body.keys.clone(),
            expires_at: Instant::now() + Duration::from_secs(300),
        },
    );
    Ok(body.keys)
}

async fn verify_cf_access_jwt(
    token: &str,
    team_domain: &str,
    policy_aud: &str,
) -> Result<String, String> {
    let parts: Vec<&str> = token.split('.').collect();
    if parts.len() != 3 {
        return Err("invalid jwt format".to_string());
    }
    let header_bytes = URL_SAFE_NO_PAD
        .decode(parts[0])
        .map_err(|_| "invalid header b64".to_string())?;
    let payload_bytes = URL_SAFE_NO_PAD
        .decode(parts[1])
        .map_err(|_| "invalid payload b64".to_string())?;
    let sig_bytes = URL_SAFE_NO_PAD
        .decode(parts[2])
        .map_err(|_| "invalid sig b64".to_string())?;

    let header: Value =
        serde_json::from_slice(&header_bytes).map_err(|_| "invalid header json".to_string())?;
    let payload: Value =
        serde_json::from_slice(&payload_bytes).map_err(|_| "invalid payload json".to_string())?;

    if header.get("alg").and_then(Value::as_str) != Some("RS256") {
        return Err("unsupported alg".to_string());
    }
    let kid = header.get("kid").and_then(Value::as_str);

    let now_sec = Utc::now().timestamp();
    let exp = payload
        .get("exp")
        .and_then(Value::as_i64)
        .ok_or_else(|| "missing exp".to_string())?;
    if exp <= now_sec {
        return Err("token expired".to_string());
    }
    if let Some(nbf) = payload.get("nbf").and_then(Value::as_i64)
        && nbf > now_sec + 30
    {
        return Err("token not yet valid".to_string());
    }

    let expected_iss = format!("https://{team_domain}");
    let iss = payload
        .get("iss")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim_end_matches('/');
    if iss != expected_iss {
        return Err("issuer mismatch".to_string());
    }

    let aud_ok = match payload.get("aud") {
        Some(Value::String(s)) => s == policy_aud,
        Some(Value::Array(arr)) => arr.iter().any(|v| v.as_str() == Some(policy_aud)),
        _ => false,
    };
    if !aud_ok {
        return Err("aud mismatch".to_string());
    }

    let email = payload
        .get("email")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "missing email claim".to_string())?
        .to_string();

    let keys = fetch_jwks(team_domain).await?;
    let matched_key = keys
        .into_iter()
        .find(|k| {
            k.kty.as_deref() == Some("RSA")
                && match (kid, k.kid.as_deref()) {
                    (Some(a), Some(b)) => a == b,
                    (None, _) => true,
                    _ => false,
                }
        })
        .ok_or_else(|| "no matching jwk".to_string())?;

    let n_b64 = matched_key.n.ok_or_else(|| "missing n".to_string())?;
    let e_b64 = matched_key.e.ok_or_else(|| "missing e".to_string())?;
    let n_bytes = URL_SAFE_NO_PAD
        .decode(n_b64)
        .map_err(|_| "invalid n".to_string())?;
    let e_bytes = URL_SAFE_NO_PAD
        .decode(e_b64)
        .map_err(|_| "invalid e".to_string())?;

    let signing_input = format!("{}.{}", parts[0], parts[1]);
    let digest = Sha256::digest(signing_input.as_bytes());
    if !verify_rs256_pkcs1v15(&n_bytes, &e_bytes, &sig_bytes, &digest) {
        return Err("signature verification failed".to_string());
    }

    Ok(email)
}

/// Pure-Rust RSA PKCS#1 v1.5 SHA-256 signature verification (RFC 8017).
fn verify_rs256_pkcs1v15(n_be: &[u8], e_be: &[u8], sig_be: &[u8], sha256_digest: &[u8]) -> bool {
    if n_be.is_empty() || e_be.is_empty() || sig_be.len() != n_be.len() || sha256_digest.len() != 32
    {
        return false;
    }
    let m_be = modpow_be(sig_be, e_be, n_be);
    let k = n_be.len();
    if m_be.len() != k || k < 11 + 19 + 32 {
        return false;
    }
    // DigestInfo prefix for SHA-256 (19 bytes)
    const DIGEST_INFO_SHA256: [u8; 19] = [
        0x30, 0x31, 0x30, 0x0d, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01,
        0x05, 0x00, 0x04, 0x20,
    ];
    let ps_len = k - 3 - 19 - 32;
    if m_be[0] != 0x00 || m_be[1] != 0x01 {
        return false;
    }
    if !m_be[2..2 + ps_len].iter().all(|&b| b == 0xff) {
        return false;
    }
    if m_be[2 + ps_len] != 0x00 {
        return false;
    }
    let di_start = 3 + ps_len;
    if m_be[di_start..di_start + 19] != DIGEST_INFO_SHA256 {
        return false;
    }
    &m_be[di_start + 19..] == sha256_digest
}

fn modpow_be(base_be: &[u8], exp_be: &[u8], mod_be: &[u8]) -> Vec<u8> {
    let k = mod_be.len();
    let mut res = vec![0u8; k];
    res[k - 1] = 1;
    let base = mod_reduce_be(base_be, mod_be);
    for &byte in exp_be {
        for bit in (0..8).rev() {
            res = modmul_be(&res, &res, mod_be);
            if (byte >> bit) & 1 == 1 {
                res = modmul_be(&res, &base, mod_be);
            }
        }
    }
    res
}

fn cmp_be(a: &[u8], b: &[u8]) -> std::cmp::Ordering {
    let a_trim = a
        .iter()
        .position(|&x| x != 0)
        .map(|i| &a[i..])
        .unwrap_or(&[]);
    let b_trim = b
        .iter()
        .position(|&x| x != 0)
        .map(|i| &b[i..])
        .unwrap_or(&[]);
    a_trim
        .len()
        .cmp(&b_trim.len())
        .then_with(|| a_trim.cmp(b_trim))
}

fn sub_be_in_place(a: &mut [u8], b: &[u8]) {
    let mut borrow: i16 = 0;
    let a_len = a.len();
    let b_len = b.len();
    for i in 0..a_len {
        let av = a[a_len - 1 - i] as i16;
        let bv = if i < b_len {
            b[b_len - 1 - i] as i16
        } else {
            0
        };
        let diff = av - bv - borrow;
        if diff < 0 {
            a[a_len - 1 - i] = (diff + 256) as u8;
            borrow = 1;
        } else {
            a[a_len - 1 - i] = diff as u8;
            borrow = 0;
        }
    }
}

fn mod_reduce_be(a: &[u8], m: &[u8]) -> Vec<u8> {
    let k = m.len();
    let mut rem = vec![0u8; k];
    for &byte in a {
        for bit in (0..8).rev() {
            let mut carry = (byte >> bit) & 1;
            for i in (0..k).rev() {
                let next_carry = (rem[i] >> 7) & 1;
                rem[i] = (rem[i] << 1) | carry;
                carry = next_carry;
            }
            if carry != 0 || cmp_be(&rem, m) != std::cmp::Ordering::Less {
                sub_be_in_place(&mut rem, m);
            }
        }
    }
    rem
}

fn modmul_be(a: &[u8], b: &[u8], m: &[u8]) -> Vec<u8> {
    let n = a.len();
    let mut prod = vec![0u8; n + b.len()];
    for i in (0..n).rev() {
        let mut carry: u16 = 0;
        for j in (0..b.len()).rev() {
            let idx = i + j + 1;
            let sum = prod[idx] as u16 + (a[i] as u16) * (b[j] as u16) + carry;
            prod[idx] = (sum & 0xff) as u8;
            carry = sum >> 8;
        }
        prod[i] = prod[i].wrapping_add(carry as u8);
    }
    mod_reduce_be(&prod, m)
}

static NONCE_REPLAY_STORE: OnceLock<Mutex<HashMap<String, Instant>>> = OnceLock::new();

async fn check_and_record_nonce(nonce: &str) -> bool {
    let store = NONCE_REPLAY_STORE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = store.lock().await;
    let now = Instant::now();
    guard.retain(|_, exp| *exp > now);
    if guard.contains_key(nonce) {
        return false;
    }
    if guard.len() >= 10_000
        && let Some(oldest) = guard.keys().next().cloned()
    {
        guard.remove(&oldest);
    }
    guard.insert(nonce.to_string(), now + Duration::from_secs(120));
    true
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

#[allow(clippy::too_many_arguments)]
pub async fn append_admin_audit_log(
    pool: &PgPool,
    actor_id: &str,
    action: &str,
    resource_type: &str,
    resource_id: Option<&str>,
    before_json: Option<Value>,
    after_json: Option<Value>,
    metadata: Option<Value>,
) -> Result<String, sqlx::Error> {
    let id = Uuid::new_v4().to_string();
    sqlx::query(
        r#"
        INSERT INTO audit_log (
            id, user_id, action, resource_type, resource_id, outcome,
            metadata, before_json, after_json, app_scope, created_at
        ) VALUES ($1, $2, $3, $4, $5, 'allowed', $6, $7, $8, 'admin', now())
        "#,
    )
    .bind(&id)
    .bind(actor_id)
    .bind(action)
    .bind(resource_type)
    .bind(resource_id)
    .bind(metadata)
    .bind(before_json)
    .bind(after_json)
    .execute(pool)
    .await?;
    Ok(id)
}

#[derive(Deserialize)]
pub struct HandoffBody {
    pub token: Option<String>,
}

/// `POST /api/auth/handoff`
pub async fn post_auth_handoff(headers: HeaderMap, Json(body): Json<HandoffBody>) -> Response {
    let state = get_state().await;
    if let Err(resp) = enforce_rate_limit(&state, "admin-handoff", &headers, 20, 60).await {
        return resp;
    }
    if let Err(resp) =
        verify_admin_csrf_origin(&headers, &Method::POST, &state.config.admin_app_url)
    {
        return resp;
    }

    let raw_token = body.token.unwrap_or_default().trim().to_string();
    if raw_token.is_empty() {
        return api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Thiếu mã chuyển tiếp quản trị.",
        );
    }

    let secret = std::env::var("AUTH_ENCRYPTION_KEY").unwrap_or_default();
    let secret = secret.trim();
    if secret.len() < MIN_ADMIN_SECRET_LEN {
        return api_error(
            StatusCode::FORBIDDEN,
            "HANDOFF_SECRET_MISSING",
            "Thiếu cấu hình AUTH_ENCRYPTION_KEY hợp lệ để xác minh mã chuyển tiếp.",
        );
    }

    let Some((payload_b64, sig_b64)) = raw_token.split_once('.') else {
        return api_error(
            StatusCode::FORBIDDEN,
            "INVALID_HANDOFF_TOKEN",
            "Mã chuyển tiếp quản trị không đúng định dạng.",
        );
    };

    let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(secret.as_bytes()) else {
        return api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL_ERROR",
            "Lỗi cấu hình HMAC.",
        );
    };
    mac.update(payload_b64.as_bytes());
    let expected_sig = URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes());
    if !constant_time_eq(expected_sig.as_bytes(), sig_b64.as_bytes()) {
        return api_error(
            StatusCode::FORBIDDEN,
            "INVALID_HANDOFF_SIGNATURE",
            "Chữ ký mã chuyển tiếp quản trị không hợp lệ.",
        );
    }

    let Ok(payload_bytes) = URL_SAFE_NO_PAD.decode(payload_b64) else {
        return api_error(
            StatusCode::FORBIDDEN,
            "INVALID_HANDOFF_TOKEN",
            "Không thể giải mã nội dung chuyển tiếp.",
        );
    };
    let Ok(payload) = serde_json::from_slice::<Value>(&payload_bytes) else {
        return api_error(
            StatusCode::FORBIDDEN,
            "INVALID_HANDOFF_TOKEN",
            "Nội dung chuyển tiếp không hợp lệ.",
        );
    };

    let sub = payload
        .get("sub")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let role = payload.get("role").and_then(Value::as_str).unwrap_or("");
    let nonce = payload
        .get("nonce")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let exp = payload.get("exp").and_then(Value::as_i64).unwrap_or(0);
    let now_sec = Utc::now().timestamp();

    if sub.is_empty() || role != "admin" || nonce.is_empty() {
        return api_error(
            StatusCode::FORBIDDEN,
            "INVALID_HANDOFF_CLAIMS",
            "Thông tin phân quyền trong mã chuyển tiếp không hợp lệ.",
        );
    }
    if exp < now_sec {
        return api_error(
            StatusCode::FORBIDDEN,
            "HANDOFF_EXPIRED",
            "Mã chuyển tiếp quản trị đã hết hạn. Vui lòng thử lại từ Trip-Tracker.",
        );
    }
    if !check_and_record_nonce(nonce).await {
        return api_error(
            StatusCode::FORBIDDEN,
            "HANDOFF_REPLAYED",
            "Mã chuyển tiếp quản trị đã được sử dụng.",
        );
    }

    let pool = state.pool();
    let user_row = match sqlx::query(
        r#"
        SELECT id, email::text AS email, role
        FROM users
        WHERE id = $1 AND deleted_at IS NULL
        LIMIT 1
        "#,
    )
    .bind(sub)
    .fetch_optional(pool)
    .await
    {
        Ok(Some(r)) => r,
        Ok(None) => {
            return api_error(
                StatusCode::FORBIDDEN,
                "FORBIDDEN",
                "Chỉ tài khoản Quản trị viên mới được phép mở phiên tại Cổng Quản trị.",
            );
        }
        Err(_) => {
            return api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL_ERROR",
                "Đã xảy ra lỗi hệ thống, vui lòng thử lại sau.",
            );
        }
    };

    let db_role: String = user_row.try_get("role").unwrap_or_default();
    if db_role != "admin" {
        return api_error(
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            "Chỉ tài khoản Quản trị viên mới được phép mở phiên tại Cổng Quản trị.",
        );
    }
    let user_id: String = user_row.try_get("id").unwrap_or_default();
    let user_email: String = user_row.try_get("email").unwrap_or_default();

    let mut raw_bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut raw_bytes);
    let session_raw_token = URL_SAFE_NO_PAD.encode(raw_bytes);
    let token_hash = match tt_auth::handoff::hash_admin_session_token(session_raw_token.clone()) {
        Ok(h) => h,
        Err(e) => return api_error(StatusCode::INTERNAL_SERVER_ERROR, "INTERNAL_ERROR", &e),
    };

    let now = Utc::now();
    let expires_at = now + chrono::Duration::seconds(ADMIN_SLIDING_TTL_SECS);
    let abs_expires_at = now + chrono::Duration::seconds(ADMIN_ABSOLUTE_TTL_SECS);
    let user_agent = headers
        .get("user-agent")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.chars().take(200).collect::<String>());

    let _ = sqlx::query(
        "DELETE FROM admin_sessions WHERE user_id = $1 AND (expires_at <= now() OR absolute_expires_at <= now())",
    )
    .bind(&user_id)
    .execute(pool)
    .await;

    if sqlx::query(
        r#"
        INSERT INTO admin_sessions (
            id, user_id, expires_at, absolute_expires_at, totp_verified, mfa_verified_at,
            user_agent, ip_prefix, last_used_at, created_at
        ) VALUES ($1, $2, $3, $4, false, NULL, $5, NULL, now(), now())
        "#,
    )
    .bind(&token_hash)
    .bind(&user_id)
    .bind(expires_at)
    .bind(abs_expires_at)
    .bind(user_agent)
    .execute(pool)
    .await
    .is_err()
    {
        return api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL_ERROR",
            "Không thể khởi tạo phiên quản trị.",
        );
    }

    if let Ok(rows) = sqlx::query(
        "SELECT id FROM admin_sessions WHERE user_id = $1 ORDER BY last_used_at DESC, created_at DESC",
    )
    .bind(&user_id)
    .fetch_all(pool)
    .await
    {
        let stale: Vec<String> = rows
            .into_iter()
            .skip(ADMIN_MAX_SESSIONS_PER_USER)
            .filter_map(|r| r.try_get::<String, _>("id").ok())
            .collect();
        if !stale.is_empty() {
            let _ = sqlx::query("DELETE FROM admin_sessions WHERE id = ANY($1::text[])")
                .bind(&stale)
                .execute(pool)
                .await;
        }
    }

    let prefix: String = token_hash.chars().take(12).collect();
    let _ = append_admin_audit_log(
        pool,
        &user_id,
        "admin.session.handoff_login",
        "admin_session",
        Some(&prefix),
        None,
        None,
        Some(json!({ "source": "web-handoff" })),
    )
    .await;

    let node_env = std::env::var("NODE_ENV")
        .unwrap_or_else(|_| "development".to_string())
        .trim()
        .to_ascii_lowercase();
    let secure =
        requires_strict_host_admin_cookie(&state.config.admin_app_url, &node_env, &headers);
    let cookie_name = if secure {
        ADMIN_PROD_SESSION_COOKIE_NAME
    } else {
        ADMIN_DEV_SESSION_COOKIE_NAME
    };
    let secure_attr = if secure { "; Secure" } else { "" };
    let cookie_val = format!(
        "{cookie_name}={session_raw_token}; Path=/; HttpOnly; SameSite=Strict; Max-Age={ADMIN_SLIDING_TTL_SECS}{secure_attr}"
    );

    let mut resp = api_json(
        StatusCode::OK,
        json!({
            "ok": true,
            "actor": {
                "id": user_id,
                "email": user_email,
                "role": "admin"
            }
        }),
    );
    if let Ok(hv) = axum::http::HeaderValue::from_str(&cookie_val) {
        resp.headers_mut().append("set-cookie", hv);
    }
    resp
}

/// `POST /api/auth/logout`
pub async fn post_auth_logout(headers: HeaderMap) -> Response {
    let state = get_state().await;
    if let Err(resp) =
        verify_admin_csrf_origin(&headers, &Method::POST, &state.config.admin_app_url)
    {
        return resp;
    }

    if let Some(raw_cookie) = extract_strict_admin_session_cookie(&headers, false)
        && let Ok(hash) = tt_auth::handoff::hash_admin_session_token(raw_cookie)
    {
        let _ = sqlx::query("DELETE FROM admin_sessions WHERE id = $1")
            .bind(&hash)
            .execute(state.pool())
            .await;
    }

    let mut resp = (StatusCode::OK, Json(json!({ "ok": true }))).into_response();
    apply_security_headers(resp.headers_mut(), true);
    for name in [
        ADMIN_PROD_SESSION_COOKIE_NAME,
        ADMIN_DEV_SESSION_COOKIE_NAME,
    ] {
        let clear = format!("{name}=; Path=/; HttpOnly; SameSite=Strict; Max-Age=0");
        if let Ok(hv) = axum::http::HeaderValue::from_str(&clear) {
            resp.headers_mut().append("set-cookie", hv);
        }
    }
    resp
}
