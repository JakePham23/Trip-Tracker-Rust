//! Database connection pool (`sqlx` Postgres + local Postgres / `postgresql_embedded` zero-cost mode),
//! Drizzle-compatible migration runner (28 SQL files `0000`..`0028`, skipping `0017`),
//! and embedded canonical seed loader (`rust/assets/seed-data.json`).

#![forbid(unsafe_code)]

pub mod migrations;
pub mod seed;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use postgresql_embedded::{PostgreSQL, Settings, VersionReq};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum DbError {
    #[error("SQLx error: {0}")]
    Sqlx(#[from] sqlx::Error),
    #[error("Embedded PostgreSQL error: {0}")]
    Embedded(String),
    #[error("Migration error in {file}: {message}")]
    Migration { file: &'static str, message: String },
    #[error("Seed JSON error: {0}")]
    Seed(#[from] serde_json::Error),
    #[error("Configuration error: {0}")]
    Config(String),
}

#[derive(Debug, Clone)]
pub enum DbDriverConfig {
    Postgres {
        database_url: String,
        max_connections: u32,
    },
    Embedded {
        data_dir: PathBuf,
        max_connections: u32,
    },
}

impl DbDriverConfig {
    pub fn from_env() -> Result<Self, DbError> {
        let driver = std::env::var("DATABASE_DRIVER").unwrap_or_else(|_| "pglite".to_string());
        let max_connections = std::env::var("DB_POOL_MAX")
            .ok()
            .and_then(|v| v.parse::<u32>().ok())
            .filter(|v| *v > 0)
            .unwrap_or(10);

        if driver.eq_ignore_ascii_case("postgres") {
            let database_url = std::env::var("DATABASE_URL")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    DbError::Config(
                        "DATABASE_URL is required when DATABASE_DRIVER=postgres".to_string(),
                    )
                })?;
            Ok(Self::Postgres {
                database_url,
                max_connections,
            })
        } else {
            let data_dir = std::env::var("PGLITE_DATA_DIR")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("./data/pglite-pg"));
            Ok(Self::Embedded {
                data_dir,
                max_connections,
            })
        }
    }
}

fn pg_env_path(bin: &std::path::Path) -> String {
    let cur = std::env::var("PATH").unwrap_or_default();
    if let Some(parent) = bin.parent().and_then(|p| p.to_str()) {
        format!("{parent}:/opt/homebrew/bin:/usr/local/bin:/usr/bin:{cur}")
    } else {
        format!("/opt/homebrew/bin:/usr/local/bin:/usr/bin:{cur}")
    }
}

struct LocalPgGuard {
    pg_ctl: PathBuf,
    data_dir: PathBuf,
    stopped: bool,
}

impl LocalPgGuard {
    fn stop_now(&mut self) {
        if self.stopped {
            return;
        }
        self.stopped = true;
        let _ = Command::new("pg_ctl")
            .env("PATH", pg_env_path(&self.pg_ctl))
            .arg("-D")
            .arg(&self.data_dir)
            .arg("stop")
            .arg("-m")
            .arg("fast")
            .output();
    }
}

impl Drop for LocalPgGuard {
    fn drop(&mut self) {
        self.stop_now();
    }
}

fn find_pg_bin(name: &str) -> Option<PathBuf> {
    let candidates = [
        PathBuf::from(format!("/opt/homebrew/bin/{name}")),
        PathBuf::from(format!("/usr/local/bin/{name}")),
        PathBuf::from(format!("/usr/bin/{name}")),
    ];
    for c in candidates {
        if c.is_file() {
            return Some(c);
        }
    }
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn is_pid_alive(pid: u32) -> bool {
    Command::new("kill")
        .arg("-0")
        .arg(pid.to_string())
        .status()
        .is_ok_and(|s| s.success())
}

fn resolve_writable_data_dir(requested: &Path) -> PathBuf {
    let pid_file = requested.join("postmaster.pid");
    if pid_file.exists() {
        if let Ok(contents) = std::fs::read_to_string(&pid_file)
            && let Some(first_line) = contents.lines().next()
            && let Ok(pid) = first_line.trim().parse::<u32>()
            && is_pid_alive(pid)
        {
            let ts = chrono::Utc::now().timestamp_millis();
            return PathBuf::from(format!("/tmp/tt-pg-run-{}-{ts}", std::process::id()));
        }
        let _ = std::fs::remove_file(&pid_file);
    }
    requested.to_path_buf()
}

pub struct DbHandle {
    pub pool: PgPool,
    local_guard: Option<LocalPgGuard>,
    embedded_shutdown: Option<(
        tokio::sync::oneshot::Sender<()>,
        std::thread::JoinHandle<()>,
    )>,
}

impl DbHandle {
    pub async fn init_from_env() -> Result<Self, DbError> {
        let cfg = DbDriverConfig::from_env()?;
        Self::connect(cfg).await
    }

    pub async fn connect(cfg: DbDriverConfig) -> Result<Self, DbError> {
        match cfg {
            DbDriverConfig::Postgres {
                database_url,
                max_connections,
            } => {
                let pool = PgPoolOptions::new()
                    .max_connections(max_connections.max(1))
                    .acquire_timeout(Duration::from_secs(10))
                    .connect(&database_url)
                    .await?;
                Ok(Self {
                    pool,
                    local_guard: None,
                    embedded_shutdown: None,
                })
            }
            DbDriverConfig::Embedded {
                data_dir,
                max_connections,
            } => {
                if let (Some(initdb), Some(pg_ctl)) = (find_pg_bin("initdb"), find_pg_bin("pg_ctl"))
                {
                    let actual_dir = resolve_writable_data_dir(&data_dir);
                    std::fs::create_dir_all(&actual_dir)
                        .map_err(|e| DbError::Embedded(format!("create data_dir: {e}")))?;

                    if !actual_dir.join("PG_VERSION").exists() {
                        let out = Command::new("initdb")
                            .env("PATH", pg_env_path(&initdb))
                            .arg("-D")
                            .arg(&actual_dir)
                            .arg("-U")
                            .arg("postgres")
                            .arg("--auth=trust")
                            .arg("--encoding=UTF8")
                            .arg("--no-locale")
                            .output()
                            .map_err(|e| DbError::Embedded(format!("initdb spawn: {e}")))?;
                        if !out.status.success() {
                            return Err(DbError::Embedded(format!(
                                "initdb failed: {}",
                                String::from_utf8_lossy(&out.stderr)
                            )));
                        }
                    }

                    let listener = std::net::TcpListener::bind("127.0.0.1:0")
                        .map_err(|e| DbError::Embedded(format!("bind port: {e}")))?;
                    let port = listener
                        .local_addr()
                        .map_err(|e| DbError::Embedded(format!("local_addr: {e}")))?
                        .port();
                    drop(listener);

                    let log_file = actual_dir.join("pg.log");
                    let opts = format!("-p {port} -k /tmp -c listen_addresses=127.0.0.1");
                    let start_out = Command::new("pg_ctl")
                        .env("PATH", pg_env_path(&pg_ctl))
                        .arg("-D")
                        .arg(&actual_dir)
                        .arg("-l")
                        .arg(&log_file)
                        .arg("-o")
                        .arg(&opts)
                        .arg("-w")
                        .arg("start")
                        .output()
                        .map_err(|e| DbError::Embedded(format!("pg_ctl start spawn: {e}")))?;
                    if !start_out.status.success() {
                        return Err(DbError::Embedded(format!(
                            "pg_ctl start failed: {} {}",
                            String::from_utf8_lossy(&start_out.stdout),
                            String::from_utf8_lossy(&start_out.stderr)
                        )));
                    }

                    let guard = LocalPgGuard {
                        pg_ctl,
                        data_dir: actual_dir,
                        stopped: false,
                    };

                    let admin_url = format!("postgres://postgres@127.0.0.1:{port}/postgres");
                    let admin_pool = PgPoolOptions::new()
                        .max_connections(2)
                        .acquire_timeout(Duration::from_secs(10))
                        .connect(&admin_url)
                        .await?;

                    let db_exists: Option<i32> = sqlx::query_scalar(
                        "SELECT 1 FROM pg_database WHERE datname = 'triptracker'",
                    )
                    .fetch_optional(&admin_pool)
                    .await?;
                    if db_exists.is_none() {
                        sqlx::raw_sql("CREATE DATABASE triptracker")
                            .execute(&admin_pool)
                            .await?;
                    }
                    admin_pool.close().await;

                    let app_url = format!("postgres://postgres@127.0.0.1:{port}/triptracker");
                    let pool = PgPoolOptions::new()
                        .max_connections(max_connections.max(1))
                        .acquire_timeout(Duration::from_secs(10))
                        .connect(&app_url)
                        .await?;

                    return Ok(Self {
                        pool,
                        local_guard: Some(guard),
                        embedded_shutdown: None,
                    });
                }

                // Fallback to postgresql_embedded pinned to stable 16.8.0
                let (ready_tx, ready_rx) =
                    tokio::sync::oneshot::channel::<Result<String, String>>();
                let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();

                let handle = std::thread::spawn(move || {
                    let rt = match tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                    {
                        Ok(rt) => rt,
                        Err(e) => {
                            let _ = ready_tx.send(Err(e.to_string()));
                            return;
                        }
                    };
                    rt.block_on(async move {
                        let settings = Settings {
                            version: VersionReq::parse("=16.8.0").expect("valid version req"),
                            installation_dir: PathBuf::from("./data/pg-bin"),
                            data_dir,
                            temporary: false,
                            timeout: Some(Duration::from_secs(30)),
                            ..Default::default()
                        };

                        let mut pg = PostgreSQL::new(settings);
                        if let Err(e) = pg.setup().await {
                            let _ = ready_tx.send(Err(e.to_string()));
                            return;
                        }
                        if let Err(e) = pg.start().await {
                            let _ = ready_tx.send(Err(e.to_string()));
                            return;
                        }

                        let db_name = "triptracker";
                        match pg.database_exists(db_name).await {
                            Ok(true) => {}
                            Ok(false) => {
                                if let Err(e) = pg.create_database(db_name).await {
                                    let _ = ready_tx.send(Err(e.to_string()));
                                    return;
                                }
                            }
                            Err(e) => {
                                let _ = ready_tx.send(Err(e.to_string()));
                                return;
                            }
                        }

                        let url = pg.settings().url(db_name);
                        let _ = ready_tx.send(Ok(url));
                        let _ = stop_rx.await;
                        let _ = pg.stop().await;
                    });
                });

                let url = ready_rx
                    .await
                    .map_err(|e| DbError::Embedded(e.to_string()))?
                    .map_err(DbError::Embedded)?;

                let pool = PgPoolOptions::new()
                    .max_connections(max_connections.max(1))
                    .acquire_timeout(Duration::from_secs(10))
                    .connect(&url)
                    .await?;

                Ok(Self {
                    pool,
                    local_guard: None,
                    embedded_shutdown: Some((stop_tx, handle)),
                })
            }
        }
    }

    pub async fn run_migrations(&self) -> Result<usize, DbError> {
        migrations::run_all(&self.pool).await
    }

    pub async fn shutdown(mut self) -> Result<(), DbError> {
        self.pool.close().await;
        if let Some(mut guard) = self.local_guard.take() {
            guard.stop_now();
        }
        if let Some((stop_tx, handle)) = self.embedded_shutdown.take() {
            let _ = stop_tx.send(());
            let _ = handle.join();
        }
        Ok(())
    }
}
