//! Exa 実装。Exa 固有の知識（API形式、検索タイプ、lite の対応パラメータ、エラー判定、単価の既定値）はこのファイルに閉じ込める。

use std::collections::BTreeSet;
use std::time::Instant;

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::{
    BillingHint, CallContext, Capabilities, FetchOutcome, FetchRequest, FetchedPage, Money,
    PreparedCall, PriceTable, ProviderConfig, ProviderDefaults, ProviderError, ProviderErrorKind,
    ProviderMessage, Reroute, RerouteKind, SearchHit, SearchMode, SearchOutcome, SearchProvider,
    SearchRequest, truncate_chars,
};

pub const PROVIDER_ID: &str = "exa";
pub const DEFAULT_BASE_URL: &str = "https://api.exa.ai";

/// 検索タイプ。送るのはこの3つだけ（旧仕様の fast / instant / deep-reasoning、deep-lite は使わない）
pub const TYPE_LITE: &str = "lite";
pub const TYPE_AUTO: &str = "auto";
pub const TYPE_DEEP: &str = "deep";
pub const TYPE_CONTENTS: &str = "contents";

/// `type: "lite"` が受け付けるパラメータ（指示書 5.4節、公式 Search API リファレンス 2026-12-26 確認）。
/// トップレベルはキー名、`contents` 配下は `contents.<key>` で表す。
/// この一覧にないパラメータを1つでも含むリクエストは、送信前に auto へ振り替える。
pub const LITE_ALLOWED_PARAMS: &[&str] = &[
    "type",
    "query",
    "objective",
    "userIdentifier",
    "metadata",
    "category",
    "numResults",
    "contents",
    "contents.highlights",
    "contents.text",
    "contents.snapshotAsOf",
    "userLocation",
    "includeDomains",
    "excludeDomains",
    "startPublishedDate",
    "endPublishedDate",
    "moderation",
    "compliance",
    "decisions",
];

/// Exa の maxAgeHours の上限
pub const MAX_AGE_HOURS_LIMIT: u32 = 720;
/// additionalQueries の Exa 側の上限
pub const ADDITIONAL_QUERIES_LIMIT: usize = 10;

pub fn defaults() -> ProviderDefaults {
    ProviderDefaults {
        id: PROVIDER_ID,
        config: ProviderConfig {
            base_url: DEFAULT_BASE_URL.into(),
            ..ProviderConfig::default()
        },
        // 2026-11-08 時点の公式料金（1,000単位あたり）
        prices: vec![
            ("search_lite", 1000, 4_000_000, "USD", Some(10)),
            ("search_auto", 1000, 7_000_000, "USD", Some(10)),
            ("search_deep", 1000, 12_000_000, "USD", Some(10)),
            ("extra_result", 1000, 1_000_000, "USD", None),
            ("summary", 1000, 1_000_000, "USD", None),
            ("contents_page", 1000, 1_000_000, "USD", None),
        ],
    }
}

pub struct ExaProvider {
    http: reqwest::Client,
}

impl ExaProvider {
    pub fn new(http: reqwest::Client) -> Self {
        Self { http }
    }

    fn search_body(req: &SearchRequest, search_type: &str) -> Value {
        let mut body = Map::new();
        body.insert("query".into(), json!(req.query));
        body.insert("type".into(), json!(search_type));
        body.insert("numResults".into(), json!(req.num_results));
        if !req.include_domains.is_empty() {
            body.insert("includeDomains".into(), json!(req.include_domains));
        }
        if !req.exclude_domains.is_empty() {
            body.insert("excludeDomains".into(), json!(req.exclude_domains));
        }
        if let Some(d) = &req.start_published_date {
            body.insert("startPublishedDate".into(), json!(d));
        }
        if let Some(d) = &req.end_published_date {
            body.insert("endPublishedDate".into(), json!(d));
        }
        let max_chars = req.max_chars_per_result.max(1);
        let mut contents = Map::new();
        // ハイライトの長さは maxCharacters で指定する（numSentences / highlightsPerUrl は使わない）
        contents.insert("highlights".into(), json!({ "maxCharacters": max_chars }));
        contents.insert("text".into(), json!({ "maxCharacters": max_chars }));
        // 本文の新しさは maxAgeHours で指定する（livecrawl は使わない）。
        // lite は受け付けないので、Standard で指定された場合は事前の振り替えで auto になる
        if let Some(h) = req.max_age_hours {
            contents.insert("maxAgeHours".into(), json!(h.min(MAX_AGE_HOURS_LIMIT)));
        }
        body.insert("contents".into(), Value::Object(contents));
        if req.mode() == SearchMode::Research && !req.additional_queries.is_empty() {
            let q: Vec<&String> = req
                .additional_queries
                .iter()
                .take(ADDITIONAL_QUERIES_LIMIT)
                .collect();
            body.insert("additionalQueries".into(), json!(q));
        }
        Value::Object(body)
    }

    fn estimate_search(
        search_type: &str,
        num_results: u32,
        prices: &PriceTable,
    ) -> Result<Money, ProviderError> {
        let item = format!("search_{search_type}");
        let mut m = prices.cost(&item, 1)?;
        let included = prices
            .get(&item)
            .and_then(|p| p.included_results)
            .unwrap_or(10);
        let extra = i64::from(num_results) - included;
        if extra > 0 {
            m.micros += prices.cost("extra_result", extra)?.micros;
        }
        Ok(m)
    }

    fn build_search_call(
        req: &SearchRequest,
        search_type: &str,
        reroute: Option<Reroute>,
        prices: &PriceTable,
    ) -> Result<PreparedCall, ProviderError> {
        Ok(PreparedCall {
            search_type: search_type.into(),
            reroute,
            estimate: Self::estimate_search(search_type, req.num_results, prices)?,
            body: Self::search_body(req, search_type),
        })
    }

    async fn post(
        &self,
        ctx: &CallContext,
        path: &str,
        body: &Value,
    ) -> Result<String, ProviderError> {
        if ctx.api_key.is_empty() {
            return Err(ProviderError::not_configured(
                "Exa API key is not configured",
            ));
        }
        let url = format!("{}{}", ctx.base_url.trim_end_matches('/'), path);
        let started = Instant::now();
        let res = self
            .http
            .post(&url)
            .header("x-api-key", &ctx.api_key)
            .timeout(ctx.timeout)
            .json(body)
            .send()
            .await
            .map_err(transport_error)?;
        let status = res.status();
        let retry_after = res
            .headers()
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.trim().parse::<u64>().ok());
        let text = res.text().await.map_err(transport_error)?;
        tracing::debug!(
            path,
            status = status.as_u16(),
            elapsed_ms = started.elapsed().as_millis() as u64,
            "exa response"
        );
        if status.is_success() {
            Ok(text)
        } else {
            Err(http_error(status.as_u16(), retry_after, &text))
        }
    }
}

/// 送信・受信時のエラー。接続できなかった場合は Exa に届いていないので課金されない
fn transport_error(e: reqwest::Error) -> ProviderError {
    let (kind, billing) = if e.is_timeout() {
        (ProviderErrorKind::Timeout, BillingHint::Unknown)
    } else if e.is_connect() {
        (ProviderErrorKind::Network, BillingHint::NotBilled)
    } else {
        (ProviderErrorKind::Network, BillingHint::Unknown)
    };
    ProviderError {
        kind,
        billing,
        http_status: None,
        tag: None,
        message: format!("request to Exa failed: {}", without_url(&e)),
        request_id: None,
    }
}

/// reqwest のエラーメッセージからURLを除く（ログに余計な情報を残さないため）
fn without_url(e: &reqwest::Error) -> String {
    let mut s = e.to_string();
    if let Some(u) = e.url() {
        s = s.replace(u.as_str(), "<url>");
    }
    s
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct ExaErrorBody {
    request_id: Option<String>,
    error: Option<String>,
    tag: Option<String>,
}

/// HTTP ステータスで先に分岐し、tag は補足情報として扱う（公式 Error Codes の推奨）
fn http_error(status: u16, retry_after: Option<u64>, body: &str) -> ProviderError {
    let parsed: ExaErrorBody = serde_json::from_str(body).unwrap_or_default();
    let (kind, billing) = match status {
        400 => (ProviderErrorKind::BadRequest, BillingHint::Unknown),
        401 => (ProviderErrorKind::Auth, BillingHint::NotBilled),
        402 => (ProviderErrorKind::Credits, BillingHint::NotBilled),
        403 => (ProviderErrorKind::Forbidden, BillingHint::Unknown),
        429 => (
            ProviderErrorKind::RateLimited {
                retry_after_secs: retry_after,
            },
            BillingHint::NotBilled,
        ),
        // 公式に「処理されず課金されない」と明記
        503 => (ProviderErrorKind::Overloaded, BillingHint::NotBilled),
        500..=599 => (ProviderErrorKind::Server, BillingHint::Unknown),
        _ => (ProviderErrorKind::BadRequest, BillingHint::Unknown),
    };
    let message = parsed
        .error
        .clone()
        .unwrap_or_else(|| truncate_chars(body.trim(), 300));
    ProviderError {
        kind,
        billing,
        http_status: Some(status),
        tag: parsed.tag,
        message,
        request_id: parsed.request_id,
    }
}

/// リクエスト本文に含まれるパラメータのパス（トップレベルと contents 配下）
fn param_paths(body: &Value) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(obj) = body.as_object() {
        for (k, v) in obj {
            out.push(k.clone());
            if k == "contents"
                && let Some(c) = v.as_object()
            {
                out.extend(c.keys().map(|ck| format!("contents.{ck}")));
            }
        }
    }
    out
}

/// lite が受け付けないパラメータの一覧
pub fn lite_unsupported_params(body: &Value) -> Vec<String> {
    param_paths(body)
        .into_iter()
        .filter(|p| !LITE_ALLOWED_PARAMS.contains(&p.as_str()))
        .collect()
}

/// 400 が「lite がパラメータに対応していない」ことによるものかを判定し、原因のパラメータ名を返す。
/// 専用の tag はないため、tag とメッセージの文言から判断する（公式に判別方法の記載がないため、保守的に判定する）
fn lite_param_rejection(err: &ProviderError, body: &Value) -> Option<Vec<String>> {
    if err.http_status != Some(400) {
        return None;
    }
    if let Some(tag) = &err.tag
        && tag != "INVALID_REQUEST"
        && tag != "INVALID_REQUEST_BODY"
    {
        return None;
    }
    let msg = err.message.to_lowercase();
    if !msg.contains("lite") {
        return None;
    }
    let unsupported_phrase = [
        "not supported",
        "unsupported",
        "not allowed",
        "does not support",
        "not available",
        "cannot be used",
    ]
    .iter()
    .any(|p| msg.contains(p));
    if !unsupported_phrase {
        return None;
    }
    let mut named: BTreeSet<String> = BTreeSet::new();
    for path in param_paths(body) {
        let leaf = path.rsplit('.').next().unwrap_or(&path).to_lowercase();
        if leaf != "type" && leaf != "query" && msg.contains(&leaf) {
            named.insert(path);
        }
    }
    if named.is_empty() {
        named.insert("unknown".into());
    }
    Some(named.into_iter().collect())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExaResult {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    published_date: Option<String>,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    highlights: Option<Vec<String>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExaCost {
    total: Option<f64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExaStatusError {
    tag: Option<String>,
    http_status_code: Option<u16>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExaStatus {
    id: String,
    status: String,
    #[serde(default)]
    error: Option<ExaStatusError>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExaResponse {
    #[serde(default)]
    results: Vec<ExaResult>,
    #[serde(default)]
    cost_dollars: Option<ExaCost>,
    #[serde(default)]
    warnings: Vec<ProviderMessage>,
    #[serde(default)]
    notices: Vec<ProviderMessage>,
    #[serde(default)]
    statuses: Vec<ExaStatus>,
}

fn parse_response(text: &str) -> Result<ExaResponse, ProviderError> {
    serde_json::from_str(text).map_err(|e| ProviderError {
        kind: ProviderErrorKind::InvalidResponse,
        // 200 が返っているので処理はされている
        billing: BillingHint::Unknown,
        http_status: Some(200),
        tag: None,
        message: format!("could not parse Exa response: {e}"),
        request_id: None,
    })
}

fn cost_to_money(c: &Option<ExaCost>) -> Option<Money> {
    c.as_ref()
        .and_then(|c| c.total)
        .filter(|t| t.is_finite() && *t >= 0.0)
        .map(|t| Money::usd((t * 1_000_000.0).round() as i64))
}

fn non_empty(s: Option<String>) -> Option<String> {
    s.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

#[async_trait]
impl SearchProvider for ExaProvider {
    fn id(&self) -> &'static str {
        PROVIDER_ID
    }

    fn api_key_env(&self) -> &'static str {
        "EXA_API_KEY"
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            modes: vec![
                SearchMode::Standard,
                SearchMode::Fresh,
                SearchMode::Research,
            ],
            fetch: true,
            max_additional_queries: ADDITIONAL_QUERIES_LIMIT as u32,
        }
    }

    fn prepare_search(
        &self,
        req: &SearchRequest,
        prices: &PriceTable,
    ) -> Result<PreparedCall, ProviderError> {
        match req.mode() {
            SearchMode::Standard => {
                // 事前の振り替え: lite が受け付けないパラメータを含むなら最初から auto で送る
                let unsupported = lite_unsupported_params(&Self::search_body(req, TYPE_LITE));
                if unsupported.is_empty() {
                    Self::build_search_call(req, TYPE_LITE, None, prices)
                } else {
                    let reroute = Reroute {
                        kind: RerouteKind::Pre,
                        params: unsupported,
                    };
                    Self::build_search_call(req, TYPE_AUTO, Some(reroute), prices)
                }
            }
            SearchMode::Fresh => Self::build_search_call(req, TYPE_AUTO, None, prices),
            SearchMode::Research => Self::build_search_call(req, TYPE_DEEP, None, prices),
        }
    }

    fn prepare_fetch(
        &self,
        req: &FetchRequest,
        prices: &PriceTable,
    ) -> Result<PreparedCall, ProviderError> {
        let mut body = Map::new();
        body.insert("urls".into(), json!(req.urls));
        body.insert(
            "text".into(),
            json!({ "maxCharacters": req.max_chars.max(1) }),
        );
        if let Some(h) = req.max_age_hours {
            body.insert("maxAgeHours".into(), json!(h.min(MAX_AGE_HOURS_LIMIT)));
        }
        // Contents はページ × コンテンツ種別（ここでは text の1種別）で課金される
        let estimate = prices.cost("contents_page", req.urls.len() as i64)?;
        Ok(PreparedCall {
            search_type: TYPE_CONTENTS.into(),
            reroute: None,
            estimate,
            body: Value::Object(body),
        })
    }

    async fn search(
        &self,
        ctx: &CallContext,
        req: &SearchRequest,
        call: &PreparedCall,
    ) -> Result<SearchOutcome, ProviderError> {
        let text = self.post(ctx, "/search", &call.body).await?;
        let parsed = parse_response(&text)?;
        let max = req.max_chars_per_result.max(1) as usize;
        let hits = parsed
            .results
            .into_iter()
            .filter_map(|r| {
                let url = r.url.or(r.id)?;
                let highlights = r
                    .highlights
                    .unwrap_or_default()
                    .into_iter()
                    .map(|h| h.trim().to_string())
                    .filter(|h| !h.is_empty())
                    .collect::<Vec<_>>();
                let excerpt = if highlights.is_empty() {
                    r.text.unwrap_or_default().trim().to_string()
                } else {
                    highlights.join("\n…\n")
                };
                Some(SearchHit {
                    title: non_empty(r.title),
                    url,
                    published_date: non_empty(r.published_date),
                    excerpt: truncate_chars(&excerpt, max),
                })
            })
            .collect();
        Ok(SearchOutcome {
            hits,
            actual_cost: cost_to_money(&parsed.cost_dollars),
            warnings: parsed.warnings,
            notices: parsed.notices,
            raw_body: text,
        })
    }

    async fn fetch(
        &self,
        ctx: &CallContext,
        req: &FetchRequest,
        call: &PreparedCall,
    ) -> Result<FetchOutcome, ProviderError> {
        let text = self.post(ctx, "/contents", &call.body).await?;
        let parsed = parse_response(&text)?;
        let max = req.max_chars.max(1) as usize;
        let mut results = parsed.results;
        let pages = req
            .urls
            .iter()
            .map(|u| {
                let status = parsed.statuses.iter().find(|s| &s.id == u);
                if let Some(s) = status
                    && s.status != "success"
                {
                    let reason = match &s.error {
                        Some(ExaStatusError {
                            tag: Some(t),
                            http_status_code: Some(c),
                        }) => format!("{t} (HTTP {c})"),
                        Some(ExaStatusError { tag: Some(t), .. }) => t.clone(),
                        Some(ExaStatusError {
                            http_status_code: Some(c),
                            ..
                        }) => format!("HTTP {c}"),
                        _ => "fetch failed".to_string(),
                    };
                    return (u.clone(), Err(reason));
                }
                let pos = results.iter().position(|r| {
                    r.url.as_deref() == Some(u.as_str()) || r.id.as_deref() == Some(u.as_str())
                });
                match pos.map(|i| results.swap_remove(i)) {
                    Some(r) => (
                        u.clone(),
                        Ok(FetchedPage {
                            url: r.url.unwrap_or_else(|| u.clone()),
                            title: non_empty(r.title),
                            published_date: non_empty(r.published_date),
                            text: truncate_chars(r.text.unwrap_or_default().trim(), max),
                        }),
                    ),
                    None => (u.clone(), Err("no content returned".to_string())),
                }
            })
            .collect();
        Ok(FetchOutcome {
            pages,
            actual_cost: cost_to_money(&parsed.cost_dollars),
            warnings: parsed.warnings,
            notices: parsed.notices,
            raw_body: text,
        })
    }

    fn reroute_after_error(
        &self,
        req: &SearchRequest,
        failed: &PreparedCall,
        err: &ProviderError,
        prices: &PriceTable,
    ) -> Option<PreparedCall> {
        if failed.search_type != TYPE_LITE {
            return None;
        }
        let params = lite_param_rejection(err, &failed.body)?;
        let reroute = Reroute {
            kind: RerouteKind::Post,
            params,
        };
        Self::build_search_call(req, TYPE_AUTO, Some(reroute), prices).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn prices() -> PriceTable {
        let mut m = HashMap::new();
        for (item, per, price, cur, inc) in defaults().prices {
            m.insert(
                item.to_string(),
                super::super::PriceItem {
                    per_units: per,
                    price_micros: price,
                    currency: cur.into(),
                    included_results: inc,
                },
            );
        }
        PriceTable::new(m)
    }

    fn req(mode: SearchMode) -> SearchRequest {
        SearchRequest {
            mode: Some(mode),
            query: "rust".into(),
            num_results: 5,
            max_chars_per_result: 2000,
            max_age_hours: Some(24),
            additional_queries: vec!["a".into()],
            ..Default::default()
        }
    }

    #[test]
    fn standard_with_lite_unsupported_param_is_prerouted_to_auto() {
        let p = ExaProvider::new(reqwest::Client::new());
        let r = req(SearchMode::Standard); // max_age_hours = Some(24)
        let call = p.prepare_search(&r, &prices()).unwrap();
        assert_eq!(call.search_type, "auto");
        assert_eq!(
            call.reroute,
            Some(Reroute {
                kind: RerouteKind::Pre,
                params: vec!["contents.maxAgeHours".into()]
            })
        );
        // 見積もりは実際に使う auto の単価
        assert_eq!(call.estimate.micros, 7000);
        assert_eq!(call.body["type"], "auto");
    }

    #[test]
    fn standard_uses_lite_and_body_is_lite_compatible() {
        let p = ExaProvider::new(reqwest::Client::new());
        let mut r = req(SearchMode::Standard);
        r.max_age_hours = None;
        r.include_domains = vec!["docs.rs".into()];
        r.start_published_date = Some("2026-01-01".into());
        let call = p.prepare_search(&r, &prices()).unwrap();
        assert_eq!(call.search_type, "lite");
        assert!(call.reroute.is_none());
        assert_eq!(call.estimate.micros, 4000);
        assert!(lite_unsupported_params(&call.body).is_empty());
        // Standard では Fresh / Research 用のパラメータは送らない
        assert!(call.body["contents"].get("maxAgeHours").is_none());
        assert!(call.body.get("additionalQueries").is_none());
    }

    #[test]
    fn fresh_uses_auto_with_max_age() {
        let p = ExaProvider::new(reqwest::Client::new());
        let call = p
            .prepare_search(&req(SearchMode::Fresh), &prices())
            .unwrap();
        assert_eq!(call.search_type, "auto");
        assert_eq!(call.body["contents"]["maxAgeHours"], 24);
        assert_eq!(call.estimate.micros, 7000);
    }

    #[test]
    fn research_uses_deep_with_additional_queries() {
        let p = ExaProvider::new(reqwest::Client::new());
        let call = p
            .prepare_search(&req(SearchMode::Research), &prices())
            .unwrap();
        assert_eq!(call.search_type, "deep");
        assert_eq!(call.body["additionalQueries"], json!(["a"]));
        assert_eq!(call.estimate.micros, 12000);
    }

    #[test]
    fn extra_results_are_charged() {
        let mut r = req(SearchMode::Standard);
        r.max_age_hours = None;
        r.num_results = 15;
        let call = ExaProvider::new(reqwest::Client::new())
            .prepare_search(&r, &prices())
            .unwrap();
        assert_eq!(call.estimate.micros, 4000 + 5 * 1000);
    }

    #[test]
    fn unsupported_param_detection() {
        let body = json!({"type":"lite","query":"q","contents":{"text":true,"maxAgeHours":1},"outputSchema":{}});
        let mut u = lite_unsupported_params(&body);
        u.sort();
        assert_eq!(u, vec!["contents.maxAgeHours", "outputSchema"]);
    }

    fn err400(tag: Option<&str>, msg: &str) -> ProviderError {
        ProviderError {
            kind: ProviderErrorKind::BadRequest,
            billing: BillingHint::Unknown,
            http_status: Some(400),
            tag: tag.map(Into::into),
            message: msg.into(),
            request_id: None,
        }
    }

    #[test]
    fn lite_rejection_is_recognized_conservatively() {
        let body = json!({"type":"lite","query":"q","numResults":5,"includeDomains":["a.com"]});
        assert_eq!(
            lite_param_rejection(
                &err400(
                    Some("INVALID_REQUEST"),
                    "Parameter includeDomains is not supported for type lite"
                ),
                &body
            ),
            Some(vec!["includeDomains".to_string()])
        );
        // カテゴリとフィルタの組み合わせなど、パラメータ非対応以外の400は振り替えない
        assert_eq!(
            lite_param_rejection(
                &err400(
                    Some("INVALID_REQUEST"),
                    "startPublishedDate is not supported with category company"
                ),
                &body
            ),
            None
        );
        assert_eq!(
            lite_param_rejection(
                &err400(Some("PROHIBITED_CONTENT"), "lite not supported"),
                &body
            ),
            None
        );
    }

    #[test]
    fn http_error_mapping() {
        let e = http_error(
            503,
            None,
            r#"{"requestId":"r","error":"busy","tag":"SERVICE_OVERLOADED"}"#,
        );
        assert_eq!(e.kind, ProviderErrorKind::Overloaded);
        assert_eq!(e.billing, BillingHint::NotBilled);
        assert_eq!(e.tag.as_deref(), Some("SERVICE_OVERLOADED"));
        let e = http_error(429, Some(3), "{}");
        assert_eq!(
            e.kind,
            ProviderErrorKind::RateLimited {
                retry_after_secs: Some(3)
            }
        );
        assert_eq!(http_error(400, None, "x").billing, BillingHint::Unknown);
        assert_eq!(http_error(402, None, "x").billing, BillingHint::NotBilled);
    }
}
