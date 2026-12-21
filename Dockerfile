# tangent-server: one binary, one SQLite file in /data (docs/self-hosting.md).
#
#   docker build -t tangent-server .
#   docker run -d -p 127.0.0.1:7878:7878 -v tangent-data:/data tangent-server
#
# The same image is a team server (TANGENT_LAUNCH_URL + TANGENT_LAUNCH_CODE), a plain
# self-hosted server, or a launch host (TANGENT_LAUNCH_HOST=true). It makes its own secrets on
# first start and keeps them in /data/instance.env (TANGENT_KEYLESS=1).

# ---- build ------------------------------------------------------------------------------------
FROM rust:1.89-bookworm AS build
# SQLCipher links OpenSSL's libcrypto on Linux: the image encrypts its database at rest with the
# key it makes on first start (docs/security.md, "Encryption at rest").
RUN apt-get update && apt-get install -y --no-install-recommends libssl-dev pkg-config && rm -rf /var/lib/apt/lists/*
WORKDIR /src
# The wizard serves the apps' Inter font (server/src/launch/wizard.rs includes it).
COPY apple/Shared/Resources/Fonts /src/apple/Shared/Resources/Fonts
COPY docs/integrations/*.json /src/docs/integrations/
COPY server /src/server
WORKDIR /src/server
RUN cargo build --bin tangent-server --release --locked --features sqlcipher \
 && strip target/release/tangent-server \
 && cp target/release/tangent-server /tangent-server

# ---- cloudflared, pinned and checked ----------------------------------------------------------
# A launched team server reaches its address through a Cloudflare Tunnel (server/src/launch/team.rs
# starts it when TANGENT_TUNNEL_TOKEN is set), so a laptop behind a router needs no open port.
FROM debian:bookworm-slim AS cloudflared
ARG TARGETARCH
ARG CLOUDFLARED_VERSION=2025.11.1
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates curl && rm -rf /var/lib/apt/lists/*
RUN set -eu; \
  case "${TARGETARCH:-amd64}" in \
    amd64) digest=991dffd8889ee9f0147b6b48933da9e4407e68ea8c6d984f55fa2d3db4bb431d ;; \
    arm64) digest=9979dc152097a29b6de4d1ef13e2f1821c67a6f096f88cc18f0fd25106305d3a ;; \
    *) echo "no cloudflared for ${TARGETARCH}"; exit 1 ;; \
  esac; \
  curl -fsSL -o /cloudflared "https://github.com/cloudflare/cloudflared/releases/download/${CLOUDFLARED_VERSION}/cloudflared-linux-${TARGETARCH:-amd64}"; \
  echo "${digest}  /cloudflared" | sha256sum -c -; \
  chmod 755 /cloudflared

# ---- runtime ----------------------------------------------------------------------------------
FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates libssl3 tini && rm -rf /var/lib/apt/lists/* \
 && groupadd --system --gid 10001 tangent \
 && useradd --system --uid 10001 --gid tangent --home-dir /data --shell /usr/sbin/nologin tangent \
 && mkdir -p /data && chown tangent:tangent /data
COPY --from=build /tangent-server /usr/local/bin/tangent-server
COPY --from=cloudflared /cloudflared /usr/local/bin/cloudflared
ENV TANGENT_DB=/data/tangent.db \
    TANGENT_ADDR=0.0.0.0:7878 \
    TANGENT_KEYLESS=1 \
    RUST_LOG=info
USER tangent
VOLUME /data
EXPOSE 7878
HEALTHCHECK --interval=30s --timeout=5s --start-period=20s CMD ["tangent-server", "health"]
# tini reaps cloudflared and passes `docker stop` to the server, which finishes its writes.
ENTRYPOINT ["/usr/bin/tini", "--", "tangent-server"]
CMD ["serve"]
