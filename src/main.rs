use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use clap::Parser;
use tokio_util::sync::CancellationToken;
use tracing_subscriber::EnvFilter;

use searchmcp::app::{self, AppState};
use searchmcp::clock::SystemClock;
use searchmcp::config::{Cli, Command, Config, non_empty_env};
use searchmcp::db::Db;
use searchmcp::{cli, providers};

#[tokio::main]
async fn main() -> Result<()> {
    // ログは stderr に出す（CLI サブコマンドの出力＝トークンなどと混ざらないように）
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let args = Cli::parse();
    let config = Config::from_cli(&args);
    let db = Db::open(&config.db_path())?;

    match args.command {
        Some(Command::Client(cmd)) => cli::run_client_command(&db, cmd).await,
        Some(Command::Serve) | None => serve(config, db).await,
    }
}

async fn serve(config: Config, db: Db) -> Result<()> {
    tracing::info!(?config, "starting searchmcp {}", env!("CARGO_PKG_VERSION"));

    let cleared = db.clear_stale_reservations().await?;
    if cleared > 0 {
        tracing::warn!(cleared, "removed stale reservations left by a previous run");
    }

    let http = reqwest::Client::builder()
        .user_agent(concat!("searchmcp/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(10))
        .build()?;
    let registry = providers::build_registry(http);
    let mut api_key_overrides = HashMap::new();
    for p in registry.values() {
        let env_key = non_empty_env(p.api_key_env());
        tracing::info!(
            provider = p.id(),
            api_key_from_env = env_key.is_some(),
            "provider registered"
        );
        if let Some(k) = env_key {
            api_key_overrides.insert(p.id().to_string(), k);
        }
    }

    let shutdown = CancellationToken::new();
    let state = AppState::new(
        config.clone(),
        db,
        Arc::new(SystemClock),
        registry,
        api_key_overrides,
        shutdown.clone(),
    );

    let listener = tokio::net::TcpListener::bind(config.bind)
        .await
        .with_context(|| format!("binding {}", config.bind))?;
    tracing::info!("listening on http://{}", listener.local_addr()?);

    axum::serve(listener, app::router(state))
        .with_graceful_shutdown(async move {
            shutdown_signal().await;
            // MCP の SSE ストリームを閉じないと graceful shutdown が終わらない
            shutdown.cancel();
        })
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
