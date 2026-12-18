# searchMCP のコンテナイメージ（Podman / Docker）
# ビルド: podman build -t localhost/searchmcp:latest .
# 手順: deploy/install-podman.md

FROM docker.io/library/rust:1-trixie AS build
WORKDIR /src
COPY . .
RUN cargo build --release --locked \
 && install -m 755 target/release/searchmcp /usr/local/bin/searchmcp

FROM docker.io/library/debian:trixie-slim
# Exa への HTTPS 接続で OS の証明書ストアを使う
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates \
 && rm -rf /var/lib/apt/lists/* \
 && useradd --system --uid 10001 --no-create-home --shell /usr/sbin/nologin searchmcp \
 && install -d -m 700 -o searchmcp -g searchmcp /data
COPY --from=build /usr/local/bin/searchmcp /usr/local/bin/searchmcp

# コンテナ内では全アドレスで待ち受ける。外への公開範囲はホスト側の PublishPort で絞る
ENV SEARCHMCP_BIND=0.0.0.0:8787 \
    SEARCHMCP_DATA_DIR=/data \
    RUST_LOG=info
VOLUME /data
EXPOSE 8787
USER searchmcp
STOPSIGNAL SIGTERM
ENTRYPOINT ["searchmcp"]
CMD ["serve"]
