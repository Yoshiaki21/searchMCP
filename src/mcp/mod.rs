//! MCP サーバ（Streamable HTTP）。ツール一覧はリクエストしたクライアントの設定に応じて絞り込む。

mod format;

use std::sync::Arc;

use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
    ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool,
};
use rmcp::service::RequestContext;
use rmcp::{ErrorData, RoleServer, ServerHandler};
use serde_json::{Value, json};

use crate::auth::AuthedClient;
use crate::service::{Caller, FetchArgs, SearchArgs, SearchService, ToolKind};

/// 段階4（使用量とリミット）まで公開しないツール。Deep 回数リミットと一緒に有効化する
const NOT_YET_AVAILABLE: &[ToolKind] = &[ToolKind::WebResearch];

#[derive(Clone)]
pub struct McpServer {
    service: Arc<SearchService>,
}

impl McpServer {
    pub fn new(service: Arc<SearchService>) -> Self {
        Self { service }
    }
}

fn caller_from(ctx: &RequestContext<RoleServer>) -> Result<Caller, ErrorData> {
    let client = ctx
        .extensions
        .get::<axum::http::request::Parts>()
        .and_then(|p| p.extensions.get::<AuthedClient>())
        .copied()
        .ok_or_else(|| ErrorData::invalid_request("unauthenticated request", None))?;
    Ok(Caller {
        client_id: client.id,
        mcp_client: ctx.client_info().map(|i| (i.name, i.version)),
    })
}

fn schema(v: Value) -> Arc<serde_json::Map<String, Value>> {
    match v {
        Value::Object(m) => Arc::new(m),
        _ => unreachable!("tool schema must be an object"),
    }
}

fn domain_and_date_props() -> serde_json::Map<String, Value> {
    let v = json!({
        "include_domains": {"type": "array", "items": {"type": "string"}, "description": "Only return results from these domains, e.g. [\"docs.rs\"]"},
        "exclude_domains": {"type": "array", "items": {"type": "string"}, "description": "Never return results from these domains"},
        "start_published_date": {"type": "string", "description": "Only results published on or after this date (YYYY-MM-DD)"},
        "end_published_date": {"type": "string", "description": "Only results published on or before this date (YYYY-MM-DD)"}
    });
    v.as_object().cloned().unwrap_or_default()
}

pub fn tool_definition(kind: ToolKind) -> Tool {
    match kind {
        ToolKind::WebSearch => {
            let mut props = json!({
                "query": {"type": "string", "description": "Search query"},
                "num_results": {"type": "integer", "minimum": 1, "description": "Number of results (default 5)"}
            });
            props
                .as_object_mut()
                .unwrap()
                .extend(domain_and_date_props());
            Tool::new(
                kind.name(),
                "General web search. Use this first for ordinary lookups: documentation, how-tos, specifications, background knowledge. Returns titles, URLs and excerpts.",
                schema(json!({"type": "object", "properties": props, "required": ["query"]})),
            )
        }
        ToolKind::WebSearchFresh => {
            let mut props = json!({
                "query": {"type": "string", "description": "Search query"},
                "num_results": {"type": "integer", "minimum": 1, "description": "Number of results (default 5)"},
                "max_age_hours": {"type": "integer", "minimum": 0, "maximum": 720, "description": "Maximum age of page content in hours (default 24)"}
            });
            props
                .as_object_mut()
                .unwrap()
                .extend(domain_and_date_props());
            Tool::new(
                kind.name(),
                "Web search for up-to-date information. Use when you need the latest facts: news, today's or this week's events, prices, releases. Slower and more expensive than web_search.",
                schema(json!({"type": "object", "properties": props, "required": ["query"]})),
            )
        }
        ToolKind::WebResearch => Tool::new(
            kind.name(),
            "In-depth research search that combines several searches. Slow and expensive: use only when web_search is not enough and the question needs multiple angles.",
            schema(json!({
                "type": "object",
                "properties": {
                    "query": {"type": "string", "description": "What to research"},
                    "num_results": {"type": "integer", "minimum": 1, "description": "Number of results (default 5)"},
                    "additional_queries": {"type": "array", "items": {"type": "string"}, "description": "Extra angles to search, as separate queries"}
                },
                "required": ["query"]
            })),
        ),
        ToolKind::WebFetch => Tool::new(
            kind.name(),
            "Fetch the text content of web pages by URL. Use after a search to read a page in full.",
            schema(json!({
                "type": "object",
                "properties": {
                    "urls": {"type": "array", "items": {"type": "string"}, "minItems": 1, "description": "Page URLs to fetch"},
                    "max_chars": {"type": "integer", "minimum": 1, "description": "Maximum characters per page"},
                    "max_age_hours": {"type": "integer", "minimum": 0, "maximum": 720, "description": "Maximum age of cached content in hours (0 = always fetch fresh)"}
                },
                "required": ["urls"]
            })),
        ),
    }
}

fn tool_error(msg: impl Into<String>) -> CallToolResponse {
    CallToolResult::error(vec![ContentBlock::text(msg.into())]).into()
}

fn parse_args<T: serde::de::DeserializeOwned>(
    args: Option<serde_json::Map<String, Value>>,
) -> Result<T, String> {
    serde_json::from_value(Value::Object(args.unwrap_or_default()))
        .map_err(|e| format!("Invalid arguments: {e}. Fix the arguments before retrying."))
}

impl ServerHandler for McpServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("searchmcp", env!("CARGO_PKG_VERSION")))
            .with_instructions("Web search tools. Prefer web_search; use web_search_fresh only for recent information; use web_fetch to read a page.")
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        ctx: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        let caller = caller_from(&ctx)?;
        let tools = self
            .service
            .visible_tools(caller.client_id)
            .await
            .map_err(|e| ErrorData::internal_error(e.to_string(), None))?
            .into_iter()
            .filter(|t| !NOT_YET_AVAILABLE.contains(t))
            .map(tool_definition)
            .collect();
        Ok(ListToolsResult::with_all_items(tools))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let caller = caller_from(&ctx)?;
        let Some(kind) =
            ToolKind::from_name(&request.name).filter(|k| !NOT_YET_AVAILABLE.contains(k))
        else {
            return Ok(tool_error(format!(
                "Unknown tool '{}'. Do not call it again.",
                request.name
            )));
        };
        let result = match kind {
            ToolKind::WebFetch => match parse_args::<FetchArgs>(request.arguments) {
                Ok(args) => self
                    .service
                    .fetch(&caller, args)
                    .await
                    .map(|o| format::fetch(&o)),
                Err(e) => return Ok(tool_error(e)),
            },
            _ => match parse_args::<SearchArgs>(request.arguments) {
                Ok(args) => self
                    .service
                    .search(&caller, kind, args)
                    .await
                    .map(|o| format::search(&o)),
                Err(e) => return Ok(tool_error(e)),
            },
        };
        Ok(match result {
            Ok(text) => CallToolResult::success(vec![ContentBlock::text(text)]).into(),
            Err(e) => tool_error(e.0),
        })
    }
}
