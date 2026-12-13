#![allow(dead_code)]

use std::future::Future;
use std::panic::AssertUnwindSafe;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use futures_util::FutureExt;
use serde_json::Value;
use tower::ServiceExt;
use tt_db::{DbDriverConfig, DbHandle};
use uuid::Uuid;

use run_original_web::state::{AppConfig, AppState};
use run_original_web::{admin_router_with_state, web_router_with_state};

pub struct TestHarness {
    pub state: Arc<AppState>,
    pub web_app: Router,
    pub admin_app: Router,
    pub temp_dir: PathBuf,
    ip_seq: AtomicU32,
}

impl TestHarness {
    pub async fn new() -> Self {
        let pid = std::process::id();
        let id = Uuid::new_v4().simple().to_string();
        let temp_dir = std::env::temp_dir().join(format!("tt-int-{pid}-{}", &id[..8]));
        let data_dir = temp_dir.join("pgdata");
        let storage_dir = temp_dir.join("uploads");
        let outbox_dir = temp_dir.join("outbox");
        std::fs::create_dir_all(&storage_dir).expect("create storage_dir");
        std::fs::create_dir_all(&outbox_dir).expect("create outbox_dir");

        let db = if let Ok(url) = std::env::var("TEST_DATABASE_URL")
            && !url.trim().is_empty()
        {
            DbHandle::connect(DbDriverConfig::Postgres {
                database_url: url,
                max_connections: 5,
            })
            .await
            .expect("connect TEST_DATABASE_URL")
        } else {
            DbHandle::connect(DbDriverConfig::Embedded {
                data_dir,
                max_connections: 5,
            })
            .await
            .expect("connect embedded postgres")
        };

        db.run_migrations().await.expect("run migrations");
        tt_db::seed::seed_system_data(&db.pool)
            .await
            .expect("seed system data");

        let public_dir = resolve_workspace_public_dir();
        let config = AppConfig {
            web_app_url: "http://localhost:3000".to_string(),
            admin_app_url: "http://localhost:3100".to_string(),
            admin_public_url: "http://localhost:3100".to_string(),
            admin_deployment_mode: "loopback".to_string(),
            admin_internal_secret: "test-admin-internal-secret-32-chars!!".to_string(),
            worker_shared_secret: "test-worker-shared-secret-32-chars!!".to_string(),
            session_secret: "test-session-secret-change-me-32-chars!!".to_string(),
            media_signing_secret: "test-media-signing-secret-32-chars!!".to_string(),
            storage_dir,
            outbox_dir,
            public_dir,
        };

        let state = AppState::for_test(db, config);
        let web_app = web_router_with_state(state.clone());
        let admin_app = admin_router_with_state(state.clone());

        Self {
            state,
            web_app,
            admin_app,
            temp_dir,
            ip_seq: AtomicU32::new(10),
        }
    }

    pub fn pool(&self) -> &sqlx::PgPool {
        self.state.pool()
    }

    pub fn state(&self) -> &Arc<AppState> {
        &self.state
    }

    pub fn next_ip(&self) -> String {
        let n = self.ip_seq.fetch_add(1, Ordering::Relaxed);
        let hi = (n / 250) % 250 + 1;
        let lo = (n % 250) + 1;
        format!("10.42.{hi}.{lo}")
    }

    pub async fn request_web(
        &self,
        method: Method,
        path: &str,
        ip: &str,
        cookie: Option<&str>,
        origin: Option<&str>,
        body: Option<Value>,
    ) -> (StatusCode, HeaderMap, Vec<u8>) {
        let mut builder = Request::builder()
            .method(method)
            .uri(path);
        if !ip.is_empty() {
            builder = builder.header("x-forwarded-for", ip);
        }
        if let Some(c) = cookie {
            builder = builder.header(header::COOKIE, c);
        }
        if let Some(o) = origin {
            builder = builder.header(header::ORIGIN, o);
        }
        let req_body = if let Some(json_val) = body {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
            Body::from(serde_json::to_vec(&json_val).expect("serialize json"))
        } else {
            Body::empty()
        };
        let req = builder.body(req_body).expect("build request");
        let res = self
            .web_app
            .clone()
            .oneshot(req)
            .await
            .expect("oneshot web");
        let status = res.status();
        let headers = res.headers().clone();
        let bytes = to_bytes(res.into_body(), 10 * 1024 * 1024)
            .await
            .expect("read body");
        (status, headers, bytes.to_vec())
    }

    pub async fn json_as_ip(
        &self,
        method: Method,
        path: &str,
        ip: &str,
        cookie: Option<&str>,
        body: Option<Value>,
    ) -> (StatusCode, HeaderMap, Value) {
        let origin = if matches!(method, Method::POST | Method::PUT | Method::PATCH | Method::DELETE) {
            Some("http://localhost:3000")
        } else {
            None
        };
        let (status, headers, bytes) = self
            .request_web(method, path, ip, cookie, origin, body)
            .await;
        let json = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap_or_else(|_| {
                Value::String(String::from_utf8_lossy(&bytes).into_owned())
            })
        };
        (status, headers, json)
    }

    pub async fn request_raw(
        &self,
        is_admin: bool,
        method: Method,
        path: &str,
        ip: &str,
        cookie: Option<&str>,
        extra_headers: &[(&str, &str)],
        body: Option<Vec<u8>>,
    ) -> (StatusCode, HeaderMap, Vec<u8>) {
        let mut builder = Request::builder()
            .method(method)
            .uri(path);
        if !ip.is_empty() {
            builder = builder.header("x-forwarded-for", ip);
        }
        if let Some(c) = cookie {
            builder = builder.header(header::COOKIE, c);
        }
        for &(k, v) in extra_headers {
            builder = builder.header(k, v);
        }
        let req = builder
            .body(body.map(Body::from).unwrap_or_else(Body::empty))
            .expect("build raw req");
        let app = if is_admin {
            self.admin_app.clone()
        } else {
            self.web_app.clone()
        };
        let res = app.oneshot(req).await.expect("oneshot raw");
        let status = res.status();
        let headers = res.headers().clone();
        let bytes = to_bytes(res.into_body(), 10 * 1024 * 1024)
            .await
            .expect("read raw body");
        (status, headers, bytes.to_vec())
    }

    pub async fn request_web_raw(
        &self,
        method: Method,
        path: &str,
        ip: &str,
        cookie: Option<&str>,
        origin: Option<&str>,
        content_type: &str,
        raw_body: Vec<u8>,
    ) -> (StatusCode, HeaderMap, Vec<u8>) {
        let mut builder = Request::builder()
            .method(method)
            .uri(path)
            .header("x-forwarded-for", ip)
            .header(header::CONTENT_TYPE, content_type);
        if let Some(c) = cookie {
            builder = builder.header(header::COOKIE, c);
        }
        if let Some(o) = origin {
            builder = builder.header(header::ORIGIN, o);
        }
        let req = builder.body(Body::from(raw_body)).expect("build raw req");
        let res = self
            .web_app
            .clone()
            .oneshot(req)
            .await
            .expect("oneshot web raw");
        let status = res.status();
        let headers = res.headers().clone();
        let bytes = to_bytes(res.into_body(), 10 * 1024 * 1024)
            .await
            .expect("read raw body");
        (status, headers, bytes.to_vec())
    }

    pub async fn request_admin(
        &self,
        method: Method,
        path: &str,
        ip: &str,
        extra_headers: &[(&str, &str)],
        body: Option<Value>,
    ) -> (StatusCode, HeaderMap, Vec<u8>) {
        let mut builder = Request::builder()
            .method(method)
            .uri(path);
        if !ip.is_empty() {
            builder = builder.header("x-forwarded-for", ip);
        }
        for &(k, v) in extra_headers {
            builder = builder.header(k, v);
        }
        let req_body = if let Some(json_val) = body {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
            Body::from(serde_json::to_vec(&json_val).expect("serialize admin json"))
        } else {
            Body::empty()
        };
        let req = builder.body(req_body).expect("build admin req");
        let res = self
            .admin_app
            .clone()
            .oneshot(req)
            .await
            .expect("oneshot admin");
        let status = res.status();
        let headers = res.headers().clone();
        let bytes = to_bytes(res.into_body(), 10 * 1024 * 1024)
            .await
            .expect("read admin body");
        (status, headers, bytes.to_vec())
    }

    pub async fn register_and_login(
        &self,
        email: &str,
        username: &str,
        password: &str,
        display_name: &str,
    ) -> (String, String, String) {
        let ip = self.next_ip();
        let (status, headers, bytes) = self
            .request_web(
                Method::POST,
                "/api/auth/register",
                &ip,
                None,
                Some("http://localhost:3000"),
                Some(serde_json::json!({
                    "email": email,
                    "username": username,
                    "password": password,
                    "displayName": display_name,
                    "acceptedTerms": true,
                })),
            )
            .await;
        assert_eq!(
            status,
            StatusCode::CREATED,
            "register failed: {}",
            String::from_utf8_lossy(&bytes)
        );
        let body = parse_json(&bytes);
        if let Some(cookie) = extract_session_cookie(&headers) {
            let user_id = if let Some(id) = body["user"]["id"].as_str() {
                id.to_string()
            } else {
                sqlx::query_scalar::<_, String>("SELECT id FROM users WHERE email = $1")
                    .bind(email)
                    .fetch_one(self.pool())
                    .await
                    .expect("fetch user id after register")
            };
            return (user_id, ip, cookie);
        }
        let (l_status, l_headers, l_bytes) = self
            .request_web(
                Method::POST,
                "/api/auth/login",
                &ip,
                None,
                Some("http://localhost:3000"),
                Some(serde_json::json!({
                    "email": email,
                    "password": password,
                })),
            )
            .await;
        assert_eq!(
            l_status,
            StatusCode::OK,
            "login failed: {}",
            String::from_utf8_lossy(&l_bytes)
        );
        let l_body = parse_json(&l_bytes);
        let user_id = l_body["user"]["id"]
            .as_str()
            .or_else(|| body["user"]["id"].as_str())
            .expect("user.id in login")
            .to_string();
        let cookie = extract_session_cookie(&l_headers).expect("session cookie on login");
        (user_id, ip, cookie)
    }

    pub async fn shutdown(self) {
        drop(self.web_app);
        drop(self.admin_app);
        AppState::shutdown_for_test(self.state).await;
        let _ = std::fs::remove_dir_all(&self.temp_dir);
    }
}

pub async fn run_suite<F, Fut>(f: F)
where
    F: FnOnce(TestHarness) -> Fut,
    Fut: Future<Output = ()>,
{
    let harness = TestHarness::new().await;
    let state = harness.state.clone();
    let temp_dir = harness.temp_dir.clone();
    let result = AssertUnwindSafe(f(harness)).catch_unwind().await;
    AppState::shutdown_for_test(state).await;
    let _ = std::fs::remove_dir_all(&temp_dir);
    if let Err(payload) = result {
        std::panic::resume_unwind(payload);
    }
}

pub async fn fetch_seeded_place_id(pool: &sqlx::PgPool) -> String {
    sqlx::query_scalar::<_, String>(
        "SELECT id::text FROM places WHERE is_active = true ORDER BY id ASC LIMIT 1",
    )
    .fetch_one(pool)
    .await
    .expect("seeded place id")
}

pub fn parse_json(bytes: &[u8]) -> Value {
    serde_json::from_slice(bytes).unwrap_or_else(|e| {
        panic!(
            "invalid json ({e}): {}",
            String::from_utf8_lossy(bytes)
        )
    })
}

pub fn extract_session_cookie(headers: &HeaderMap) -> Option<String> {
    for val in headers.get_all(header::SET_COOKIE) {
        let Ok(s) = val.to_str() else {
            continue;
        };
        let kv = s.split(';').next().unwrap_or("").trim();
        if kv.starts_with("trip_session=") || kv.starts_with("__Host-trip_session=") {
            return Some(kv.to_string());
        }
    }
    None
}

pub fn generate_totp_code(secret_base32: &str) -> String {
    let key = decode_base32(secret_base32);
    let now_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("system clock")
        .as_secs();
    let step = now_secs / 30;
    let msg = step.to_be_bytes();
    let hmac_key = ring::hmac::Key::new(ring::hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, &key);
    let tag = ring::hmac::sign(&hmac_key, &msg);
    let hash = tag.as_ref();
    let offset = (hash[19] & 0x0f) as usize;
    let bin = ((hash[offset] as u32 & 0x7f) << 24)
        | ((hash[offset + 1] as u32) << 16)
        | ((hash[offset + 2] as u32) << 8)
        | (hash[offset + 3] as u32);
    format!("{:06}", bin % 1_000_000)
}

fn decode_base32(input: &str) -> Vec<u8> {
    let mut out = Vec::new();
    let mut buffer: u32 = 0;
    let mut bits_left: u8 = 0;
    for ch in input.chars() {
        if ch == '=' || ch.is_whitespace() {
            continue;
        }
        let val = match ch.to_ascii_uppercase() {
            'A'..='Z' => (ch.to_ascii_uppercase() as u8 - b'A') as u32,
            '2'..='7' => (ch as u8 - b'2' + 26) as u32,
            _ => continue,
        };
        buffer = (buffer << 5) | val;
        bits_left += 5;
        if bits_left >= 8 {
            bits_left -= 8;
            out.push(((buffer >> bits_left) & 0xff) as u8);
        }
    }
    out
}

fn resolve_workspace_public_dir() -> PathBuf {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    for candidate in [
        manifest.join("../../public"),
        manifest.join("public"),
        PathBuf::from("public"),
    ] {
        if candidate.exists() {
            return candidate;
        }
    }
    manifest.join("../../public")
}
