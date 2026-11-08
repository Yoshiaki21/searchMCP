//! ツール呼び出しの実行。MCP層から呼ばれ、クライアントの状態確認 → 引数の正規化 → プロバイダ呼び出しを行う。
//! プロバイダは `SearchProvider` trait 越しにしか触らない。

use std::collections::HashMap;
use std::sync::Arc;

use anyhow::Result;
use serde::Deserialize;

use crate::clock::Clock;
use crate::db::providers::{ProviderRow, get_setting, load_prices, load_provider};
use crate::db::{Db, clients};
use crate::providers::{
    ACTIVE_PROVIDER, CallContext, FetchOutcome, FetchRequest, PriceTable, ProviderError,
    ProviderErrorKind, ProviderRegistry, SearchMode, SearchOutcome, SearchProvider, SearchRequest,
};

/// MCPで公開するツール
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ToolKind {
    WebSearch,
    WebSearchFresh,
    WebResearch,
    WebFetch,
}

impl ToolKind {
    pub const ALL: [ToolKind; 4] = [
        ToolKind::WebSearch,
        ToolKind::WebSearchFresh,
        ToolKind::WebResearch,
        ToolKind::WebFetch,
    ];

    pub fn name(self) -> &'static str {
        match self {
            ToolKind::WebSearch => clients::TOOL_WEB_SEARCH,
            ToolKind::WebSearchFresh => clients::TOOL_WEB_SEARCH_FRESH,
            ToolKind::WebResearch => clients::TOOL_WEB_RESEARCH,
            ToolKind::WebFetch => clients::TOOL_WEB_FETCH,
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|t| t.name() == name)
    }

    pub fn mode(self) -> Option<SearchMode> {
        match self {
            ToolKind::WebSearch => Some(SearchMode::Standard),
            ToolKind::WebSearchFresh => Some(SearchMode::Fresh),
            ToolKind::WebResearch => Some(SearchMode::Research),
            ToolKind::WebFetch => None,
        }
    }
}

/// 呼び出し元の情報
#[derive(Debug, Clone, Default)]
pub struct Caller {
    pub client_id: i64,
    /// MCP の clientInfo（name, version）。取得できれば履歴の補助情報にする
    pub mcp_client: Option<(String, String)>,
}

/// LLMに返すツールエラー（再試行の要否が伝わる英語メッセージ）
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct ToolError(pub String);

impl From<anyhow::Error> for ToolError {
    fn from(e: anyhow::Error) -> Self {
        tracing::error!(error = %e, "internal error while handling a tool call");
        ToolError("Internal server error in the search server. Do not retry.".into())
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SearchArgs {
    pub query: String,
    pub num_results: Option<u32>,
    pub include_domains: Option<Vec<String>>,
    pub exclude_domains: Option<Vec<String>>,
    pub start_published_date: Option<String>,
    pub end_published_date: Option<String>,
    pub max_age_hours: Option<u32>,
    pub additional_queries: Option<Vec<String>>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FetchArgs {
    pub urls: Vec<String>,
    pub max_chars: Option<u32>,
    pub max_age_hours: Option<u32>,
}

const MAX_DOMAINS: usize = 20;
const MAX_QUERY_CHARS: usize = 2000;

/// 環境変数で上書きされたAPIキー（プロバイダID → キー）。起動時に1回だけ読む
pub type ApiKeyOverrides = HashMap<String, String>;

pub struct SearchService {
    pub db: Db,
    pub clock: Arc<dyn Clock>,
    pub providers: ProviderRegistry,
    api_key_overrides: ApiKeyOverrides,
}

/// 1回の呼び出しで使うプロバイダとその設定
struct ProviderSetup {
    provider: Arc<dyn SearchProvider>,
    row: ProviderRow,
    prices: PriceTable,
    api_key: String,
}

impl SearchService {
    pub fn new(
        db: Db,
        clock: Arc<dyn Clock>,
        providers: ProviderRegistry,
        api_key_overrides: ApiKeyOverrides,
    ) -> Self {
        Self {
            db,
            clock,
            providers,
            api_key_overrides,
        }
    }

    fn active_provider(&self) -> Result<Arc<dyn SearchProvider>> {
        self.providers
            .get(ACTIVE_PROVIDER)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("provider '{ACTIVE_PROVIDER}' is not registered"))
    }

    /// このクライアントの tools/list に出すツール（クライアント設定 ∩ プロバイダの対応機能）
    pub async fn visible_tools(&self, client_id: i64) -> Result<Vec<ToolKind>> {
        let client = self.db.call(move |c| clients::get(c, client_id)).await?;
        let Some(client) = client else {
            return Ok(vec![]);
        };
        let caps = self.active_provider()?.capabilities();
        Ok(ToolKind::ALL
            .into_iter()
            .filter(|t| client.tool_enabled(t.name()))
            .filter(|t| match t.mode() {
                Some(m) => caps.modes.contains(&m),
                None => caps.fetch,
            })
            .collect())
    }

    /// 全ツール共通の事前確認: 緊急停止、クライアントの停止、ツールの有効化
    async fn check_caller(
        &self,
        caller: &Caller,
        tool: ToolKind,
    ) -> Result<clients::Client, ToolError> {
        let id = caller.client_id;
        let now = self.clock.now().to_rfc3339();
        let (client, emergency): (Option<clients::Client>, bool) = self
            .db
            .call(move |c| {
                let cl = clients::get(c, id)?;
                if cl.is_some() {
                    clients::touch(c, id, &now)?;
                }
                Ok((
                    cl,
                    get_setting::<bool>(c, "emergency_stop")?.unwrap_or(false),
                ))
            })
            .await?;
        let client = client.ok_or_else(|| {
            ToolError("This client no longer exists on the search server. Do not retry.".into())
        })?;
        if emergency {
            return Err(ToolError(
                "Web search has been stopped by the administrator for all clients. Do not retry; answer with the information you already have.".into(),
            ));
        }
        if !client.enabled {
            return Err(ToolError(
                "Web search for this client has been paused by the administrator. Do not retry; answer with the information you already have.".into(),
            ));
        }
        if !client.tool_enabled(tool.name()) {
            return Err(ToolError(format!(
                "The tool '{}' is not enabled for this client. Do not call it again.",
                tool.name()
            )));
        }
        Ok(client)
    }

    async fn provider_setup(&self) -> Result<ProviderSetup, ToolError> {
        let provider = self.active_provider()?;
        let id = provider.id();
        let (row, prices) = self
            .db
            .call(move |c| Ok((load_provider(c, id)?, load_prices(c, id)?)))
            .await?;
        let row = row.ok_or_else(|| anyhow::anyhow!("provider row '{id}' is missing"))?;
        let api_key = self
            .api_key_overrides
            .get(id)
            .cloned()
            .or_else(|| row.api_key.clone())
            .unwrap_or_default();
        Ok(ProviderSetup {
            provider,
            row,
            prices,
            api_key,
        })
    }

    pub async fn search(
        &self,
        caller: &Caller,
        tool: ToolKind,
        args: SearchArgs,
    ) -> Result<SearchOutcome, ToolError> {
        let mode = tool
            .mode()
            .ok_or_else(|| ToolError(format!("'{}' is not a search tool.", tool.name())))?;
        self.check_caller(caller, tool).await?;
        let setup = self.provider_setup().await?;
        let req = normalize_search(mode, args, &setup.row.config)?;
        let call = setup
            .provider
            .prepare_search(&req, &setup.prices)
            .map_err(|e| ToolError(provider_error_message(&e)))?;
        let ctx = CallContext {
            api_key: setup.api_key.clone(),
            base_url: setup.row.config.base_url.clone(),
            timeout: timeout_for(mode, &setup.row.config),
        };
        match setup.provider.search(&ctx, &req, &call).await {
            Ok(out) => {
                log_provider_warnings(&out.warnings);
                Ok(out)
            }
            Err(err) => {
                // 事後の振り替え（lite の非対応パラメータ）。使用量の仮押さえは段階4で組み込む
                if let Some(retry) =
                    setup
                        .provider
                        .reroute_after_error(&req, &call, &err, &setup.prices)
                {
                    tracing::warn!(params = ?retry.reroute.as_ref().map(|r| &r.params), "rerouting search after provider rejected parameters");
                    let out = setup
                        .provider
                        .search(&ctx, &req, &retry)
                        .await
                        .map_err(|e| ToolError(provider_error_message(&e)))?;
                    log_provider_warnings(&out.warnings);
                    return Ok(out);
                }
                Err(ToolError(provider_error_message(&err)))
            }
        }
    }

    pub async fn fetch(&self, caller: &Caller, args: FetchArgs) -> Result<FetchOutcome, ToolError> {
        self.check_caller(caller, ToolKind::WebFetch).await?;
        let setup = self.provider_setup().await?;
        let req = normalize_fetch(args, &setup.row.config)?;
        let call = setup
            .provider
            .prepare_fetch(&req, &setup.prices)
            .map_err(|e| ToolError(provider_error_message(&e)))?;
        let ctx = CallContext {
            api_key: setup.api_key.clone(),
            base_url: setup.row.config.base_url.clone(),
            timeout: std::time::Duration::from_secs(setup.row.config.request_timeout_secs.max(1)),
        };
        let out = setup
            .provider
            .fetch(&ctx, &req, &call)
            .await
            .map_err(|e| ToolError(provider_error_message(&e)))?;
        log_provider_warnings(&out.warnings);
        Ok(out)
    }
}

fn timeout_for(mode: SearchMode, cfg: &crate::providers::ProviderConfig) -> std::time::Duration {
    let secs = match mode {
        SearchMode::Research => cfg.research_timeout_secs,
        _ => cfg.request_timeout_secs,
    };
    std::time::Duration::from_secs(secs.max(1))
}

fn log_provider_warnings(w: &[crate::providers::ProviderMessage]) {
    for m in w {
        tracing::warn!(code = %m.code, path = ?m.path, message = %m.message, "provider warning");
    }
}

/// LLM向けのプロバイダエラーメッセージ（再試行の要否を明示する）
pub fn provider_error_message(e: &ProviderError) -> String {
    match e.kind {
        ProviderErrorKind::NotConfigured => {
            "Web search is not configured on the server (missing API key or price settings). Do not retry; answer with the information you already have.".into()
        }
        ProviderErrorKind::Auth | ProviderErrorKind::Credits | ProviderErrorKind::Forbidden => {
            format!(
                "The search provider refused the request because of an account or permission problem ({}). Do not retry; answer with the information you already have.",
                e.message
            )
        }
        ProviderErrorKind::RateLimited { .. } => {
            "The search provider is rate limiting requests. Do not retry right away; wait before searching again.".into()
        }
        ProviderErrorKind::Overloaded => {
            "The search provider is temporarily overloaded. Try again later.".into()
        }
        ProviderErrorKind::Timeout => {
            "The search request timed out. Try a simpler query, or answer with the information you already have.".into()
        }
        ProviderErrorKind::BadRequest => format!(
            "The search provider rejected the arguments: {}. Fix the arguments before retrying.",
            e.message
        ),
        ProviderErrorKind::Server | ProviderErrorKind::Network | ProviderErrorKind::InvalidResponse => {
            "The search provider failed to process the request. Try again later.".into()
        }
    }
}

fn normalize_domains(v: Option<Vec<String>>) -> Result<Vec<String>, ToolError> {
    let v: Vec<String> = v
        .unwrap_or_default()
        .into_iter()
        .map(|d| {
            let d = d.trim();
            let d = d
                .strip_prefix("https://")
                .or_else(|| d.strip_prefix("http://"))
                .unwrap_or(d);
            d.trim_end_matches('/').to_string()
        })
        .filter(|d| !d.is_empty())
        .collect();
    if v.len() > MAX_DOMAINS {
        return Err(ToolError(format!(
            "Too many domains (max {MAX_DOMAINS}). Fix the arguments before retrying."
        )));
    }
    Ok(v)
}

fn normalize_date(v: Option<String>, field: &str) -> Result<Option<String>, ToolError> {
    let Some(s) = v.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let ok = chrono::NaiveDate::parse_from_str(&s, "%Y-%m-%d").is_ok()
        || chrono::DateTime::parse_from_rfc3339(&s).is_ok();
    if ok {
        Ok(Some(s))
    } else {
        Err(ToolError(format!(
            "'{field}' must be a date like 2026-01-31 or an ISO 8601 date-time. Fix the arguments before retrying."
        )))
    }
}

pub fn normalize_search(
    mode: SearchMode,
    args: SearchArgs,
    cfg: &crate::providers::ProviderConfig,
) -> Result<SearchRequest, ToolError> {
    let query = args.query.trim().to_string();
    if query.is_empty() {
        return Err(ToolError("'query' must not be empty.".into()));
    }
    if query.chars().count() > MAX_QUERY_CHARS {
        return Err(ToolError(format!(
            "'query' is too long (max {MAX_QUERY_CHARS} characters)."
        )));
    }
    let max_results = cfg.max_results.max(1);
    let num_results = args
        .num_results
        .unwrap_or(cfg.default_results)
        .clamp(1, max_results);
    let max_age_hours = match mode {
        SearchMode::Fresh => Some(
            args.max_age_hours
                .unwrap_or(cfg.fresh_max_age_hours)
                .min(720),
        ),
        _ => None,
    };
    let additional_queries = match mode {
        SearchMode::Research => args
            .additional_queries
            .unwrap_or_default()
            .into_iter()
            .map(|q| q.trim().to_string())
            .filter(|q| !q.is_empty())
            .take(cfg.research_max_additional_queries as usize)
            .collect(),
        _ => vec![],
    };
    Ok(SearchRequest {
        mode: Some(mode),
        query,
        num_results,
        include_domains: normalize_domains(args.include_domains)?,
        exclude_domains: normalize_domains(args.exclude_domains)?,
        start_published_date: normalize_date(args.start_published_date, "start_published_date")?,
        end_published_date: normalize_date(args.end_published_date, "end_published_date")?,
        max_age_hours,
        additional_queries,
        max_chars_per_result: cfg.max_chars_per_result.max(1),
    })
}

pub fn normalize_fetch(
    args: FetchArgs,
    cfg: &crate::providers::ProviderConfig,
) -> Result<FetchRequest, ToolError> {
    let mut urls: Vec<String> = Vec::new();
    for u in args.urls {
        let u = u.trim().to_string();
        if u.is_empty() || urls.contains(&u) {
            continue;
        }
        match url::Url::parse(&u) {
            Ok(p) if p.scheme() == "http" || p.scheme() == "https" => urls.push(u),
            _ => {
                return Err(ToolError(format!(
                    "'{u}' is not a valid http(s) URL. Fix the arguments before retrying."
                )));
            }
        }
    }
    if urls.is_empty() {
        return Err(ToolError("'urls' must contain at least one URL.".into()));
    }
    let max_urls = cfg.fetch_max_urls.max(1) as usize;
    if urls.len() > max_urls {
        return Err(ToolError(format!(
            "Too many URLs (max {max_urls} per call). Split them into several calls."
        )));
    }
    let max_chars = args
        .max_chars
        .unwrap_or(cfg.fetch_default_chars)
        .clamp(1, cfg.fetch_max_chars.max(1));
    Ok(FetchRequest {
        urls,
        max_chars,
        max_age_hours: args.max_age_hours.map(|h| h.min(720)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::ProviderConfig;

    #[test]
    fn search_args_are_clamped() {
        let cfg = ProviderConfig::default();
        let r = normalize_search(
            SearchMode::Standard,
            SearchArgs {
                query: "  q ".into(),
                num_results: Some(50),
                include_domains: Some(vec!["https://docs.rs/".into(), " ".into()]),
                max_age_hours: Some(5),
                ..Default::default()
            },
            &cfg,
        )
        .unwrap();
        assert_eq!(r.query, "q");
        assert_eq!(r.num_results, 10);
        assert_eq!(r.include_domains, vec!["docs.rs"]);
        assert_eq!(r.max_age_hours, None);

        let f = normalize_search(
            SearchMode::Fresh,
            SearchArgs {
                query: "q".into(),
                ..Default::default()
            },
            &cfg,
        )
        .unwrap();
        assert_eq!(f.num_results, 5);
        assert_eq!(f.max_age_hours, Some(24));
    }

    #[test]
    fn bad_search_args_are_rejected() {
        let cfg = ProviderConfig::default();
        let empty = SearchArgs {
            query: " ".into(),
            ..Default::default()
        };
        assert!(normalize_search(SearchMode::Standard, empty, &cfg).is_err());
        let bad_date = SearchArgs {
            query: "q".into(),
            start_published_date: Some("last week".into()),
            ..Default::default()
        };
        assert!(normalize_search(SearchMode::Standard, bad_date, &cfg).is_err());
    }

    #[test]
    fn fetch_args_are_validated() {
        let cfg = ProviderConfig::default();
        let r = normalize_fetch(
            FetchArgs {
                urls: vec!["https://a.com".into(), "https://a.com".into()],
                max_chars: Some(999_999),
                max_age_hours: None,
            },
            &cfg,
        )
        .unwrap();
        assert_eq!(r.urls.len(), 1);
        assert_eq!(r.max_chars, cfg.fetch_max_chars);
        assert!(
            normalize_fetch(
                FetchArgs {
                    urls: vec!["file:///etc/passwd".into()],
                    ..Default::default()
                },
                &cfg
            )
            .is_err()
        );
        let many = (0..6).map(|i| format!("https://a{i}.com")).collect();
        assert!(
            normalize_fetch(
                FetchArgs {
                    urls: many,
                    ..Default::default()
                },
                &cfg
            )
            .is_err()
        );
    }
}
