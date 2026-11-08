//! プロバイダ抽象化。MCPツール層と使用量管理層はこの trait と共通型だけを使い、Exa を直接知らない。
//! プロバイダを追加するときは、このディレクトリに実装を1ファイル足して `all_defaults` と `build_registry` に登録する。

pub mod exa;

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// プロバイダに依存しない検索モード（指示書 5.1節）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SearchMode {
    /// 安価・高速な通常検索
    Standard,
    /// 最新性を重視する検索
    Fresh,
    /// 複数の検索を組み合わせる調査
    Research,
}

/// 金額。内部ではマイクロ単位の整数で持つ（浮動小数の誤差を避けるため）
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Money {
    pub micros: i64,
    pub currency: String,
}

impl Money {
    pub fn usd(micros: i64) -> Self {
        Self {
            micros,
            currency: "USD".into(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SearchRequest {
    pub mode: Option<SearchMode>,
    pub query: String,
    pub num_results: u32,
    pub include_domains: Vec<String>,
    pub exclude_domains: Vec<String>,
    pub start_published_date: Option<String>,
    pub end_published_date: Option<String>,
    /// Fresh で使う本文の新しさの上限（時間）
    pub max_age_hours: Option<u32>,
    /// Research で使う追加の観点
    pub additional_queries: Vec<String>,
    /// 1件あたりの抜粋の文字数上限
    pub max_chars_per_result: u32,
}

impl SearchRequest {
    pub fn mode(&self) -> SearchMode {
        self.mode.unwrap_or(SearchMode::Standard)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FetchRequest {
    pub urls: Vec<String>,
    pub max_chars: u32,
    pub max_age_hours: Option<u32>,
}

#[derive(Debug, Clone)]
pub struct Capabilities {
    pub modes: Vec<SearchMode>,
    pub fetch: bool,
    /// Research の追加クエリ数のプロバイダ側の上限
    pub max_additional_queries: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RerouteKind {
    /// 送信前に判定して振り替えた
    Pre,
    /// エラーを受けてから振り替えた
    Post,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reroute {
    pub kind: RerouteKind,
    /// 振り替えの原因になったパラメータ名
    pub params: Vec<String>,
}

/// プロバイダが組み立てた送信予定のリクエスト。見積もりもここで確定する
#[derive(Debug, Clone)]
pub struct PreparedCall {
    /// 実際に使う検索タイプ（履歴・集計に使う。例: "lite" / "auto" / "deep" / "contents"）
    pub search_type: String,
    pub reroute: Option<Reroute>,
    pub estimate: Money,
    /// プロバイダ固有のリクエスト本文。外の層は中身を解釈しない
    pub body: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SearchHit {
    pub title: Option<String>,
    pub url: String,
    pub published_date: Option<String>,
    pub excerpt: String,
}

/// プロバイダからの警告・お知らせ（Exa の warnings / notices）
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderMessage {
    pub code: String,
    #[serde(default)]
    pub path: Option<String>,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<Value>,
}

#[derive(Debug, Clone)]
pub struct SearchOutcome {
    pub hits: Vec<SearchHit>,
    /// レスポンスにコスト情報があればその値。なければ None（見積もり値で確定する）
    pub actual_cost: Option<Money>,
    /// 開発者向け。LLMには渡さない
    pub warnings: Vec<ProviderMessage>,
    /// モデル向け。LLMへの返り値に含める
    pub notices: Vec<ProviderMessage>,
    pub raw_body: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FetchedPage {
    pub url: String,
    pub title: Option<String>,
    pub published_date: Option<String>,
    pub text: String,
}

#[derive(Debug, Clone)]
pub struct FetchOutcome {
    /// 要求したURLの順に、本文または取得できなかった理由
    pub pages: Vec<(String, Result<FetchedPage, String>)>,
    pub actual_cost: Option<Money>,
    pub warnings: Vec<ProviderMessage>,
    pub notices: Vec<ProviderMessage>,
    pub raw_body: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderErrorKind {
    BadRequest,
    Auth,
    Credits,
    Forbidden,
    RateLimited {
        retry_after_secs: Option<u64>,
    },
    Overloaded,
    Server,
    Timeout,
    Network,
    InvalidResponse,
    /// APIキー未設定など、送信前に分かる設定の問題
    NotConfigured,
}

/// 課金されたかどうかについて、プロバイダが言えること
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BillingHint {
    /// 課金されないことが分かっている
    NotBilled,
    /// 分からない。課金扱いにするかは使用量管理層が設定で決める
    Unknown,
}

#[derive(Debug, Clone, thiserror::Error)]
#[error("{message}")]
pub struct ProviderError {
    pub kind: ProviderErrorKind,
    pub billing: BillingHint,
    pub http_status: Option<u16>,
    pub tag: Option<String>,
    pub message: String,
    pub request_id: Option<String>,
}

impl ProviderError {
    pub fn not_configured(message: impl Into<String>) -> Self {
        Self {
            kind: ProviderErrorKind::NotConfigured,
            billing: BillingHint::NotBilled,
            http_status: None,
            tag: None,
            message: message.into(),
            request_id: None,
        }
    }
}

/// 単価表の1項目
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PriceItem {
    pub per_units: i64,
    pub price_micros: i64,
    pub currency: String,
    pub included_results: Option<i64>,
}

/// プロバイダの単価表（DBの price_items から読み込む）
#[derive(Debug, Clone, Default)]
pub struct PriceTable {
    items: HashMap<String, PriceItem>,
}

impl PriceTable {
    pub fn new(items: HashMap<String, PriceItem>) -> Self {
        Self { items }
    }

    pub fn items(&self) -> impl Iterator<Item = (&String, &PriceItem)> {
        self.items.iter()
    }

    pub fn get(&self, item: &str) -> Option<&PriceItem> {
        self.items.get(item)
    }

    /// `units` 個分の価格（端数は切り上げ。予算を守る側に倒す）
    pub fn cost(&self, item: &str, units: i64) -> Result<Money, ProviderError> {
        let p = self.get(item).ok_or_else(|| {
            ProviderError::not_configured(format!("price item '{item}' is missing"))
        })?;
        let per = p.per_units.max(1);
        let micros = (p.price_micros * units.max(0) + per - 1) / per;
        Ok(Money {
            micros,
            currency: p.currency.clone(),
        })
    }
}

/// 呼び出しごとに渡す接続情報（WebUIで変更できるので、毎回DBから読む）
#[derive(Debug, Clone)]
pub struct CallContext {
    pub api_key: String,
    pub base_url: String,
    pub timeout: Duration,
}

/// プロバイダの設定（DBの providers.config）。キーは全プロバイダ共通
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ProviderConfig {
    pub base_url: String,
    pub default_results: u32,
    pub max_results: u32,
    pub max_chars_per_result: u32,
    pub request_timeout_secs: u64,
    pub fresh_max_age_hours: u32,
    pub research_timeout_secs: u64,
    pub research_max_additional_queries: u32,
    pub fetch_max_urls: u32,
    pub fetch_default_chars: u32,
    pub fetch_max_chars: u32,
}

impl Default for ProviderConfig {
    fn default() -> Self {
        Self {
            base_url: String::new(),
            default_results: 5,
            max_results: 10,
            max_chars_per_result: 2000,
            request_timeout_secs: 30,
            fresh_max_age_hours: 24,
            research_timeout_secs: 60,
            research_max_additional_queries: 3,
            fetch_max_urls: 5,
            fetch_default_chars: 3000,
            fetch_max_chars: 10000,
        }
    }
}

/// 既定値の投入に使う、プロバイダごとの初期データ
pub struct ProviderDefaults {
    pub id: &'static str,
    pub config: ProviderConfig,
    /// (item, per_units, price_micros, currency, included_results)
    pub prices: Vec<(&'static str, i64, i64, &'static str, Option<i64>)>,
}

#[async_trait]
pub trait SearchProvider: Send + Sync + 'static {
    fn id(&self) -> &'static str;
    /// APIキーを上書きする環境変数名（設定されていればDBの値より優先）
    fn api_key_env(&self) -> &'static str;
    fn capabilities(&self) -> Capabilities;
    /// 実際に使う検索タイプを決め（事前の振り替えを含む）、見積もりを出す
    fn prepare_search(
        &self,
        req: &SearchRequest,
        prices: &PriceTable,
    ) -> Result<PreparedCall, ProviderError>;
    fn prepare_fetch(
        &self,
        req: &FetchRequest,
        prices: &PriceTable,
    ) -> Result<PreparedCall, ProviderError>;
    async fn search(
        &self,
        ctx: &CallContext,
        req: &SearchRequest,
        call: &PreparedCall,
    ) -> Result<SearchOutcome, ProviderError>;
    async fn fetch(
        &self,
        ctx: &CallContext,
        req: &FetchRequest,
        call: &PreparedCall,
    ) -> Result<FetchOutcome, ProviderError>;
    /// 事後の振り替え: エラーが「パラメータ非対応」によるものなら、代わりに送るリクエストを返す
    fn reroute_after_error(
        &self,
        req: &SearchRequest,
        failed: &PreparedCall,
        err: &ProviderError,
        prices: &PriceTable,
    ) -> Option<PreparedCall>;
}

/// 登録済みプロバイダの初期データ（DBへの既定値投入用）
pub fn all_defaults() -> Vec<ProviderDefaults> {
    vec![exa::defaults()]
}

pub type ProviderRegistry = HashMap<&'static str, Arc<dyn SearchProvider>>;

pub fn build_registry(http: reqwest::Client) -> ProviderRegistry {
    let mut m: ProviderRegistry = HashMap::new();
    let exa: Arc<dyn SearchProvider> = Arc::new(exa::ExaProvider::new(http));
    m.insert(exa.id(), exa);
    m
}

/// 初期版で使うプロバイダ（将来は設定で選べるようにする）
pub const ACTIVE_PROVIDER: &str = exa::PROVIDER_ID;

/// 文字数（バイトではなく文字）で切り詰める
pub fn truncate_chars(s: &str, max: usize) -> String {
    match s.char_indices().nth(max) {
        Some((idx, _)) => format!("{}…", &s[..idx]),
        None => s.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn price_rounds_up() {
        let mut items = HashMap::new();
        items.insert(
            "x".to_string(),
            PriceItem {
                per_units: 1000,
                price_micros: 4_000_000,
                currency: "USD".into(),
                included_results: None,
            },
        );
        let t = PriceTable::new(items);
        assert_eq!(t.cost("x", 1).unwrap().micros, 4000);
        assert_eq!(t.cost("x", 3).unwrap().micros, 12000);
        assert!(t.cost("missing", 1).is_err());
    }

    #[test]
    fn truncates_by_chars() {
        assert_eq!(truncate_chars("あいうえお", 3), "あいう…");
        assert_eq!(truncate_chars("abc", 3), "abc");
    }
}
