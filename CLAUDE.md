# CLAUDE.md

> このファイルはプロジェクトの進行に合わせて Claude Code 自身が更新していく「生きたドキュメント」です。
> 新規プロジェクト開始時はほぼ空の状態で構いません。実装が進むにつれて、下記のルールに従って自動的に育てていってください。

---

## Claude Codeへの指示（自己更新ルール）

あなたはこのプロジェクトで作業するたびに、以下のルールに従って本ファイル（CLAUDE.md）を更新してください。

### 更新すべきタイミング
- 新しいファイル/モジュール/ディレクトリを作成したとき
- 既存のアーキテクチャや設計方針を変更したとき（例: ライブラリの乗り換え、レイヤー構成の変更）
- 「今後も同じ説明をユーザーにさせそうだ」と感じたとき
- ユーザーから明示的に「CLAUDE.mdに書いて」と言われたとき

### 更新時の振る舞い
- 該当する章（下記「## 構成」参照）に、簡潔な箇条書きで追記する。長文の説明文は書かない。
- 「Critical Paths（ファイル所在表）」は特に優先して最新化する。何かを追加/変更したら、まずここを疑う。
- 迷ったら、ユーザーに聞かずにいったん追記し、後で「CLAUDE.mdのここを追記しました」と一言報告する。
- 冗長な履歴は残さない。古い情報は書き換える（変更履歴セクション以外は追記ではなく上書き優先）。
- コード規約・設計判断の「理由」も一言添える（例: 「認証は express-session を採用（JWT不要な単一サーバー構成のため）」）。

### 書かないこと
- 実装の詳細なロジック説明（コード自体やdocstringに書くべきもの）
- 一時的なタスクの進捗（TODOリストや作業ログはここに書かない）
- 憶測・未確定の設計（決まったことだけを書く）

---

## 構成

### 1. プロジェクト概要
（何を作るソフトか、1〜3行で。決まり次第すぐ埋める）

- 目的: ローカルLLMに検索能力を与えるMCPサーバ（Rust・単一バイナリ）。Exaの使用額を自前で計測し、上限を超えたら止める
- 想定ユーザー: 個人1名。複数のMCPクライアント（OpenCode / Goose / Cline / Open WebUI / Claude Code）が同時に接続する
- 仕様の正本: `searchMCP_指示書.md`（第2.1版）。設計の確定版: `docs/design.md`

### 2. 技術スタック
（決定した技術要素を都度追記。バージョンも明記）

- 言語/フレームワーク: Rust stable（edition 2024。CI・リリースも stable を使う）、tokio、axum 0.8、rmcp 3.9（Streamable HTTP）
- DB: SQLite（rusqlite 0.41 bundled。接続1本を Mutex で守る。小規模なのでプールは不要）
- 主要ライブラリ: reqwest 0.13（rustls。証明書は OS のストアを使う）、askama 0.16、rust-embed 8、chrono-tz、argon2 0.6、clap 4、directories 6（データディレクトリの既定）、wiremock（テスト用）
- WebUI: askama ＋ プレーンなフォーム（POST→リダイレクト）＋ 最小限の自前JS ＋ サーバ側SVGのグラフ（htmx・グラフライブラリは不採用。外部JSの同梱・更新が不要で、JSなしでも動き、CSPを厳しくできるため）

### 3. ディレクトリ構造 / Critical Paths（最重要）
（「〇〇をしたいときはここを見る」の対応表。ファイルが増えるたびに更新）

| やりたいこと | 場所 |
|---|---|
| 仕様を確認する | `searchMCP_指示書.md` |
| DBスキーマとtraitの設計 | `docs/design.md` |
| CLI引数・環境変数を足す | `src/config.rs`（秘密情報は clap を通さず環境変数から直接読む。`--help` に値を出さないため） |
| スキーマを変更する | `src/db/migrations/NNNN_*.sql` を追加し、`src/db/migrations.rs` の `MIGRATIONS` の末尾に登録（既存のSQLは変更しない） |
| 設定・単価表の既定値 | `src/db/defaults.rs`（起動のたびに INSERT OR IGNORE。WebUIで変えた値は上書きしない） |
| DBアクセスの入口 | `src/db/mod.rs` の `Db::call`（spawn_blocking で実行） |
| ルーティング・共有状態 | `src/app.rs`（`AppState`, `router`） |
| 時刻の注入（テスト用） | `src/clock.rs`（`Clock` trait、`ManualClock`） |
| 起動処理 | `src/main.rs`（仮押さえの掃除、履歴・セッションの定期削除（1時間ごと）、graceful shutdown） |
| プロバイダの共通型・trait・単価計算 | `src/providers/mod.rs` |
| Exa固有の処理（lite対応パラメータ一覧、エラー判定、単価の既定値） | `src/providers/exa.rs` |
| ツール呼び出しの流れ（状態確認→仮押さえ→呼び出し→確定/解放→履歴→イベント、事後の振り替え） | `src/service/mod.rs` |
| ツール引数の正規化・上限 | `src/service/args.rs` |
| リミット判定・仮押さえ・確定・警告しきい値 | `src/usage/mod.rs`（`Ledger`） |
| 日次・月次の境界（タイムゾーン・リセット日） | `src/usage/period.rs` |
| イベント発行・重複抑制・通知先の追加 | `src/notify/mod.rs`（`EventHub::emit`、通知先は `Notifier` を実装して `with_sink`） |
| 検索履歴の書き込み・保持期間での削除 | `src/db/history.rs` |
| MCPツール定義・tools/list の絞り込み | `src/mcp/mod.rs` |
| LLM向けの返り値の整形 | `src/mcp/format.rs` |
| `/mcp` の認証（Bearer / URLトークン） | `src/app.rs`, `src/auth/mod.rs` |
| クライアント管理CLI（`searchmcp client add/list/rotate`） | `src/cli.rs`, `src/config.rs` |
| クライアント・プロバイダ・設定のDBアクセス | `src/db/clients.rs`, `src/db/providers.rs`（設定の `get_setting` / `set_setting` も providers.rs） |
| WebUIのルーティング・認証ミドルウェア・CSRF付きフォーム（`Posted`）・共通レイアウト | `src/web/mod.rs` |
| 管理者パスワード・セッション・ログイン試行制限 | `src/web/session.rs` |
| 各画面のハンドラ | `src/web/{dashboard,clients,history,settings,connect,login}.rs`（リミット・保持期間・プロバイダ・パスワード変更は settings.rs、/setup は login.rs） |
| 金額・日時の表示と入力の変換 | `src/web/fmt.rs` |
| 画面のテンプレート（askama） | `templates/*.html`（`base.html` が共通レイアウト） |
| CSS / JS（バイナリに埋め込み） | `static/app.css`, `static/app.js` |
| ダッシュボード用の集計・履歴の検索 | `src/db/stats.rs`, `src/db/history.rs` |
| CI（fmt / clippy -D warnings / test） | `.github/workflows/ci.yml` |
| リリースビルド（`v*` タグで musl / Windows / macOS を Releases に載せる） | `.github/workflows/release.yml`（musl は cargo-zigbuild。SQLite と aws-lc の C コードを静的リンクするため） |
| systemd ユニット・環境変数の例・LXC 導入手順 | `deploy/searchmcp.service`, `deploy/env.example`, `deploy/install-lxc.md` |
| 個人利用の systemd ユーザーサービス（`systemctl --user`） | `deploy/searchmcp-user.service`, `deploy/install-user.md`（データは CLI 既定と同じ `~/.local/share/searchmcp`。`--data-dir` なしで CLI を使えるため） |
| コンテナイメージ・Podman Quadlet（rootless、`systemctl --user`） | `Containerfile`, `.dockerignore`（Podman も読むので1つで済む）, `deploy/searchmcp.container`, `deploy/install-podman.md`（イメージは手元ビルドの `localhost/searchmcp`。ランタイムは debian-slim：reqwest が OS の証明書ストアを使うため） |
| 各クライアントの接続設定例 | `README.md` と `src/web/connect.rs`（両方を揃えて更新する） |
| 結合テスト（wiremockでExaを模擬、rmcpクライアントで接続） | `tests/common/mod.rs`, `tests/mcp_e2e.rs`, `tests/usage_limits.rs`, `tests/webui.rs`（起動・マイグレーションの確認は `tests/skeleton.rs`） |

### 4. 設計方針・規約
（命名規則、レイヤー分離の考え方、避けているパターンなど）

- 金額は内部ではマイクロドル（i64）で持つ（浮動小数の誤差を避けるため）
- Exa固有のコードは `src/providers/exa.rs` の外に出さない（プロバイダを追加しやすくするため）
- 課金の判断: プロバイダは `BillingHint` だけを返し、課金扱いにするかは使用量管理層が設定を見て決める
- プロバイダの既定値（設定・単価表）も各プロバイダ実装が持ち、`db/defaults.rs` は `providers::all_defaults()` を流すだけ（Exa固有の値を外に出さないため）
- APIキーの環境変数による上書き（`EXA_API_KEY`）は起動時に1回だけ読み、`SearchService` に渡す（テストで環境変数を触らないため）
- ツールエラーは MCP のプロトコルエラーではなく `CallToolResult::error`（isError）で返す（LLM が読めるように）
- 仮押さえの判定と記録は1回の `Db::call` 内で行う。DB接続1本の Mutex で直列化されるので別のロックは持たない
- Deep回数は検索タイプ名ではなく「検索モード Research か」で数える（`usage_daily.research_count` / `reservations.is_research`。使用量管理層にプロバイダ固有の名前を持ち込まないため）
- 分あたりの回数はメモリ上で数え、受け付けたリクエストだけを数える（拒否分を数えると「N秒後」が不正確になるため）。事後の振り替えの再送も数えない
- 一時停止・緊急停止・無効ツールの拒否は履歴に `limit_rejected`、引数の誤りは `invalid_request` として記録する
- 履歴・イベントの書き込み失敗はツール呼び出しを止めない（ログに出すだけ）
- WebUIの状態変更はすべて POST ＋ `Posted` 抽出子（CSRFトークンを照合）。完了メッセージは `?ok=<コード>` で渡し、任意の文字列は表示しない
- テンプレートに inline script / style を書かない（CSP で禁止している）。進捗バーは `<meter>`、グラフは SVG の属性で描く
- 接続テストは client_id 0（"(接続テスト)"）として集計し、履歴の client_id は NULL にする（clients への外部キーがあるため）

### 5. よく使うコマンド
（ビルド、テスト、起動などの決まり文句）

```bash
cargo run -- --bind 127.0.0.1:8787 --data-dir ./data   # 起動
cargo run -- --data-dir ./data client add opencode      # クライアント作成（トークンを表示）
cargo test                                              # テスト
cargo clippy --all-targets -- -D warnings && cargo fmt --check   # CIと同じチェック
cargo zigbuild --release --target x86_64-unknown-linux-musl     # LXC用の静的バイナリ（zig と cargo-zigbuild が必要）
podman build -t localhost/searchmcp:latest .                    # コンテナイメージ（Docker は -f Containerfile を付ける）
```

### 6. 既知の制約・注意点
（ハマりやすい点、あえてやっていないことなど）

- テストで実際のExa APIを叩かない（wiremock を使う）
- rmcp の Host ヘッダ検証は無効化している（LAN内からIP/ホスト名で接続するため。トークン認証で代替）
- `/mcp/<token>` はハンドラ内でURIを `/mcp` に書き換えてから rmcp に渡す（トークンをログに残さないため）
- ログは stderr に出す（CLIの出力と混ざらないため）
- セッションCookieに Secure は付けない（LAN内の平文HTTPで使うため。TLSはリバースプロキシで終端する）
- 初期設定画面（/setup）は管理者パスワード未設定の間だけ誰でも開ける。LANに公開する前に設定するか、`SEARCHMCP_ADMIN_PASSWORD` で起動する
- ログイン試行の制限はIPごとに `ConnectInfo` を使うので、`into_make_service_with_connect_info` で起動すること（テストも同様）
- Exaに送る `type` は `lite` / `auto` / `deep` のみ。`livecrawl` / `numSentences` / `highlightsPerUrl` / `start|endCrawlDate` は送らない

### 7. 変更履歴（任意）
（大きな方針転換があった場合のみ、日付と概要を1行で）

-

---

**運用メモ（ユーザー向け）**
- ある程度育ってきたら、章ごとに `docs/` 配下へ分割してこのファイルからリンクする構成に移行することを検討してください（tududiのCLAUDE.mdのような形）。
- 定期的に「CLAUDE.mdを見直して、実態と合っていない箇所を修正して」とClaude Codeに依頼すると、陳腐化を防げます。
