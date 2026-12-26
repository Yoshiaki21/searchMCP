# Podman コンテナ＋systemd ユーザーサービスで導入する（個人利用向け）

rootless の Podman でコンテナとして動かし、Quadlet で `systemctl --user` のサービスにする手順です。
root 権限は不要です（ログアウト後も動かす設定だけ、環境によっては `sudo` が要ります）。
コンテナを使わずに動かす場合は [install-user.md](install-user.md) を使ってください。

Podman 5.0 以降を前提にしています（Quadlet は 4.4 から使えます）。`podman --version` で確認してください。

配置先は次のとおりです。

| もの | 場所 |
|---|---|
| イメージ | `registry.gskraft.com/searchmcp:latest`（手元でビルドする） |
| Quadlet ユニット | `~/.config/containers/systemd/searchmcp.container` |
| 環境変数（APIキーなど） | `~/.config/searchmcp/env` |
| データ（SQLite） | 名前付きボリューム `searchmcp-data`（コンテナ内の `/data`） |

## 1. イメージをビルドする

リポジトリを取ってきて、リポジトリ直下の `Containerfile` でビルドします。

```bash
git clone --branch v0.1.1 https://github.com/Yoshiaki21/searchMCP.git   # 最新タグを指定
cd searchMCP
podman build -t registry.gskraft.com/searchmcp:latest .
```

初回は Rust のビルドがあるので数分かかります。

## 2. 設定ファイルを作る

```bash
install -d -m 700 ~/.config/searchmcp
install -m 600 deploy/env.example ~/.config/searchmcp/env
${EDITOR:-nano} ~/.config/searchmcp/env   # EXA_API_KEY と SEARCHMCP_ADMIN_PASSWORD を書く
```

このファイルはコンテナの起動に必須です（無いと起動に失敗します）。中身が空でも置いておいてください。
`EXA_API_KEY` は WebUI のプロバイダ画面で登録しても構いません（env に書いた値が優先されます）。

## 3. Quadlet ユニットを置いて起動する

```bash
install -D -m 644 deploy/searchmcp.container ~/.config/containers/systemd/searchmcp.container
systemctl --user daemon-reload
systemctl --user start searchmcp
systemctl --user status searchmcp
curl http://127.0.0.1:8787/healthz   # {"status":"ok",...} が返ればOK
```

Quadlet が `.container` から `searchmcp.service` を生成します。
自動起動は `.container` の `[Install]` で設定済みなので、`systemctl --user enable` は不要です（生成されたユニットには使えません）。

ログは `journalctl --user -u searchmcp -f` か `podman logs -f searchmcp` で見られます。

ユニットが見つからないと言われたら、Quadlet の変換結果を確認します。

```bash
/usr/libexec/podman/quadlet -dryrun -user
```

## 4. ログインしていなくても動かす

ユーザーサービスは、既定ではそのユーザーがログインしている間だけ動きます。
マシンの起動時から動かし、ログアウト後も止めないようにするには linger を有効にします。

```bash
loginctl enable-linger "$USER"   # 権限が足りないと言われたら sudo を付ける
```

## 5. クライアントを作る

WebUI（`http://127.0.0.1:8787/`）の「クライアント」画面で作るか、動いているコンテナの中で CLI を実行します。

```bash
podman exec searchmcp searchmcp client add opencode
```

## LAN や他のコンテナから使う場合

ユニットの既定では、ホストの `127.0.0.1:8787` だけに公開しています。
別のマシンのクライアントや、別のコンテナで動かしている Open WebUI から使う場合は、`PublishPort` を変えます。

```bash
${EDITOR:-nano} ~/.config/containers/systemd/searchmcp.container
```

```ini
PublishPort=8787:8787
```

```bash
systemctl --user daemon-reload
systemctl --user restart searchmcp
```

他のコンテナからは `http://host.containers.internal:8787/mcp` で接続できます。
LAN に公開する前に、管理者パスワードを設定しておいてください（未設定の間は `/setup` を誰でも開けます）。

## 更新

イメージをビルドし直して再起動します。Quadlet は起動のたびにコンテナを作り直すので、新しいイメージが使われます。

```bash
cd searchMCP
git fetch --tags && git checkout v0.1.2   # 新しいタグ
podman build -t localhost/searchmcp:latest .
systemctl --user restart searchmcp
podman image prune -f   # 古いイメージを消す
```

DB のマイグレーションは起動時に自動で適用されます。

## バックアップ

止めてからボリュームを書き出します（動いている間に SQLite ファイルをコピーすると壊れることがあります）。

```bash
systemctl --user stop searchmcp
podman volume export searchmcp-data -o searchmcp-data-$(date +%F).tar
systemctl --user start searchmcp
```

戻すときは `podman volume import searchmcp-data <ファイル>` を、止めた状態で実行します。

## アンインストール

```bash
systemctl --user stop searchmcp
rm ~/.config/containers/systemd/searchmcp.container
systemctl --user daemon-reload
podman image rm localhost/searchmcp:latest
# データと設定も消す場合（APIキーと使用履歴が消えます）
# podman volume rm searchmcp-data && rm -r ~/.config/searchmcp
```

## うまく動かないとき

- `Failed to connect to bus` と出る: `su` や `sudo -u` で切り替えたシェルでは `systemctl --user` が使えません。そのユーザーで直接（SSH などで）ログインするか、`machinectl shell <ユーザー>@` を使ってください
- 起動直後に止まる: `journalctl --user -u searchmcp` を見てください。`~/.config/searchmcp/env` が無い、またはイメージ `localhost/searchmcp:latest` をビルドしていないことが多いです
- ポートが使われている: [install-user.md](install-user.md) のユーザーサービスやシステム版のユニットと同時に動かしていないか確認してください。同じポートを取り合います
