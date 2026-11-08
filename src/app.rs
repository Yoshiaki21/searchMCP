//! アプリ全体の共有状態とルータの組み立て。

use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Path, Request, State};
use axum::http::{StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get};
use axum::{Json, Router};
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use serde_json::json;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

use crate::auth::{self, AuthedClient};
use crate::clock::Clock;
use crate::config::Config;
use crate::db::Db;
use crate::db::providers::get_setting;
use crate::mcp::McpServer;
use crate::providers::ProviderRegistry;
use crate::service::{ApiKeyOverrides, SearchService};
use crate::web::{self, session::LoginLimiter};

type McpHttp = StreamableHttpService<McpServer, LocalSessionManager>;

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<Config>,
    pub db: Db,
    pub clock: Arc<dyn Clock>,
    pub service: Arc<SearchService>,
    pub login_limiter: Arc<LoginLimiter>,
    mcp: McpHttp,
}

impl AppState {
    pub fn new(
        config: Config,
        db: Db,
        clock: Arc<dyn Clock>,
        providers: ProviderRegistry,
        api_key_overrides: ApiKeyOverrides,
        shutdown: CancellationToken,
    ) -> Self {
        let service = Arc::new(SearchService::new(
            db.clone(),
            clock.clone(),
            providers,
            api_key_overrides,
        ));
        let mcp_service = service.clone();
        // Host ヘッダの検証は無効にする: LAN内の別マシンから IP やホスト名で接続するため。
        // DNS rebinding 対策はトークン認証で代替する（ブラウザはトークンを持たない）
        let mcp_config = StreamableHttpServerConfig::default()
            .with_cancellation_token(shutdown)
            .disable_allowed_hosts();
        let mcp = StreamableHttpService::new(
            move || Ok(McpServer::new(mcp_service.clone())),
            Arc::new(LocalSessionManager::default()),
            mcp_config,
        );
        Self {
            config: Arc::new(config),
            db,
            clock,
            service,
            login_limiter: Arc::new(LoginLimiter::default()),
            mcp,
        }
    }
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/healthz", get(healthz))
        .route("/mcp", any(mcp_bearer))
        .route("/mcp/{token}", any(mcp_url_token))
        .merge(web::routes(state.clone()))
        .with_state(state)
}

/// 死活監視。認証なし。DBに触れられなければ 503
async fn healthz(State(state): State<AppState>) -> (StatusCode, Json<serde_json::Value>) {
    match state.db.ping().await {
        Ok(()) => (
            StatusCode::OK,
            Json(json!({ "status": "ok", "version": env!("CARGO_PKG_VERSION") })),
        ),
        Err(e) => {
            tracing::error!(error = %e, "healthz: database check failed");
            (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({ "status": "error", "version": env!("CARGO_PKG_VERSION") })),
            )
        }
    }
}

fn unauthorized() -> Response {
    (
        StatusCode::UNAUTHORIZED,
        [(header::WWW_AUTHENTICATE, "Bearer")],
        Json(json!({ "error": "missing or invalid client token" })),
    )
        .into_response()
}

async fn mcp_bearer(State(state): State<AppState>, req: Request) -> Response {
    let token = auth::bearer_token(req.headers()).map(str::to_owned);
    forward_to_mcp(state, token, req).await
}

/// ヘッダを指定できないクライアント向けの `/mcp/<token>`（既定は無効）。
/// トークンをログに出さないよう、転送前にURIを `/mcp` に書き換える
async fn mcp_url_token(
    State(state): State<AppState>,
    Path(token): Path<String>,
    mut req: Request,
) -> Response {
    let allowed = state
        .db
        .call(|c| get_setting::<bool>(c, "allow_url_token"))
        .await
        .ok()
        .flatten()
        .unwrap_or(false);
    if !allowed {
        return StatusCode::NOT_FOUND.into_response();
    }
    *req.uri_mut() = Uri::from_static("/mcp");
    forward_to_mcp(state, Some(token), req).await
}

async fn forward_to_mcp(state: AppState, token: Option<String>, mut req: Request) -> Response {
    let Some(token) = token else {
        state.service.record_auth_error("トークンなし").await;
        return unauthorized();
    };
    match auth::authenticate(&state.db, &token).await {
        Ok(Some(client)) => {
            req.extensions_mut().insert(AuthedClient { id: client.id });
            match state.mcp.clone().oneshot(req).await {
                Ok(res) => res.map(Body::new),
                Err(never) => match never {},
            }
        }
        Ok(None) => {
            state.service.record_auth_error("不正なトークン").await;
            unauthorized()
        }
        Err(e) => {
            tracing::error!(error = %e, "authentication lookup failed");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}
