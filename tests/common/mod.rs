//! 結合テストの共通部品: wiremock で Exa を模擬し、実際のサーバをランダムポートで起動する。
//! テストで実際の Exa API は叩かない（base_url をモックに差し替える）。
#![allow(dead_code)]

use std::net::SocketAddr;
use std::sync::Arc;

use rmcp::model::{CallToolRequestParams, ClientConfig};
use rmcp::service::RunningService;
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use rmcp::{RoleClient, ServiceExt};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use wiremock::MockServer;

use searchmcp::app::{self, AppState};
use searchmcp::auth;
use searchmcp::clock::{Clock, SystemClock};
use searchmcp::config::Config;
use searchmcp::db::{Db, clients};
use searchmcp::providers;

pub struct TestApp {
    pub addr: SocketAddr,
    pub db: Db,
    pub exa: MockServer,
    ct: CancellationToken,
}

impl Drop for TestApp {
    fn drop(&mut self) {
        self.ct.cancel();
    }
}

pub type McpClient = RunningService<RoleClient, ClientConfig>;

impl TestApp {
    pub async fn spawn() -> Self {
        Self::spawn_with_clock(Arc::new(SystemClock)).await
    }

    pub async fn spawn_with_clock(clock: Arc<dyn Clock>) -> Self {
        let exa = MockServer::start().await;
        let db = Db::open_in_memory().unwrap();
        let base = exa.uri();
        db.call(move |c| {
            c.execute(
                "UPDATE providers SET api_key = 'test-key',
                   config = json_set(config, '$.base_url', ?1) WHERE id = 'exa'",
                [base],
            )?;
            Ok(())
        })
        .await
        .unwrap();
        let ct = CancellationToken::new();
        let config = Config {
            bind: "127.0.0.1:0".parse().unwrap(),
            data_dir: std::env::temp_dir(),
            admin_password: None,
        };
        let state = AppState::new(
            config,
            db.clone(),
            clock,
            providers::build_registry(reqwest::Client::new()),
            Default::default(),
            ct.clone(),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let shutdown = ct.clone();
        tokio::spawn(async move {
            let _ = axum::serve(
                listener,
                app::router(state).into_make_service_with_connect_info::<SocketAddr>(),
            )
            .with_graceful_shutdown(async move { shutdown.cancelled_owned().await })
            .await;
        });
        Self { addr, db, exa, ct }
    }

    pub fn mcp_url(&self) -> String {
        format!("http://{}/mcp", self.addr)
    }

    /// クライアントを作成してトークンを返す
    pub async fn add_client(&self, name: &str, tools: &[&str]) -> (i64, String) {
        let issued = auth::issue_token();
        let name = name.to_string();
        let tools: Vec<String> = tools.iter().map(|s| s.to_string()).collect();
        let (hash, hint) = (issued.hash.clone(), issued.hint.clone());
        let id = self
            .db
            .call(move |c| {
                let t: Vec<&str> = tools.iter().map(String::as_str).collect();
                Ok(clients::create(c, &name, &hash, &hint, &t, "2026-11-08T00:00:00Z")?.id)
            })
            .await
            .unwrap();
        (id, issued.token)
    }

    pub async fn add_default_client(&self, name: &str) -> (i64, String) {
        self.add_client(name, clients::DEFAULT_TOOLS).await
    }

    pub async fn connect(&self, token: &str) -> McpClient {
        let transport = StreamableHttpClientTransport::from_config(
            StreamableHttpClientTransportConfig::with_uri(self.mcp_url()).auth_header(token),
        );
        ClientConfig::default().serve(transport).await.unwrap()
    }

    pub async fn exec(&self, sql: impl Into<String>) {
        let sql = sql.into();
        self.db
            .call(move |c| {
                c.execute_batch(&sql)?;
                Ok(())
            })
            .await
            .unwrap();
    }

    /// 1行1列の整数を返すクエリ
    pub async fn int(&self, sql: impl Into<String>) -> i64 {
        let sql = sql.into();
        self.db
            .call(move |c| {
                Ok(c.query_row(&sql, [], |r| r.get::<_, Option<i64>>(0))?
                    .unwrap_or(0))
            })
            .await
            .unwrap()
    }

    /// 1行1列の文字列を返すクエリ
    pub async fn text(&self, sql: impl Into<String>) -> Option<String> {
        let sql = sql.into();
        self.db
            .call(move |c| Ok(c.query_row(&sql, [], |r| r.get::<_, Option<String>>(0))?))
            .await
            .unwrap()
    }

    pub async fn set_setting(&self, key: &str, json_value: &str) {
        self.exec(format!(
            "UPDATE settings SET value = '{json_value}' WHERE key = '{key}'"
        ))
        .await;
    }

    /// モックの Exa が受け取ったリクエスト本文（JSON）
    pub async fn exa_bodies(&self, path: &str) -> Vec<Value> {
        self.exa
            .received_requests()
            .await
            .unwrap_or_default()
            .into_iter()
            .filter(|r| r.url.path() == path)
            .map(|r| serde_json::from_slice(&r.body).unwrap())
            .collect()
    }
}

/// ツールを呼んで (テキスト, is_error) を返す
pub async fn call(client: &McpClient, tool: &str, args: Value) -> (String, bool) {
    let args = match args {
        Value::Object(m) => m,
        _ => panic!("args must be an object"),
    };
    let res = client
        .call_tool(CallToolRequestParams::new(tool.to_string()).with_arguments(args))
        .await
        .unwrap();
    let text = res
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.clone()))
        .collect::<Vec<_>>()
        .join("\n");
    (text, res.is_error.unwrap_or(false))
}

pub async fn tool_names(client: &McpClient) -> Vec<String> {
    let mut v: Vec<String> = client
        .list_all_tools()
        .await
        .unwrap()
        .into_iter()
        .map(|t| t.name.to_string())
        .collect();
    v.sort();
    v
}

/// Exa の検索レスポンスの例
pub fn exa_search_response(n: usize) -> Value {
    let results: Vec<Value> = (0..n)
        .map(|i| {
            json!({
                "id": format!("https://example.com/{i}"),
                "url": format!("https://example.com/{i}"),
                "title": format!("Result {i}"),
                "publishedDate": "2026-11-01T00:00:00.000Z",
                "text": format!("full text {i}"),
                "highlights": [format!("highlight {i}")]
            })
        })
        .collect();
    json!({
        "requestId": "req-1",
        "results": results,
        "costDollars": { "total": 0.004 },
        "searchTime": 120.0
    })
}

/// 廃止・非推奨パラメータや旧仕様の type が含まれていないことを確かめる
pub fn assert_no_deprecated_params(body: &Value) {
    let s = body.to_string();
    for p in [
        "livecrawl",
        "numSentences",
        "highlightsPerUrl",
        "startCrawlDate",
        "endCrawlDate",
        "useAutoprompt",
        "use_autoprompt",
    ] {
        assert!(!s.contains(p), "deprecated parameter {p} found in {s}");
    }
    if let Some(t) = body.get("type") {
        let t = t.as_str().unwrap();
        assert!(
            ["lite", "auto", "deep"].contains(&t),
            "unexpected search type {t}"
        );
    }
}
