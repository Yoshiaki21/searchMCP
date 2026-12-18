# Proxmox VE の LXC（Debian系）への導入手順

静的リンクの `x86_64-unknown-linux-musl` 版を使います。依存ライブラリは要りません。

## 1. コンテナを用意する

Proxmox VE の Web 画面で Debian 12/13 の非特権コンテナを作ります（目安: CPU 1、メモリ 256MB、ディスク 2GB）。
IPアドレスは固定（DHCP予約でも可）にしておくと、MCPクライアントの設定が変わりません。

コンテナに入り、TLS の証明書ストアを入れておきます（Exa への HTTPS 接続に使います）。

```bash
apt update && apt install -y ca-certificates curl
```

## 2. バイナリを置く

```bash
VER=v0.1.1   # GitHub Releases の最新タグ
curl -LO https://github.com/Yoshiaki21/searchMCP/releases/download/$VER/searchmcp-$VER-x86_64-unknown-linux-musl.tar.gz
tar xzf searchmcp-$VER-x86_64-unknown-linux-musl.tar.gz
cd searchmcp-$VER-x86_64-unknown-linux-musl
install -m 755 searchmcp /usr/local/bin/searchmcp
```

## 3. ユーザーと設定ファイルを作る

```bash
useradd --system --no-create-home --shell /usr/sbin/nologin searchmcp
install -d -m 700 /etc/searchmcp
install -m 600 deploy/env.example /etc/searchmcp/env
editor /etc/searchmcp/env   # EXA_API_KEY と SEARCHMCP_ADMIN_PASSWORD を書く
```

## 4. systemd に登録して起動する

```bash
install -m 644 deploy/searchmcp.service /etc/systemd/system/searchmcp.service
systemctl daemon-reload
systemctl enable --now searchmcp
systemctl status searchmcp
curl http://127.0.0.1:8787/healthz   # {"status":"ok",...} が返ればOK
```

データ（SQLite）は `/var/lib/searchmcp/searchmcp.sqlite3` に保存されます。バックアップはこのファイルをコピーしてください。

## 5. クライアントを作る

WebUI（`http://<コンテナのIP>:8787/`）の「クライアント」画面で作るか、CLI で作ります。
CLI はサービスと同じユーザーとデータディレクトリで実行してください（ファイルの所有者がずれないように）。

```bash
runuser -u searchmcp -- searchmcp --data-dir /var/lib/searchmcp client add opencode
```

## 更新

```bash
systemctl stop searchmcp
install -m 755 searchmcp /usr/local/bin/searchmcp
systemctl start searchmcp
```

DB のマイグレーションは起動時に自動で適用されます。

## 注意

- WebUI と MCP は平文の HTTP です。LAN の外に出す場合は、リバースプロキシ（Caddy など）で TLS を終端してください
- 管理者パスワードが未設定の間は、`/setup` を誰でも開けます。LAN に公開する前に設定してください
