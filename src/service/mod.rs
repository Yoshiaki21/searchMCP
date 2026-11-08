//! ツール呼び出しの実行。MCP層から呼ばれ、次の順で処理する（指示書 7.2節）。
//!
//! 1. クライアントの状態確認（緊急停止・一時停止・ツールの有効化）
//! 2. 引数の正規化 → プロバイダが実際の検索タイプと見積もりを決める（事前の振り替えを含む）
//! 3. 仮押さえ（リミット判定）→ プロバイダ呼び出し → 確定または解放
//! 4. 事後の振り替えが必要なら、2つ目の行として1回だけやり直す
//! 5. 履歴とイベントを記録する
//!
//! プロバイダは `SearchProvider` trait 越しにしか触らない。

mod args;

pub use args::{FetchArgs, SearchArgs, normalize_fetch, normalize_search};

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;
use serde_json::json;

use crate::clock::Clock;
use crate::db::history::{self, NewRequest};
use crate::db::providers::{ProviderRow, get_setting, load_prices, load_provider};
use crate::db::{Db, clients};
use crate::notify::{Dedupe, Event, EventHub, EventKind, Severity};
use crate::providers::{
    ACTIVE_PROVIDER, BillingHint, CallContext, FetchOutcome, FetchRequest, Money, PreparedCall,
    PriceTable, ProviderError, ProviderErrorKind, ProviderMessage, ProviderRegistry, RerouteKind,
    SearchMode, SearchOutcome, SearchProvider, SearchRequest,
};
use crate::usage::{Ledger, LimitKind, LimitRejection, ReserveRequest, Scope, WarnCrossing};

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

/// 環境変数で上書きされたAPIキー（プロバイダID → キー）。起動時に1回だけ読む
pub type ApiKeyOverrides = HashMap<String, String>;

pub struct SearchService {
    pub db: Db,
    pub clock: Arc<dyn Clock>,
    pub providers: ProviderRegistry,
    pub ledger: Ledger,
    pub events: EventHub,
    api_key_overrides: ApiKeyOverrides,
}

/// 1回の呼び出しで使うプロバイダとその設定
struct ProviderSetup {
    provider: Arc<dyn SearchProvider>,
    row: ProviderRow,
    prices: PriceTable,
    api_key: String,
    store_body: bool,
}

impl ProviderSetup {
    fn ctx(&self, timeout_secs: u64) -> CallContext {
        CallContext {
            api_key: self.api_key.clone(),
            base_url: self.row.config.base_url.clone(),
            timeout: Duration::from_secs(timeout_secs.max(1)),
        }
    }
}

#[derive(Clone, Copy)]
enum Job<'a> {
    Search(&'a SearchRequest),
    Fetch(&'a FetchRequest),
}

enum Outcome {
    Search(SearchOutcome),
    Fetch(FetchOutcome),
}

impl Outcome {
    fn actual_cost(&self) -> Option<&Money> {
        match self {
            Outcome::Search(o) => o.actual_cost.as_ref(),
            Outcome::Fetch(o) => o.actual_cost.as_ref(),
        }
    }
    fn warnings(&self) -> &[ProviderMessage] {
        match self {
            Outcome::Search(o) => &o.warnings,
            Outcome::Fetch(o) => &o.warnings,
        }
    }
    fn notices(&self) -> &[ProviderMessage] {
        match self {
            Outcome::Search(o) => &o.notices,
            Outcome::Fetch(o) => &o.notices,
        }
    }
    fn raw_body(&self) -> &str {
        match self {
            Outcome::Search(o) => &o.raw_body,
            Outcome::Fetch(o) => &o.raw_body,
        }
    }
    /// 結果の件数と、タイトル・URLの一覧（履歴用）
    fn summary(&self) -> (i64, serde_json::Value) {
        match self {
            Outcome::Search(o) => (
                o.hits.len() as i64,
                json!(
                    o.hits
                        .iter()
                        .map(|h| json!({"title": h.title, "url": h.url}))
                        .collect::<Vec<_>>()
                ),
            ),
            Outcome::Fetch(o) => (
                o.pages.iter().filter(|(_, p)| p.is_ok()).count() as i64,
                json!(
                    o.pages
                        .iter()
                        .map(|(u, p)| match p {
                            Ok(p) => json!({"title": p.title, "url": u}),
                            Err(e) => json!({"url": u, "error": e}),
                        })
                        .collect::<Vec<_>>()
                ),
            ),
        }
    }
}

/// 事前確認で拒否したときの情報
struct Refusal {
    status: &'static str,
    reason: &'static str,
    error: ToolError,
}

fn messages_json(m: &[ProviderMessage]) -> Option<String> {
    (!m.is_empty()).then(|| serde_json::to_string(m).unwrap_or_default())
}

impl SearchService {
    pub fn new(
        db: Db,
        clock: Arc<dyn Clock>,
        providers: ProviderRegistry,
        api_key_overrides: ApiKeyOverrides,
    ) -> Self {
        Self {
            ledger: Ledger::new(db.clone(), clock.clone()),
            events: EventHub::new(db.clone(), clock.clone()),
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

    fn draft(
        &self,
        caller: &Caller,
        tool: ToolKind,
        query: Option<String>,
        args: serde_json::Value,
    ) -> NewRequest {
        NewRequest {
            ts: self.clock.now().to_rfc3339(),
            client_id: Some(caller.client_id),
            mcp_client_name: caller.mcp_client.as_ref().map(|m| m.0.clone()),
            mcp_client_version: caller.mcp_client.as_ref().map(|m| m.1.clone()),
            tool: tool.name().into(),
            query,
            args_json: args.to_string(),
            ..Default::default()
        }
    }

    /// 履歴を1行書く。失敗してもツール呼び出しは止めない
    async fn save(&self, rec: NewRequest) -> Option<i64> {
        match self.db.call(move |c| history::insert(c, &rec)).await {
            Ok(id) => Some(id),
            Err(e) => {
                tracing::error!(error = %e, "failed to write history");
                None
            }
        }
    }

    /// 認証エラーを履歴に残す（暴走や設定ミスの痕跡として）
    pub async fn record_auth_error(&self, reason: &str) {
        let rec = NewRequest {
            ts: self.clock.now().to_rfc3339(),
            tool: "-".into(),
            args_json: "{}".into(),
            status: history::STATUS_AUTH_ERROR.into(),
            reason: Some(reason.into()),
            ..Default::default()
        };
        self.save(rec).await;
    }

    /// 全ツール共通の事前確認: 緊急停止、クライアントの停止、ツールの有効化
    async fn check_caller(
        &self,
        caller: &Caller,
        tool: ToolKind,
    ) -> Result<clients::Client, Refusal> {
        let id = caller.client_id;
        let now = self.clock.now().to_rfc3339();
        let loaded = self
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
            .await;
        let (client, emergency) = loaded.map_err(|e| Refusal {
            status: history::STATUS_PROVIDER_ERROR,
            reason: "内部エラー",
            error: e.into(),
        })?;
        let Some(client) = client else {
            return Err(Refusal {
                status: history::STATUS_AUTH_ERROR,
                reason: "クライアントが削除されている",
                error: ToolError(
                    "This client no longer exists on the search server. Do not retry.".into(),
                ),
            });
        };
        if emergency {
            return Err(Refusal {
                status: history::STATUS_LIMIT_REJECTED,
                reason: "緊急停止中",
                error: ToolError("Web search has been stopped by the administrator for all clients. Do not retry; answer with the information you already have.".into()),
            });
        }
        if !client.enabled {
            return Err(Refusal {
                status: history::STATUS_LIMIT_REJECTED,
                reason: "クライアントが一時停止中",
                error: ToolError("Web search for this client has been paused by the administrator. Do not retry; answer with the information you already have.".into()),
            });
        }
        if !client.tool_enabled(tool.name()) {
            return Err(Refusal {
                status: history::STATUS_LIMIT_REJECTED,
                reason: "このクライアントでは無効なツール",
                error: ToolError(format!(
                    "The tool '{}' is not enabled for this client. Do not call it again.",
                    tool.name()
                )),
            });
        }
        Ok(client)
    }

    async fn provider_setup(&self) -> Result<ProviderSetup> {
        let provider = self.active_provider()?;
        let id = provider.id();
        let (row, prices, store_body) = self
            .db
            .call(move |c| {
                Ok((
                    load_provider(c, id)?,
                    load_prices(c, id)?,
                    get_setting::<bool>(c, "store_response_body")?.unwrap_or(false),
                ))
            })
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
            store_body,
        })
    }

    /// 事前確認とプロバイダ設定の読み込み。拒否した場合は履歴を書いてエラーを返す
    async fn begin(
        &self,
        caller: &Caller,
        tool: ToolKind,
        rec: &mut NewRequest,
    ) -> Result<(clients::Client, ProviderSetup), ToolError> {
        let client = match self.check_caller(caller, tool).await {
            Ok(c) => c,
            Err(r) => {
                rec.status = r.status.into();
                rec.reason = Some(r.reason.into());
                if r.status == history::STATUS_AUTH_ERROR {
                    rec.client_id = None;
                }
                self.save(rec.clone()).await;
                return Err(r.error);
            }
        };
        rec.client_name = Some(client.name.clone());
        let setup = self.provider_setup().await?;
        rec.provider_id = Some(setup.provider.id().into());
        Ok((client, setup))
    }

    async fn refuse(
        &self,
        mut rec: NewRequest,
        status: &str,
        reason: String,
        err: ToolError,
    ) -> ToolError {
        rec.status = status.into();
        rec.reason = Some(reason);
        self.save(rec).await;
        err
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
        let mut rec = self.draft(
            caller,
            tool,
            Some(args.query.clone()),
            serde_json::to_value(&args).unwrap_or_default(),
        );
        let (client, setup) = self.begin(caller, tool, &mut rec).await?;
        let req = match normalize_search(mode, args, &setup.row.config) {
            Ok(r) => r,
            Err(e) => {
                return Err(self
                    .refuse(rec, history::STATUS_INVALID_REQUEST, e.0.clone(), e)
                    .await);
            }
        };
        let call = match setup.provider.prepare_search(&req, &setup.prices) {
            Ok(c) => c,
            Err(e) => {
                let msg = provider_error_message(&e);
                return Err(self
                    .refuse(
                        rec,
                        history::STATUS_PROVIDER_ERROR,
                        e.message,
                        ToolError(msg),
                    )
                    .await);
            }
        };
        let timeout = match mode {
            SearchMode::Research => setup.row.config.research_timeout_secs,
            _ => setup.row.config.request_timeout_secs,
        };
        match self
            .run(
                &client,
                &setup,
                Job::Search(&req),
                call,
                setup.ctx(timeout),
                rec,
            )
            .await?
        {
            Outcome::Search(o) => Ok(o),
            Outcome::Fetch(_) => unreachable!("search job returned fetch outcome"),
        }
    }

    pub async fn fetch(&self, caller: &Caller, args: FetchArgs) -> Result<FetchOutcome, ToolError> {
        let tool = ToolKind::WebFetch;
        let mut rec = self.draft(
            caller,
            tool,
            Some(args.urls.join("\n")),
            serde_json::to_value(&args).unwrap_or_default(),
        );
        let (client, setup) = self.begin(caller, tool, &mut rec).await?;
        let req = match normalize_fetch(args, &setup.row.config) {
            Ok(r) => r,
            Err(e) => {
                return Err(self
                    .refuse(rec, history::STATUS_INVALID_REQUEST, e.0.clone(), e)
                    .await);
            }
        };
        let call = match setup.provider.prepare_fetch(&req, &setup.prices) {
            Ok(c) => c,
            Err(e) => {
                let msg = provider_error_message(&e);
                return Err(self
                    .refuse(
                        rec,
                        history::STATUS_PROVIDER_ERROR,
                        e.message,
                        ToolError(msg),
                    )
                    .await);
            }
        };
        let timeout = setup.row.config.request_timeout_secs;
        match self
            .run(
                &client,
                &setup,
                Job::Fetch(&req),
                call,
                setup.ctx(timeout),
                rec,
            )
            .await?
        {
            Outcome::Fetch(o) => Ok(o),
            Outcome::Search(_) => unreachable!("fetch job returned search outcome"),
        }
    }

    /// 仮押さえ → 呼び出し → 確定/解放 → 履歴。事後の振り替えが必要なら1回だけやり直す
    async fn run(
        &self,
        client: &clients::Client,
        setup: &ProviderSetup,
        job: Job<'_>,
        mut call: PreparedCall,
        ctx: CallContext,
        base: NewRequest,
    ) -> Result<Outcome, ToolError> {
        let is_research = matches!(job, Job::Search(r) if r.mode() == SearchMode::Research);
        let mut retry_of: Option<i64> = None;
        let mut is_retry = false;
        loop {
            let mut rec = base.clone();
            if is_retry {
                rec.ts = self.clock.now().to_rfc3339();
            }
            rec.retry_of = retry_of;
            rec.search_type = Some(call.search_type.clone());
            rec.reroute = call.reroute.as_ref().map(|r| match r.kind {
                RerouteKind::Pre => "pre".to_string(),
                RerouteKind::Post => "post".to_string(),
            });
            rec.reroute_reason = call.reroute.as_ref().map(|r| r.params.join(","));
            rec.estimated_micros = call.estimate.micros;

            let reserved = self
                .ledger
                .reserve(ReserveRequest {
                    client,
                    provider_id: setup.provider.id(),
                    provider_monthly_micros: setup.row.monthly_budget_micros,
                    search_type: &call.search_type,
                    is_research,
                    amount_micros: call.estimate.micros,
                    count_rate: !is_retry,
                })
                .await?;
            let reservation = match reserved {
                Ok(r) => r,
                Err(rej) => {
                    self.on_rejection(client, setup, &call, &rej, rec).await;
                    return Err(ToolError(
                        rej.llm_message(client.tool_enabled(clients::TOOL_WEB_SEARCH)),
                    ));
                }
            };

            let started = Instant::now();
            let result = match job {
                Job::Search(req) => setup
                    .provider
                    .search(&ctx, req, &call)
                    .await
                    .map(Outcome::Search),
                Job::Fetch(req) => setup
                    .provider
                    .fetch(&ctx, req, &call)
                    .await
                    .map(Outcome::Fetch),
            };
            rec.latency_ms = Some(started.elapsed().as_millis() as i64);

            match result {
                Ok(out) => {
                    let (amount, is_estimate) = match out.actual_cost() {
                        Some(m) => (m.micros, false),
                        None => (call.estimate.micros, true),
                    };
                    let crossings = self.ledger.commit(reservation, amount, client).await?;
                    let (count, results) = out.summary();
                    rec.status = history::STATUS_OK.into();
                    rec.actual_micros = amount;
                    rec.cost_is_estimate = is_estimate;
                    rec.result_count = Some(count);
                    rec.results_json = Some(results.to_string());
                    rec.warnings_json = messages_json(out.warnings());
                    rec.notices_json = messages_json(out.notices());
                    if setup.store_body {
                        rec.response_body = Some(out.raw_body().to_string());
                    }
                    self.save(rec).await;
                    self.emit_provider_warnings(client, setup.provider.id(), out.warnings())
                        .await;
                    self.emit_crossings(client, crossings).await;
                    return Ok(out);
                }
                Err(err) => {
                    // 7.2節: 課金されないと分かっているものは解放、それ以外は設定に従う（既定は見積もり額で確定）
                    let billed =
                        err.billing == BillingHint::Unknown && setup.row.bill_unknown_errors;
                    let crossings = if billed {
                        rec.actual_micros = call.estimate.micros;
                        rec.cost_is_estimate = true;
                        self.ledger
                            .commit(reservation, call.estimate.micros, client)
                            .await?
                    } else {
                        self.ledger.release(reservation).await?;
                        vec![]
                    };
                    rec.status = history::STATUS_PROVIDER_ERROR.into();
                    rec.reason = Some(err.message.clone());
                    rec.http_status = err.http_status;
                    rec.error_tag = err.tag.clone();
                    let id = self.save(rec).await;
                    self.emit_crossings(client, crossings).await;

                    if !is_retry
                        && let Job::Search(req) = job
                        && let Some(next) =
                            setup
                                .provider
                                .reroute_after_error(req, &call, &err, &setup.prices)
                    {
                        let params = next
                            .reroute
                            .as_ref()
                            .map(|r| r.params.join(","))
                            .unwrap_or_default();
                        self.events
                            .emit(
                                Event::new(
                                    EventKind::ReroutePost,
                                    Severity::Warn,
                                    format!(
                                        "{} が {} を受け付けなかったため {} で再送した（非対応パラメータ: {params}）。事前判定の一覧を見直すこと",
                                        call.search_type, setup.provider.id(), next.search_type
                                    ),
                                )
                                .client(client.id)
                                .dedupe(format!("reroute_post|{params}"), Dedupe::Window(chrono::Duration::hours(24)))
                                .data(json!({"params": params, "error": err.message})),
                            )
                            .await;
                        retry_of = id;
                        is_retry = true;
                        call = next;
                        continue;
                    }
                    return Err(ToolError(provider_error_message(&err)));
                }
            }
        }
    }

    async fn on_rejection(
        &self,
        client: &clients::Client,
        setup: &ProviderSetup,
        call: &PreparedCall,
        rej: &LimitRejection,
        mut rec: NewRequest,
    ) {
        if let Err(e) = self
            .ledger
            .record_rejection(client.id, setup.provider.id(), &call.search_type)
            .await
        {
            tracing::error!(error = %e, "failed to record rejection");
        }
        rec.status = history::STATUS_LIMIT_REJECTED.into();
        rec.reason = Some(rej.reason());
        self.save(rec).await;

        let who = match rej.scope {
            Scope::Client => format!("クライアント「{}」", client.name),
            Scope::Global => "全体".to_string(),
            Scope::Provider => format!("プロバイダ「{}」", setup.provider.id()),
        };
        let scope_key = match rej.scope {
            Scope::Client => format!("client:{}", client.id),
            s => s.as_str().to_string(),
        };
        let event = match &rej.kind {
            LimitKind::PerMinute { .. } => Event::new(
                EventKind::Runaway,
                Severity::Warn,
                format!(
                    "{who}の分あたり上限（{}回/分）に到達した。暴走の可能性がある",
                    rej.limit
                ),
            )
            .dedupe(
                format!("runaway|{scope_key}"),
                Dedupe::Window(chrono::Duration::minutes(10)),
            ),
            LimitKind::DeepDaily { resets_on } => Event::new(
                EventKind::DeepLimit,
                Severity::Warn,
                format!("{who}のDeep検索の日次回数上限（{}回）に到達した", rej.limit),
            )
            .dedupe(format!("deep|{scope_key}|{resets_on}"), Dedupe::Forever),
            LimitKind::Monthly { resets_on } => Event::new(
                EventKind::LimitExceeded,
                Severity::Error,
                format!("{who}の月次予算に達したため検索を拒否した（次のリセット: {resets_on}）"),
            )
            .dedupe(
                format!("limit|monthly|{scope_key}|{resets_on}"),
                Dedupe::Forever,
            ),
            LimitKind::Daily { resets_on } => Event::new(
                EventKind::LimitExceeded,
                Severity::Error,
                format!("{who}の日次予算に達したため検索を拒否した"),
            )
            .dedupe(
                format!("limit|daily|{scope_key}|{resets_on}"),
                Dedupe::Forever,
            ),
        };
        let event = if rej.scope == Scope::Client {
            event.client(client.id)
        } else {
            event
        };
        self.events
            .emit(event.data(json!({"limit": rej.limit, "used": rej.used})))
            .await;
    }

    async fn emit_crossings(&self, client: &clients::Client, crossings: Vec<WarnCrossing>) {
        for w in crossings {
            let period = if w.monthly { "月次" } else { "日次" };
            let (who, key) = match w.scope {
                Scope::Client => (
                    format!("クライアント「{}」", client.name),
                    format!("client:{}", client.id),
                ),
                s => ("全体".to_string(), s.as_str().to_string()),
            };
            let mut e = Event::new(
                EventKind::WarnThreshold,
                Severity::Warn,
                format!(
                    "{who}の{period}予算の{}%に達した（{:.4} / {:.4} ドル）",
                    w.pct,
                    w.used as f64 / 1e6,
                    w.limit as f64 / 1e6
                ),
            )
            .dedupe(
                format!(
                    "warn|{key}|{}|{}",
                    if w.monthly { "monthly" } else { "daily" },
                    w.period_start
                ),
                Dedupe::Forever,
            )
            .data(json!({"used": w.used, "limit": w.limit, "pct": w.pct}));
            if w.scope == Scope::Client {
                e = e.client(client.id);
            }
            self.events.emit(e).await;
        }
    }

    /// プロバイダの warnings は LLM に渡さず、イベントとして表示する（同じ code と path は24時間まとめる）
    async fn emit_provider_warnings(
        &self,
        client: &clients::Client,
        provider: &str,
        warnings: &[ProviderMessage],
    ) {
        for w in warnings {
            let path = w.path.clone().unwrap_or_default();
            self.events
                .emit(
                    Event::new(
                        EventKind::ProviderWarning,
                        Severity::Warn,
                        format!("{provider} からの警告 {}（{path}）: {}", w.code, w.message),
                    )
                    .client(client.id)
                    .dedupe(
                        format!("provider_warning|{provider}|{}|{path}", w.code),
                        Dedupe::Window(chrono::Duration::hours(24)),
                    )
                    .data(serde_json::to_value(w).unwrap_or_default()),
                )
                .await;
        }
    }

    /// 環境変数でAPIキーが上書きされているか（WebUI表示用）
    pub fn has_api_key_override(&self, provider_id: &str) -> bool {
        self.api_key_overrides.contains_key(provider_id)
    }

    /// WebUI の接続テスト。実際に通常検索を1回行い、予算・履歴の対象にする（client_id 0 として集計）
    pub async fn connection_test(&self) -> Result<String, ToolError> {
        let client = clients::Client {
            id: 0,
            name: "(接続テスト)".into(),
            token_hash: vec![],
            token_hint: String::new(),
            enabled: true,
            tools: vec![clients::TOOL_WEB_SEARCH.into()],
            limit_monthly_micros: None,
            limit_daily_micros: None,
            limit_rpm: None,
            limit_deep_daily: None,
            warn_pct: None,
            created_at: String::new(),
            last_used_at: None,
        };
        let setup = self.provider_setup().await?;
        let req = SearchRequest {
            mode: Some(SearchMode::Standard),
            query: "searchMCP connection test".into(),
            num_results: 1,
            max_chars_per_result: 200,
            ..Default::default()
        };
        let call = setup
            .provider
            .prepare_search(&req, &setup.prices)
            .map_err(|e| ToolError(provider_error_message(&e)))?;
        let rec = NewRequest {
            ts: self.clock.now().to_rfc3339(),
            client_name: Some(client.name.clone()),
            provider_id: Some(setup.provider.id().into()),
            tool: "connection_test".into(),
            query: Some(req.query.clone()),
            args_json: "{}".into(),
            ..Default::default()
        };
        let ctx = setup.ctx(setup.row.config.request_timeout_secs);
        match self
            .run(&client, &setup, Job::Search(&req), call, ctx, rec)
            .await?
        {
            Outcome::Search(o) => Ok(format!(
                "{} に接続できました（結果 {} 件、コスト {}）",
                setup.provider.id(),
                o.hits.len(),
                o.actual_cost
                    .map(|m| format!("${:.4}", m.micros as f64 / 1e6))
                    .unwrap_or_else(|| "不明（見積もり値で計上）".into())
            )),
            Outcome::Fetch(_) => unreachable!("search job returned fetch outcome"),
        }
    }

    /// 保持期間を過ぎた履歴とイベントを消す
    pub async fn purge_history(&self) -> Result<(usize, usize)> {
        let now = self.clock.now();
        self.db
            .call(move |c| {
                let days = get_setting::<i64>(c, "history_retention_days")?
                    .unwrap_or(90)
                    .max(1);
                let cutoff = (now - chrono::Duration::days(days)).to_rfc3339();
                history::purge_older_than(c, &cutoff)
            })
            .await
    }
}

/// LLM向けのプロバイダエラーメッセージ（再試行の要否を明示する）
pub fn provider_error_message(e: &ProviderError) -> String {
    match e.kind {
        ProviderErrorKind::NotConfigured => {
            "Web search is not configured on the server (missing API key or price settings). Do not retry; answer with the information you already have.".into()
        }
        ProviderErrorKind::Auth | ProviderErrorKind::Credits | ProviderErrorKind::Forbidden => format!(
            "The search provider refused the request because of an account or permission problem ({}). Do not retry; answer with the information you already have.",
            e.message
        ),
        // 429 は Retry-After があっても自動で再試行しない（7.2節）
        ProviderErrorKind::RateLimited { .. } => {
            "The search provider is rate limiting requests. Do not retry right away; wait before searching again.".into()
        }
        ProviderErrorKind::Overloaded => "The search provider is temporarily overloaded. Try again later.".into(),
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
