//! 接続方法: 各MCPクライアント向けの設定例（URLとヘッダの書き方）

use askama::Template;
use axum::Extension;
use axum::extract::State;
use axum::http::HeaderMap;

use super::session::AdminSession;
use super::{Layout, WebResult, render};
use crate::app::AppState;
use crate::db::providers::get_setting;

pub struct Example {
    pub name: &'static str,
    pub place: &'static str,
    pub code: String,
    pub note: &'static str,
}

#[derive(Template)]
#[template(path = "connect.html")]
struct ConnectPage {
    layout: Layout,
    url: String,
    url_token_enabled: bool,
    examples: Vec<Example>,
}

/// アクセスに使われたホスト名からMCPのURLを作る（LAN内の別マシンから開いても正しいURLになる）
fn mcp_url(headers: &HeaderMap, fallback: &str) -> String {
    let host = headers
        .get(axum::http::header::HOST)
        .and_then(|h| h.to_str().ok())
        .filter(|h| {
            h.chars()
                .all(|c| c.is_ascii_alphanumeric() || ".-:[]".contains(c))
        })
        .unwrap_or(fallback);
    format!("http://{host}/mcp")
}

pub fn examples(url: &str) -> Vec<Example> {
    let t = "<TOKEN>";
    vec![
        Example {
            name: "Claude Code",
            place: "ターミナルで実行",
            code: format!(
                "claude mcp add --transport http searchmcp {url} \\\n  --header \"Authorization: Bearer {t}\""
            ),
            note: "web_research を使う場合は、環境変数 MCP_TOOL_TIMEOUT（ミリ秒）でツール呼び出しのタイムアウトを延ばす（例: 120000）。",
        },
        Example {
            name: "OpenCode",
            place: "opencode.json",
            code: format!(
                r#"{{
  "$schema": "https://opencode.ai/config.json",
  "mcp": {{
    "searchmcp": {{
      "type": "remote",
      "url": "{url}",
      "enabled": true,
      "headers": {{ "Authorization": "Bearer {t}" }},
      "timeout": 120000
    }}
  }}
}}"#
            ),
            note: "timeout はミリ秒。web_research を使う場合は60000以上にする。",
        },
        Example {
            name: "Cline",
            place: "cline_mcp_settings.json",
            code: format!(
                r#"{{
  "mcpServers": {{
    "searchmcp": {{
      "type": "streamableHttp",
      "url": "{url}",
      "headers": {{ "Authorization": "Bearer {t}" }},
      "timeout": 120
    }}
  }}
}}"#
            ),
            note: "timeout は秒。web_research を使う場合は60秒以上にする。",
        },
        Example {
            name: "Goose",
            place: "~/.config/goose/config.yaml",
            code: format!(
                r#"extensions:
  searchmcp:
    enabled: true
    type: streamable_http
    name: searchmcp
    uri: {url}
    headers:
      Authorization: "Bearer {t}"
    timeout: 300"#
            ),
            note: "timeout は秒。",
        },
        Example {
            name: "Open WebUI",
            place: "管理者設定 → 外部ツール（External Tools）→ ＋",
            code: format!("種類: MCP (Streamable HTTP)\nURL: {url}\n認証: Bearer\nキー: {t}"),
            note: "Open WebUI が Docker で動いていて searchMCP が同じホストにある場合は、URL のホスト名に host.docker.internal を使う。",
        },
    ]
}

pub async fn page(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
    headers: HeaderMap,
) -> WebResult {
    let url = mcp_url(&headers, &state.config.bind.to_string());
    let url_token_enabled = state
        .db
        .call(|c| get_setting::<bool>(c, "allow_url_token"))
        .await?
        .unwrap_or(false);
    let layout = Layout::new(&state, Some(&session), "接続方法", "connect").await?;
    render(&ConnectPage {
        layout,
        examples: examples(&url),
        url,
        url_token_enabled,
    })
}
