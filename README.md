# searchMCP

ローカルLLMに Web 検索を使わせるための MCP サーバです。Rust 製の単一バイナリで、検索には [Exa](https://exa.ai/) を使います。

- Exa の使用額を自分で数え、月次・日次・分あたり・Deep回数の上限を超えたら Exa を呼ばずに止めます（全体とクライアント別）
- 同時リクエストでも上限を超えないように、呼び出し前に見積額を仮押さえします
- 複数の MCP クライアント（OpenCode / Goose / Cline / Open WebUI / Claude Code など）がトークンで同時に接続できます
- WebUI で使用額・履歴・Exa からの警告を確認し、リミットやクライアントを設定できます

## MCP ツール

| ツール | 内容 | 既定 |
|---|---|---|
| `web_search` | 通常の検索（Exa `lite`。`lite` が受け付けない引数があれば `auto` に切り替える） | 公開 |
| `web_search_fresh` | 新しい情報に絞った検索 | 公開 |
| `web_fetch` | URL を指定して本文を取得 | 公開 |
| `web_research` | Deep 検索（1回 4〜15秒・高額） | **非公開**（WebUI でクライアントごとに有効化） |

## インストール

[Releases](https://github.com/Yoshiaki21/searchMCP/releases) から OS に合うファイルを取ってきて展開します。

| ファイル | 対象 |
|---|---|
| `*-x86_64-unknown-linux-musl.tar.gz` | Linux x86_64（静的リンク。LXC など） |
| `*-x86_64-pc-windows-msvc.zip` | Windows x86_64 |
| `*-aarch64-apple-darwin.tar.gz` | macOS（Apple Silicon） |

Linux でサービスとして動かす手順:

- 個人で使う（自分のユーザーで `systemctl --user`）: [deploy/install-user.md](deploy/install-user.md)
- 個人で使う（rootless Podman のコンテナを Quadlet で `systemctl --user` に載せる）: [deploy/install-podman.md](deploy/install-podman.md)
- 専用ユーザーのシステムサービス（Proxmox VE の LXC など）: [deploy/install-lxc.md](deploy/install-lxc.md)

### Docker で動かす

Podman の手順（[deploy/install-podman.md](deploy/install-podman.md)）と同じ `Containerfile` を使います。
データ（SQLite）は名前付きボリューム `searchmcp-data` に保存されます。

```bash
git clone --branch v0.1.1 https://github.com/Yoshiaki21/searchMCP.git   # 最新タグを指定
cd searchMCP
docker build -f Containerfile -t searchmcp:latest .

# APIキーなどを書く（中身が空でもファイルは必要）
install -d -m 700 ~/.config/searchmcp
install -m 600 deploy/env.example ~/.config/searchmcp/env
${EDITOR:-nano} ~/.config/searchmcp/env

docker run -d --name searchmcp \
  --restart unless-stopped \
  --stop-timeout 30 \
  -p 127.0.0.1:8787:8787 \
  -v searchmcp-data:/data \
  --env-file ~/.config/searchmcp/env \
  searchmcp:latest

curl http://127.0.0.1:8787/healthz                     # {"status":"ok",...} が返ればOK
docker exec searchmcp searchmcp client add opencode   # クライアントを作る
```

- `--restart unless-stopped` で、Docker の起動時（マシンの起動時）に自動で立ち上がります。systemd のユニットは不要です
- LAN や他のコンテナから使う場合は `-p 8787:8787` にします。LAN に公開する前に管理者パスワードを設定してください
- ログは `docker logs -f searchmcp` で見られます
- 更新はイメージをビルドし直してから、コンテナを作り直します（データはボリュームに残ります）

```bash
docker build -f Containerfile -t searchmcp:latest .
docker stop searchmcp && docker rm searchmcp
# 上と同じ docker run を実行する
```

Docker Compose を使う場合の `compose.yaml` の例です（`docker compose up -d --build` で起動）。

```yaml
services:
  searchmcp:
    build:
      context: .
      dockerfile: Containerfile
    image: searchmcp:latest
    container_name: searchmcp
    restart: unless-stopped
    stop_grace_period: 30s
    ports:
      - "127.0.0.1:8787:8787"
    volumes:
      - searchmcp-data:/data
    env_file:
      - ${HOME}/.config/searchmcp/env
volumes:
  searchmcp-data:
```

### ソースからビルドする

```bash
cargo build --release
```

## 使い方

```bash
# 起動（既定は 0.0.0.0:8787）
EXA_API_KEY=... searchmcp --bind 0.0.0.0:8787 --data-dir ./data

# クライアントを作ってトークンを表示する（トークンは1回しか表示されない）
searchmcp --data-dir ./data client add opencode
searchmcp --data-dir ./data client add claude-code --enable-research   # web_research も公開
searchmcp --data-dir ./data client list
searchmcp --data-dir ./data client rotate opencode                       # トークンを再発行
```

起動したら `http://<ホスト>:8787/` を開き、初回は管理者パスワードを設定します。

### 設定（起動時）

| 引数 | 環境変数 | 内容 |
|---|---|---|
| `--bind` | `SEARCHMCP_BIND` | 待ち受けアドレス（既定 `0.0.0.0:8787`） |
| `--data-dir` | `SEARCHMCP_DATA_DIR` | SQLite の保存先（既定は OS 標準のデータディレクトリ） |
| — | `EXA_API_KEY` | Exa の APIキー。WebUI で登録した値より優先される |
| — | `SEARCHMCP_ADMIN_PASSWORD` | 管理者パスワードの初期値（未設定なら `/setup` で設定） |
| — | `RUST_LOG` | ログの詳細度（既定 `info`） |

リミット・単価表・タイムゾーン・為替レートなど、それ以外の設定は WebUI で変更し、DB に保存されます。

## MCP クライアントの接続設定

- エンドポイント: `http://<ホスト>:8787/mcp`（Streamable HTTP）
- 認証: `Authorization: Bearer <TOKEN>` ヘッダ
- ヘッダを設定できないクライアント向けに、`http://<ホスト>:8787/mcp/<TOKEN>` 形式も使えます（WebUI のリミット画面で有効化）

WebUI の「接続方法」画面には、実際のホスト名を入れた設定例が表示されます。

**web_research を使う場合**: 1回に 4〜15 秒ほどかかります。クライアント側のツール呼び出しのタイムアウトを 60 秒以上にしてください（各例の説明を参照）。

### Claude Code

```bash
claude mcp add --transport http searchmcp http://<ホスト>:8787/mcp \
  --header "Authorization: Bearer <TOKEN>"
```

タイムアウトは環境変数 `MCP_TOOL_TIMEOUT`（ミリ秒）で延ばします（例: `MCP_TOOL_TIMEOUT=120000`）。

### OpenCode（`opencode.json`）

```json
{
  "$schema": "https://opencode.ai/config.json",
  "mcp": {
    "searchmcp": {
      "type": "remote",
      "url": "http://<ホスト>:8787/mcp",
      "enabled": true,
      "headers": { "Authorization": "Bearer <TOKEN>" },
      "timeout": 120000
    }
  }
}
```

`timeout` はミリ秒です。

### Cline（`cline_mcp_settings.json`）

```json
{
  "mcpServers": {
    "searchmcp": {
      "type": "streamableHttp",
      "url": "http://<ホスト>:8787/mcp",
      "headers": { "Authorization": "Bearer <TOKEN>" },
      "timeout": 120
    }
  }
}
```

`timeout` は秒です。

### Goose（`~/.config/goose/config.yaml`）

```yaml
extensions:
  searchmcp:
    enabled: true
    type: streamable_http
    name: searchmcp
    uri: http://<ホスト>:8787/mcp
    headers:
      Authorization: "Bearer <TOKEN>"
    timeout: 300
```

`timeout` は秒です。

### Open WebUI

管理者設定 → 外部ツール（External Tools）→「＋」で追加します。

- 種類: MCP (Streamable HTTP)
- URL: `http://<ホスト>:8787/mcp`
- 認証: Bearer、キー: `<TOKEN>`

Open WebUI が Docker で動いていて searchMCP が同じホストにある場合は、ホスト名に `host.docker.internal` を使います。

## 開発

```bash
cargo test                                              # テスト（Exa は wiremock で模擬。実 API は叩かない）
cargo clippy --all-targets && cargo fmt --check         # CI と同じチェック
```

リリースは `v*` タグを push すると GitHub Actions が各ターゲットをビルドして Releases に載せます。

```bash
git tag v0.1.0 && git push origin v0.1.0
```

仕様は [searchMCP_指示書.md](searchMCP_指示書.md)、設計は [docs/design.md](docs/design.md) を参照してください。
