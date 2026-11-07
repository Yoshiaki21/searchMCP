use std::sync::Arc;

use anyhow::{Context, Result};
use clap::Parser;
use tracing_subscriber::EnvFilter;

use searchmcp::app::{self, AppState};
use searchmcp::clock::SystemClock;
use searchmcp::config::{Cli, Config};
use searchmcp::db::Db;

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let config = Config::from_cli(Cli::parse());
    tracing::info!(?config, "starting searchmcp {}", env!("CARGO_PKG_VERSION"));

    let db = Db::open(&config.db_path())?;
    let cleared = db.clear_stale_reservations().await?;
    if cleared > 0 {
        tracing::warn!(cleared, "removed stale reservations left by a previous run");
    }

    let state = AppState {
        config: Arc::new(config.clone()),
        db,
        clock: Arc::new(SystemClock),
    };

    let listener = tokio::net::TcpListener::bind(config.bind)
        .await
        .with_context(|| format!("binding {}", config.bind))?;
    tracing::info!("listening on http://{}", listener.local_addr()?);

    axum::serve(listener, app::router(state))
        .with_graceful_shutdown(shutdown_signal())
        .await?;
    tracing::info!("shut down");
    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let term = async {
        if let Ok(mut s) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            s.recv().await;
        }
    };
    #[cfg(not(unix))]
    let term = std::future::pending::<()>();
    tokio::select! {
        _ = ctrl_c => {},
        _ = term => {},
    }
}
