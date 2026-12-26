# searchMCP 設計書（段階1: 調査と設計の確定）

作成日: 2026-11-08 / 更新日: 2026-12-26 / 対象: 指示書 第2.2版

## 1. 3章の再確認結果

確認日 2026-11-08。参照: exa.ai/docs（reference/search, reference/get-contents, admin/error-codes, admin/billing, admin/pricing）、exa.ai/pricing、crates.io。

### 1.1 指示書どおりだった項目

- `lite` が受け付けるパラメータは5.4節の一覧と完全に一致（`query`, `objective`, `userIdentifier`, `metadata`, `category`, `numResults`, `contents.highlights`, `contents.text`, `contents.snapshotAsOf`, `userLocation`, `include/excludeDomains`, `start/endPublishedDate`, `moderation`, `compliance`, `decisions`）。`decisions` は2026-12-02に追加（1.5節）。一覧外のパラメータを含むリクエストは拒否される
- `additionalQueries` は1〜10件で、deep系の検索タイプでのみ有効
- `warnings` は `code` / `path` / `message`、`notices` はそれに任意の `details` が加わる。前者はモデルに渡さず、後者は渡す（公式の推奨どおり）
- `costDollars`: `total` と、`search` / `summary` / `contents` の内訳。検索タイプによっては `total` しか返らない
- エラーの本文は `requestId` / `error` / `tag`。tag の種類は今後も増えうるため、ステータスで分岐する
- 課金について明記されているのは「503 は課金されない」の1件だけ。そのほかのエラーは記載なし
- `company` / `people` カテゴリでは公開日の絞り込みが使えない。`people` カテゴリでは `excludeDomains` も使えない
- 非推奨・廃止パラメータ（`livecrawl`, `numSentences`, `highlightsPerUrl`, `startCrawlDate`/`endCrawlDate`）
- 単価: lite $4、auto $7、deep $12（いずれも1,000リクエストあたり、10件まで）。11件目以降は1,000件あたり $1、要約は1,000ページあたり $1、Contents は1,000ページあたり $1（コンテンツ種別ごと）
- 無料枠: 毎月 $10（繰り越しなし）。ほかにオンボーディング完了時に一度だけ $10 のボーナス（失効しない）

### 1.2 指示書と異なっていた項目（実態に合わせる）

| 項目 | 指示書 | 実態 | 対応 |
|---|---|---|---|
| deep の所要時間 | 4〜12秒 | 3〜12秒（2026-12-26 料金ページ） | 既定タイムアウト60秒のままで問題なし |
| レート制限 | 無料枠は10QPS、従量課金は最大25QPS | プラン別・チーム単位。`/search` は Starter 10 / Developer 25 / Growth 50 QPS、**deep系は 5 / 12 / 25 QPS**、`/contents` は100QPS（2026-12-26 確認） | 実装への影響なし（429は解放扱い） |
| `maxAgeHours` の範囲 | 記載なし | -1〜720（0は常に取得し直し、-1は常にキャッシュ） | ツール引数を0〜720に制限する |
| `deep-lite` | 使わない | 存在する（$12、約4秒） | 指示書どおり使わない |
| `/contents` の `statuses` | URLごと | `id` / `status`（`success` か `error`）/ `source`（`cached` か `crawled`）/ `error{tag, httpStatusCode}` | URLごとの理由として tag を返す |
| `lite` の要約 | 対象に含む | lite は要約に対応しない | 要約は使わないので影響なし |
| `type` の値 | — | 列挙は今後も増えうる。旧仕様の値はまだ受け付けている | 送る値は `lite` / `auto` / `deep` に限定（テストで保証する） |

### 1.3 未確定のため設計で吸収する点

- **「lite が非対応のパラメータ」による400の判別方法**: 専用の tag は定義されていない（`INVALID_REQUEST_BODY` か `INVALID_REQUEST` になると思われる）。事後の振り替えは「ステータスが400」かつ「tag がこの2つのどちらか」かつ「`error` メッセージに lite 系の語と、既知の lite 非対応パラメータ名が含まれる」ときだけ行う。判定は `providers/exa.rs` の関数1つに閉じ込める
- **タイムアウトとネットワークエラーの課金**: レスポンスを受け取れなかった場合は、Exa 側で処理された可能性があるため「上記以外のエラー」と同じ扱いにする（既定は課金扱い）

### 1.4 Rust側の確認

| 項目 | 結果 |
|---|---|
| `rmcp` | 3.9.0。`transport-streamable-http-server` フィーチャの `StreamableHttpService` は tower の Service なので、axum に `nest_service` で載せられる |
| リクエストごとの HTTP 情報 | `RequestContext.extensions` から `http::request::Parts` を取り出せる。axum の認証ミドルウェアが `Parts.extensions` に入れたクライアントIDを、ツール呼び出し時に参照できる |
| clientInfo | `RequestContext::client_info()`（initialize 時の `clientInfo.name` / `version`）で参照できる。履歴に補助情報として記録する |
| クライアントごとの tools/list | `ServerHandler::list_tools` / `call_tool` を自前で実装し、そのリクエストのクライアントの設定に応じて絞り込む |
| Open WebUI | v0.6.31 以降は Streamable HTTP にネイティブ対応。管理画面の External Tools で「Bearer」を選び、キーを入力する |
| クライアントのタイムアウト | 各クライアントの設定方法は段階6で README を書くときに調べる |

### 1.5 再確認（2026-12-26）

指示書第2.2版の改訂に合わせて公式ドキュメントと再照合した。実装の変更は `LITE_ALLOWED_PARAMS` への `decisions` の追加だけ。

- `lite` の受け付けパラメータに `decisions`（Exa Decisions、2026-12-02）が加わった。searchMCPでは使わないが、事前判定の一覧を公式と揃えるため追加した
- Dynamic Highlights が正式版・既定動作になった（2026-12-16）。`highlights.dynamic` / `verbosity` と `Exa-Beta` ヘッダは廃止。`highlights.maxCharacters` は引き続き有効なので、リクエストの組み立ては変えない（Searchリファレンスにはまだベータの記述が残っており、公式内で食い違っている）
- Snapshot が正式版になった（2026-12-22。`contents.snapshotAsOf`）。使わないので影響なし
- 504（処理期限の超過）が明記された。課金の記載はないため、既存の500番台の扱い（`BillingHint::Unknown`）のままでよい
- `resolvedSearchType` はレスポンスのスキーマに非推奨として残っている（空文字のことがある）。読まないので影響なし
- `category` 自体が legacy 扱いになり、`pdf` / `github` / `tweet` は列挙から消えた。使わないので影響なし
- 料金ページは「10件までの結果を含む」とだけ書き、本文とハイライトが含まれるかは明記していない。実コストは `costDollars.total` を優先するので、見積もりの式は変えない

## 2. クレート選定

| 用途 | クレート | 理由・指示書からの変更 |
|---|---|---|
| ランタイム / HTTP | tokio, axum 0.8 | 指示書どおり |
| MCP | rmcp 3.9（server, transport-streamable-http-server） | 指示書どおり |
| HTTPクライアント | reqwest 0.13（rustls） | 指示書どおり |
| DB | rusqlite 0.41（bundled） | 静的リンクが容易。DBアクセスは小規模なので、接続1本を Mutex で守り `spawn_blocking` で呼ぶ（プールは不要） |
| テンプレート | askama 0.16 | 指示書どおり |
| 静的ファイル | rust-embed 8 | 自前の `app.css` と `app.js` だけを埋め込む（htmx・グラフライブラリは使わない。7章参照） |
| 日時 | chrono, chrono-tz | タイムゾーン付きで日次・月次の境界を計算する。時刻は `Clock` trait で注入する |
| 認証 | argon2, rand, sha2, subtle | トークンは SHA-256 で保存し、`subtle` で定数時間比較する（トークンは高エントロピーなので argon2 は不要。argon2 は管理者パスワードだけに使う） |
| セッション | 自前実装（`sessions` テーブル） | tower-sessions を入れるほどの規模ではなく、CSRF トークンを同じ行に持てるため |
| CLI | clap（env フィーチャ） | `--bind` と `SEARCHMCP_BIND` の両方を受けるため |
| データディレクトリ | directories | OSごとの標準的な場所を得るため |
| テスト | wiremock 0.6 | 指示書どおり |

## 3. DBスキーマ（SQLite、マイグレーション v1）

金額はすべて**マイクロドル（i64）**で持ち、通貨コードを併記する。日時は UTC の RFC3339 文字列で持つ。日次・月次の境界は、設定したタイムゾーンで計算した日付（`YYYY-MM-DD`）で表す。

```sql
CREATE TABLE schema_migrations (version INTEGER PRIMARY KEY, applied_at TEXT NOT NULL);

-- グローバル設定（key-value、value は JSON）
-- 主なキー: admin_password_hash, tz ("Asia/Tokyo"), monthly_reset_day (1), fx_jpy_per_usd (150),
--   limit_monthly_micros (10_000_000), limit_daily_micros (null), limit_rpm (null),
--   limit_deep_daily (20), warn_pct (80), allow_url_token (false),
--   history_retention_days (90), store_response_body (false), emergency_stop (false)
CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);

CREATE TABLE providers (
  id TEXT PRIMARY KEY,                 -- 'exa'
  api_key TEXT,                        -- 環境変数 EXA_API_KEY が優先
  bill_unknown_errors INTEGER NOT NULL DEFAULT 1, -- 7.2節「上記以外」の扱い
  monthly_budget_micros INTEGER,       -- プロバイダ別の月次予算（任意）
  config TEXT NOT NULL                 -- JSON: max_results(10), max_chars_per_result(2000),
                                       --   fresh_max_age_hours(24), research_timeout_secs(60),
                                       --   research_max_additional_queries(3), fetch_max_urls(5),
                                       --   fetch_max_chars, base_url
);

CREATE TABLE price_items (
  provider_id TEXT NOT NULL REFERENCES providers(id),
  item TEXT NOT NULL,                  -- search_lite / search_auto / search_deep /
                                       -- extra_result / summary / contents_page
  per_units INTEGER NOT NULL,          -- 1000
  price_micros INTEGER NOT NULL,       -- per_units 個あたりの価格（例: lite = 4_000_000）
  currency TEXT NOT NULL DEFAULT 'USD',
  included_results INTEGER,            -- 検索タイプ: 基本料金に含まれる件数（10）
  PRIMARY KEY (provider_id, item)
);

CREATE TABLE clients (
  id INTEGER PRIMARY KEY,
  name TEXT NOT NULL UNIQUE,
  token_hash BLOB NOT NULL UNIQUE,     -- SHA-256
  token_hint TEXT NOT NULL,            -- 末尾4文字（表示用）
  enabled INTEGER NOT NULL DEFAULT 1,
  tools TEXT NOT NULL,                 -- JSON配列。既定 ["web_search","web_search_fresh","web_fetch"]
  limit_monthly_micros INTEGER,        -- NULL = 未設定
  limit_daily_micros INTEGER,
  limit_rpm INTEGER DEFAULT 20,
  limit_deep_daily INTEGER DEFAULT 10,
  warn_pct INTEGER DEFAULT 80,
  created_at TEXT NOT NULL,
  last_used_at TEXT
);

-- 仮押さえ（起動時に全件削除＝古い仮押さえの掃除）
CREATE TABLE reservations (
  id INTEGER PRIMARY KEY,
  client_id INTEGER NOT NULL,
  provider_id TEXT NOT NULL,
  search_type TEXT NOT NULL,           -- lite / auto / deep / contents
  amount_micros INTEGER NOT NULL,
  created_at TEXT NOT NULL
);

-- 検索履歴（リクエスト1件につき1行。拒否・認証エラーも記録する）
CREATE TABLE requests (
  id INTEGER PRIMARY KEY,
  ts TEXT NOT NULL,
  client_id INTEGER,                   -- 認証エラー時は NULL（削除時も NULL）
  client_name TEXT,                    -- 記録時点の名前を残す
  mcp_client_name TEXT, mcp_client_version TEXT,
  provider_id TEXT,
  tool TEXT NOT NULL,
  search_type TEXT,                    -- lite / auto / deep / contents
  reroute TEXT,                        -- NULL / 'pre' / 'post'
  reroute_reason TEXT,                 -- 非対応パラメータ名
  retry_of INTEGER REFERENCES requests(id), -- 事後の振り替えで再送した行 → 最初の行
  query TEXT,                          -- クエリ または URL 一覧
  args_json TEXT NOT NULL,
  status TEXT NOT NULL,                -- ok / provider_error / limit_rejected / auth_error
  reason TEXT,                         -- 拒否・エラーの理由
  http_status INTEGER, error_tag TEXT,
  estimated_micros INTEGER NOT NULL DEFAULT 0,
  actual_micros INTEGER NOT NULL DEFAULT 0,
  cost_is_estimate INTEGER NOT NULL DEFAULT 0, -- 1 = 推定課金（エラーを課金扱いにした、または costDollars がなかった）
  latency_ms INTEGER,
  result_count INTEGER,
  results_json TEXT,                   -- [{title,url}]
  warnings_json TEXT, notices_json TEXT,
  response_body TEXT                   -- store_response_body が有効なときだけ
);
CREATE INDEX requests_ts ON requests(ts);
CREATE INDEX requests_client_ts ON requests(client_id, ts);

-- 日次集計（履歴を削除しても残る。client_id には外部キーを張らない）
CREATE TABLE usage_daily (
  day TEXT NOT NULL,                   -- 設定したタイムゾーンでの日付
  client_id INTEGER NOT NULL,
  provider_id TEXT NOT NULL,
  search_type TEXT NOT NULL,
  request_count INTEGER NOT NULL DEFAULT 0,   -- プロバイダを呼んだ回数
  rejected_count INTEGER NOT NULL DEFAULT 0,  -- リミットで拒否した回数
  cost_micros INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (day, client_id, provider_id, search_type)
);

CREATE TABLE events (
  id INTEGER PRIMARY KEY,
  first_ts TEXT NOT NULL, last_ts TEXT NOT NULL,
  kind TEXT NOT NULL,                  -- warn_threshold / limit_exceeded / runaway / deep_limit /
                                       -- reroute_post / provider_warning
  severity TEXT NOT NULL,              -- info / warn / error
  client_id INTEGER,
  message TEXT NOT NULL,
  dedupe_key TEXT,                     -- provider_warning は "code|path"
  count INTEGER NOT NULL DEFAULT 1,
  data_json TEXT
);
CREATE INDEX events_dedupe ON events(dedupe_key, last_ts);

CREATE TABLE sessions (
  id_hash BLOB PRIMARY KEY, csrf_token TEXT NOT NULL,
  created_at TEXT NOT NULL, expires_at TEXT NOT NULL
);
```

補足:

- **月次・日次の使用額** = `usage_daily` の期間内の合計 ＋ `reservations` の合計。月次の期間は「設定したタイムゾーンで、リセット日（その月に存在しない日なら月末）から次のリセット日の前日まで」
- **Deep の日次回数** = その日の `usage_daily.research_count` の合計 ＋ `is_research = 1` の仮押さえ件数
- **分あたりの回数**はメモリ上のスライディングウィンドウで数える（再起動すると0に戻るが、暴走を止める用途には十分）。受け付けたリクエストだけを数える（段階4で変更: 拒否分を数えると「N秒後まで使えない」が不正確になるため）。事後の振り替えの再送は数えない
- **マイグレーション v2**（段階4で追加）: `usage_daily.research_count` と `reservations.is_research`。Deep回数を検索タイプ名（`deep`）ではなく検索モードで数えるため
- **履歴の状態**: `ok` / `provider_error` / `limit_rejected` / `auth_error` に加え、引数の誤りでプロバイダを呼ばなかった場合の `invalid_request` を追加
- ログインの試行回数もメモリ上で数える（IPごと）

## 4. trait と共通型

```rust
// providers/mod.rs
pub enum SearchMode { Standard, Fresh, Research }

pub struct Money { pub micros: i64, pub currency: Currency }  // Currency は "USD" 等

pub struct SearchRequest {
    pub mode: SearchMode,
    pub query: String,
    pub num_results: u32,
    pub include_domains: Vec<String>,
    pub exclude_domains: Vec<String>,
    pub start_published_date: Option<String>,
    pub end_published_date: Option<String>,
    pub max_age_hours: Option<u32>,      // Fresh
    pub additional_queries: Vec<String>, // Research
    pub max_chars_per_result: u32,
}

pub struct FetchRequest { pub urls: Vec<String>, pub max_chars: u32, pub max_age_hours: Option<u32> }

pub struct Capabilities { pub modes: Vec<SearchMode>, pub fetch: bool }

/// プロバイダが組み立てた「送信予定のリクエスト」。見積もりもここで確定する
pub struct PreparedCall {
    pub search_type: String,            // "lite" / "auto" / "deep" / "contents"（履歴・集計に使う）
    pub reroute: Option<Reroute>,       // 事前の振り替え（理由のパラメータ名つき）
    pub estimate: Money,
    pub(crate) body: serde_json::Value, // プロバイダ固有。外からは見ない
}
pub struct Reroute { pub kind: RerouteKind /* Pre | Post */, pub params: Vec<String> }

pub struct SearchHit { pub title: Option<String>, pub url: String, pub published_date: Option<String>, pub excerpt: String }
pub struct ProviderMessage { pub code: String, pub path: Option<String>, pub message: String, pub details: Option<serde_json::Value> }

pub struct SearchOutcome {
    pub hits: Vec<SearchHit>,
    pub actual_cost: Option<Money>,     // costDollars.total。なければ None → 見積もり値で確定
    pub warnings: Vec<ProviderMessage>, // LLMには渡さない
    pub notices: Vec<ProviderMessage>,  // LLMに渡す
    pub raw_body: String,
}
pub struct FetchOutcome { pub pages: Vec<FetchedPage>, /* URLごとに Ok(本文) または Err(理由) */ pub actual_cost: Option<Money>, pub warnings: ..., pub notices: ..., pub raw_body: String }

pub struct ProviderError {
    pub kind: ProviderErrorKind,  // BadRequest / Auth / Credits / Forbidden / RateLimited{retry_after}
                                  // / Overloaded / Server / Timeout / Network
    pub billing: BillingHint,     // NotBilled（401/402/429/503）| Unknown（それ以外 → 設定に従う）
    pub http_status: Option<u16>, pub tag: Option<String>, pub message: String, pub request_id: Option<String>,
}

#[async_trait]
pub trait SearchProvider: Send + Sync {
    fn id(&self) -> &'static str;
    fn capabilities(&self) -> Capabilities;
    /// 実際に使う検索タイプを決め（事前の振り替えを含む）、見積もりを出す
    fn prepare_search(&self, req: &SearchRequest, prices: &PriceTable) -> Result<PreparedCall, ProviderError>;
    fn prepare_fetch(&self, req: &FetchRequest, prices: &PriceTable) -> Result<PreparedCall, ProviderError>;
    fn api_key_env(&self) -> &'static str;   // 例: "EXA_API_KEY"
    // CallContext = { api_key, base_url, timeout }（WebUIで変更できるので呼び出しごとに渡す）
    async fn search(&self, ctx: &CallContext, req: &SearchRequest, call: &PreparedCall) -> Result<SearchOutcome, ProviderError>;
    async fn fetch(&self, ctx: &CallContext, req: &FetchRequest, call: &PreparedCall) -> Result<FetchOutcome, ProviderError>;
    /// 事後の振り替え: エラーが「パラメータ非対応」なら、代わりに送るリクエストを返す
    fn reroute_after_error(&self, req: &SearchRequest, failed: &PreparedCall, err: &ProviderError, prices: &PriceTable) -> Option<PreparedCall>;
}
```

- **課金の判断は2段階**: プロバイダは「課金されないと分かっているか」（`BillingHint`）だけを返す。`Unknown` を課金扱いにするかどうかは、使用量管理層が `providers.bill_unknown_errors` を見て決める（Exa 固有の知識を外に出さないため）
- `PriceTable` は `price_items` から読み込み、プロバイダIDで引く。見積もりの計算式はプロバイダが持つ（Exa: 検索タイプの基本料金 ＋ max(0, 件数−10) × 追加料金。Contents は URL数 × コンテンツ種別数 × ページ単価）

## 5. 処理の流れ（`service.rs` / `usage/`）

```
MCPリクエスト → [axumミドルウェア] Bearer（または /mcp/<token>）→ クライアントを特定し Parts.extensions に格納
  ↓ 失敗: 401 を返し、auth_error として履歴に記録
call_tool → 緊急停止 / クライアントの一時停止 / ツールが有効か を確認
  → provider.prepare_*（検索タイプの決定と見積もり）
  → UsageLedger::reserve（プロセス内の Mutex の下で: 分あたり回数・月次・日次・プロバイダ別・Deep回数を
     全体とクライアント別に判定 → reservations に INSERT）
     ↓ 超過: limit_rejected として記録し、イベントを発行して6.7節のメッセージを返す
  → provider.search / fetch
  → 成功: commit(実コスト or 見積もり)。失敗: BillingHint と設定に従って commit か release
  → 事後の振り替えの対象なら、auto で reserve → 再送（1回だけ。行を分け、retry_of でつなぐ）
  → 履歴とイベント（warnings、しきい値到達）を記録 → LLM向けのテキストを整形（notices を先頭に付ける）
```

- `EventHub::emit(Event)`（`notify/`）: events テーブルへの記録と重複の抑制（同じキーを期間内は回数だけ増やす）を行い、新しいイベントだけを登録済みの `Notifier`（外部の通知先）へ転送する。将来 Matrix を足すときは `Notifier` を実装して `with_sink` で登録するだけで済む
- 7.1節の「プロバイダ別月次予算」は providers テーブルに持つ

## 6. ディレクトリ構成

```
src/
  main.rs  lib.rs  app.rs  config.rs  cli.rs  clock.rs
  db/        mod.rs, migrations.rs, migrations/*.sql, defaults.rs, clients.rs, providers.rs, history.rs, stats.rs
  providers/ mod.rs, exa.rs
  service/   mod.rs（ツール呼び出しの流れ）, args.rs（引数の正規化）
  usage/     mod.rs（ledger, limits）, period.rs（日次・月次の境界）
  mcp/       mod.rs（ServerHandler 実装、ツール定義）, format.rs（出力整形）
  auth/      mod.rs（クライアントトークンの発行・照合）
  notify/    mod.rs
  web/       mod.rs（ルーティング、認証、CSRF）, session.rs（パスワード、セッション、ログイン試行の制限）,
             dashboard.rs, clients.rs, history.rs, settings.rs, connect.rs, login.rs, fmt.rs
templates/   askama テンプレート
static/      app.css, app.js
tests/       wiremock を使った結合テスト
deploy/      systemd ユニット（システム用・ユーザー用）、Podman Quadlet、導入手順
Containerfile  コンテナイメージ（Podman / Docker）
```

## 7. WebUI（段階5で確定）

- **構成**: askama のサーバ側テンプレート ＋ プレーンなフォーム（POST → リダイレクト）。指示書の「htmx ＋ 軽量グラフライブラリ」から変更した
  - 理由: 管理画面は1人で使う低頻度の画面で、部分更新の利点が小さい。外部JSを同梱・更新する必要がなくなり、JSなしでも動き、CSP を `script-src 'self'`・`style-src 'self'` まで絞れる
  - グラフはサーバ側で SVG を描き、進捗バーは `<meter>` を使う（inline style を使わない）
  - JS は `static/app.js` の確認ダイアログとコピーボタンだけ
- **`/api/...`**: 上の構成では WebUI 用の内部 API が不要なため作っていない
- **認証**: 管理者パスワードは argon2id。セッションIDは乱数で、DB には SHA-256 だけを保存（7日で失効）。Cookie は `HttpOnly; SameSite=Strict`（LAN内の平文HTTPを想定し `Secure` は付けない）
- **CSRF**: 状態を変える操作はすべて POST で、セッションごとの CSRF トークンをフォームに埋め込んで照合する
- **ログイン試行の制限**: 15分あたり IP ごとに5回、全体で30回の失敗まで（メモリ上）
- **接続テスト**: 実際に Lite 検索を1回行い、予算と履歴に計上する（無料で疎通だけを確かめる手段が Exa にないため）
