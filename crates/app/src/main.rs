mod admin;
mod api;
mod http;
mod mail;
mod services;
pub mod shared;
mod state;
mod ui;
mod worker;

use std::net::SocketAddr;

use axum::serve::ListenerExt;
use clap::{Parser, Subcommand};
use tracing_subscriber::EnvFilter;

#[derive(Debug, Parser)]
#[command(name = "trip-tracker", about = "Trip-Tracker unified pure Rust server")]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Run the main Web & API server (default, port from PORT or 3000)
    ServeWeb,
    /// Run the Admin Portal server (port from ADMIN_PORT/PORT or 3100)
    ServeAdmin,
    /// Run the background cron worker
    Worker {
        /// Run a single job once and exit (reminders.scan | analytics.rollup | cleanup.hourly)
        #[arg(long)]
        once: Option<String>,
    },
    /// Run database migrations and optional system seed
    Migrate {
        /// Also upsert system regions, places, and tags from embedded seed
        #[arg(long)]
        seed: bool,
    },
}

#[tokio::main]
async fn main() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .try_init();

    let cli = Cli::parse();
    match cli.command.unwrap_or(Command::ServeWeb) {
        Command::ServeWeb => run_serve_web().await,
        Command::ServeAdmin => run_serve_admin().await,
        Command::Worker { once } => worker::run(once).await,
        Command::Migrate { seed } => {
            let db = tt_db::DbHandle::init_from_env()
                .await
                .expect("failed to initialize database");
            let count = db.run_migrations().await.expect("failed to run migrations");
            tracing::info!(migrations = count, "migrations complete");
            if seed {
                let summary = tt_db::seed::seed_system_data(&db.pool)
                    .await
                    .expect("failed to seed system data");
                tracing::info!(?summary, "seed complete");
            }
            db.shutdown().await.expect("failed to shutdown database");
        }
    }
}

async fn run_serve_web() {
    if let Some(p) = std::env::var_os("RUST_ANYTHING_FALLBACK_LOG") {
        let _ = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(p);
    }

    let port = std::env::var("PORT")
        .ok()
        .and_then(|p| p.parse().ok())
        .unwrap_or(8080);

    let app_state = state::get_state().await;
    services::realtime::spawn_pg_listener(app_state);
    let app = api::router().merge(ui::web::ssr_router());
    let listener = tokio::net::TcpListener::bind(SocketAddr::from(([0, 0, 0, 0], port)))
        .await
        .expect("binding the port");
    let listener = listener.tap_io(|tcp| {
        let _ = tcp.set_nodelay(true);
    });
    tracing::info!(port, "serve-web (pure rust) listening");
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await
        .expect("serving");
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("a SIGTERM handler");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = term.recv() => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

async fn run_serve_admin() {
    let _ = state::get_state().await;
    let app = admin::router();
    let port = std::env::var("ADMIN_PORT")
        .or_else(|_| std::env::var("PORT"))
        .ok()
        .and_then(|p| p.parse().ok())
        .unwrap_or(3100);
    let listener = tokio::net::TcpListener::bind(SocketAddr::from(([0, 0, 0, 0], port)))
        .await
        .expect("binding admin port");
    let listener = listener.tap_io(|tcp| {
        let _ = tcp.set_nodelay(true);
    });
    tracing::info!(port, "serve-admin listening");
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await
        .expect("serving admin");
}
