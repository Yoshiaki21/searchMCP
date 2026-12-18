# systemd ユーザーサービスとして導入する（個人利用向け）

`systemctl --user` で、自分のユーザー権限のままサービスとして動かす手順です。
root 権限は不要です（ログアウト後も動かす設定だけ、環境によっては `sudo` が要ります）。
専用ユーザーを作ってサーバとして動かす場合は [install-lxc.md](install-lxc.md) を使ってください。

配置先は次のとおりです。

| もの | 場所 |
|---|---|
| バイナリ | `~/.local/bin/searchmcp` |
| ユニット | `~/.config/systemd/user/searchmcp.service` |
| 環境変数（APIキーなど） | `~/.config/searchmcp/env` |
| データ（SQLite） | `~/.local/share/searchmcp/searchmcp.sqlite3` |

## 1. バイナリを置く

Linux x86_64 なら静的リンクの musl 版を使います。

```bash
VER=v0.1.1   # GitHub Releases の最新タグ
curl -LO https://github.com/Yoshiaki21/searchMCP/releases/download/$VER/searchmcp-$VER-x86_64-unknown-linux-musl.tar.gz
tar xzf searchmcp-$VER-x86_64-unknown-linux-musl.tar.gz
cd searchmcp-$VER-x86_64-unknown-linux-musl
install -D -m 755 searchmcp ~/.local/bin/searchmcp
```

ソースからビルドした場合は `target/release/searchmcp` を同じ場所に置きます（以下の `deploy/` はリポジトリのものを使います）。

## 2. 設定ファイルを作る

```bash
install -d -m 700 ~/.config/searchmcp
install -m 600 deploy/env.example ~/.config/searchmcp/env
${EDITOR:-nano} ~/.config/searchmcp/env   # EXA_API_KEY と SEARCHMCP_ADMIN_PASSWORD を書く
```

`EXA_API_KEY` は WebUI のプロバイダ画面で登録しても構いません（env に書いた値が優先されます）。

## 3. ユニットを登録して起動する

```bash
install -D -m 644 deploy/searchmcp-user.service ~/.config/systemd/user/searchmcp.service
systemctl --user daemon-reload
systemctl --user enable --now searchmcp
systemctl --user status searchmcp
curl http://127.0.0.1:8787/healthz   # {"status":"ok",...} が返ればOK
```

ログは `journalctl --user -u searchmcp -f` で見られます。

## 4. ログインしていなくても動かす

ユーザーサービスは、既定ではそのユーザーがログインしている間だけ動きます。
マシンの起動時から動かし、ログアウト後も止めないようにするには linger を有効にします。

```bash
loginctl enable-linger "$USER"   # 権限が足りないと言われたら sudo を付ける
loginctl show-user "$USER" --property=Linger   # Linger=yes ならOK
```

デスクトップでログイン中だけ使うなら、この手順は不要です。

## 5. クライアントを作る

WebUI（`http://127.0.0.1:8787/`）の「クライアント」画面で作るか、CLI で作ります。
データの場所が CLI の既定と同じなので、`--data-dir` は要りません。

```bash
~/.local/bin/searchmcp client add opencode
```

## LAN の他のマシンから使う場合

ユニットの既定は `127.0.0.1:8787`（このマシンからだけ接続できる）です。
Docker で動かしている Open WebUI や、別のマシンのクライアントから使う場合は、待ち受けアドレスを変えます。
ユニットファイルは直接書き換えず、上書き用の設定を作ると更新時に楽です。

```bash
systemctl --user edit searchmcp
```

開いたエディタに次を書いて保存し、再起動します。

```ini
[Service]
Environment=SEARCHMCP_BIND=0.0.0.0:8787
```

```bash
systemctl --user restart searchmcp
```

LAN に公開する前に、管理者パスワードを設定しておいてください（未設定の間は `/setup` を誰でも開けます）。

## 更新

```bash
systemctl --user stop searchmcp
install -m 755 searchmcp ~/.local/bin/searchmcp
systemctl --user start searchmcp
```

DB のマイグレーションは起動時に自動で適用されます。バックアップは `~/.local/share/searchmcp/searchmcp.sqlite3` をコピーしてください。

## アンインストール

```bash
systemctl --user disable --now searchmcp
rm ~/.config/systemd/user/searchmcp.service ~/.local/bin/searchmcp
systemctl --user daemon-reload
# データと設定も消す場合（APIキーと使用履歴が消えます）
# rm -r ~/.local/share/searchmcp ~/.config/searchmcp
```

## うまく動かないとき

- `Failed to connect to bus` と出る: `su` や `sudo -u` で切り替えたシェルでは `systemctl --user` が使えません。そのユーザーで直接（SSH などで）ログインするか、`machinectl shell <ユーザー>@` を使ってください
- ポートが使われている: 8787 を使っている別のプロセスがあります。`systemctl --user edit searchmcp` で `SEARCHMCP_BIND` のポートを変えてください
- システム版のユニット（`/etc/systemd/system/searchmcp.service`）と同時に動かさないでください。同じポートを取り合います
