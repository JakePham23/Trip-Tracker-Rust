use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::{Mutex, OnceCell, broadcast};
use tt_db::DbHandle;

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct AppConfig {
    pub web_app_url: String,
    pub admin_app_url: String,
    pub admin_public_url: String,
    pub admin_deployment_mode: String,
    pub admin_internal_secret: String,
    pub worker_shared_secret: String,
    pub session_secret: String,
    pub media_signing_secret: String,
    pub storage_dir: PathBuf,
    pub outbox_dir: PathBuf,
    pub public_dir: PathBuf,
}

impl AppConfig {
    pub fn from_env() -> Self {
        let web_app_url = std::env::var("WEB_APP_URL")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "http://localhost:3000".to_string());
        let admin_app_url = std::env::var("ADMIN_APP_URL")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "http://localhost:3100".to_string());
        let admin_public_url = std::env::var("ADMIN_PUBLIC_URL")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| admin_app_url.clone());
        let admin_deployment_mode = std::env::var("ADMIN_DEPLOYMENT_MODE")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "loopback".to_string());
        let admin_internal_secret = std::env::var("ADMIN_INTERNAL_SECRET")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "dev-admin-internal-secret-change-me".to_string());
        let worker_shared_secret = std::env::var("WORKER_SHARED_SECRET")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "dev-worker-secret-change-me".to_string());
        let session_secret = std::env::var("SESSION_SECRET")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "dev-session-secret-change-me-32-chars!!".to_string());
        let media_signing_secret = std::env::var("MEDIA_SIGNING_SECRET")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| session_secret.clone());
        let storage_dir = std::env::var("STORAGE_DIR")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("./data/uploads"));
        let outbox_dir = std::env::var("OUTBOX_DIR")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("./data/mail-outbox"));
        let public_dir = std::env::var("PUBLIC_DIR")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                ["public", "../../public", "apps/web/public"]
                    .into_iter()
                    .map(PathBuf::from)
                    .find(|p| p.exists())
                    .unwrap_or_else(|| PathBuf::from("public"))
            });

        Self {
            web_app_url,
            admin_app_url,
            admin_public_url,
            admin_deployment_mode,
            admin_internal_secret,
            worker_shared_secret,
            session_secret,
            media_signing_secret,
            storage_dir,
            outbox_dir,
            public_dir,
        }
    }
}

pub struct AppState {
    pub db: Mutex<Option<DbHandle>>,
    pub pool: sqlx::PgPool,
    pub config: AppConfig,
    pub rate_limits: Mutex<HashMap<String, (u32, Instant)>>,
    pub realtime_tx: broadcast::Sender<String>,
    pub start_time: Instant,
}

impl AppState {
    pub fn pool(&self) -> &sqlx::PgPool {
        &self.pool
    }

    pub fn for_test(db: DbHandle, config: AppConfig) -> Arc<Self> {
        let pool = db.pool.clone();
        let (realtime_tx, _) = broadcast::channel(256);
        Arc::new(Self {
            db: Mutex::new(Some(db)),
            pool,
            config,
            rate_limits: Mutex::new(HashMap::new()),
            realtime_tx,
            start_time: Instant::now(),
        })
    }

    pub async fn shutdown_for_test(state: Arc<Self>) {
        let maybe_db = state.db.lock().await.take();
        if let Some(db) = maybe_db {
            let _ = db.shutdown().await;
        } else {
            state.pool.close().await;
        }
    }

    pub async fn check_rate_limit(
        &self,
        key: &str,
        max: u32,
        window: Duration,
    ) -> (bool, u32, u64) {
        let now = Instant::now();
        let mut map = self.rate_limits.lock().await;
        let entry = map.entry(key.to_string()).or_insert((0, now + window));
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
}

static GLOBAL_STATE: OnceCell<Arc<AppState>> = OnceCell::const_new();

tokio::task_local! {
    static TASK_STATE: Arc<AppState>;
}

pub async fn scope_state<F>(state: Arc<AppState>, fut: F) -> F::Output
where
    F: std::future::Future,
{
    TASK_STATE.scope(state, fut).await
}

async fn init_app_state() -> Arc<AppState> {
    let db = DbHandle::init_from_env()
        .await
        .expect("failed to initialize database handle");
    let auto_migrate = std::env::var("DB_AUTO_MIGRATE_ON_BOOT")
        .map(|v| v != "false" && v != "0")
        .unwrap_or(true);
    if auto_migrate {
        db.run_migrations()
            .await
            .expect("failed to run database migrations");
        tt_db::seed::seed_system_data(&db.pool)
            .await
            .expect("failed to seed system data");
    }
    let pool = db.pool.clone();
    let (realtime_tx, _) = broadcast::channel(256);
    Arc::new(AppState {
        db: Mutex::new(Some(db)),
        pool,
        config: AppConfig::from_env(),
        rate_limits: Mutex::new(HashMap::new()),
        realtime_tx,
        start_time: Instant::now(),
    })
}

pub async fn get_state() -> Arc<AppState> {
    if let Ok(s) = TASK_STATE.try_with(|s| s.clone()) {
        return s;
    }
    if let Some(s) = GLOBAL_STATE.get() {
        return s.clone();
    }
    GLOBAL_STATE
        .get_or_init(|| async {
            tokio::spawn(init_app_state())
                .await
                .expect("failed to initialize app state")
        })
        .await
        .clone()
}
