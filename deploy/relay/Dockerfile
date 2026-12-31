# syntax=docker/dockerfile:1.7
# The self-hosted Neha P2P relay (iroh-relay protocol v3) with Neha's
# token / signed-ticket admission policy. Build from the repository root:
#
#   docker build -f deploy/relay/Dockerfile -t neha-p2p-relay:local .
#
# Only the neha-p2p crate (and its dependencies) is compiled; the Space, the
# database, the browser client, and the L7 neha-relay are not.
FROM rust:1.100.1-bookworm AS build
ARG TARGETARCH
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
RUN --mount=type=cache,id=neha-cargo-registry-${TARGETARCH},target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,id=neha-cargo-git-${TARGETARCH},target=/usr/local/cargo/git,sharing=locked \
    --mount=type=cache,id=neha-p2p-target-${TARGETARCH},target=/src/target,sharing=locked \
    set -eu; \
    cargo build --locked --release -p neha-p2p --features relay-server --bin neha-p2p-relay; \
    mkdir -p /out; \
    cp /src/target/release/neha-p2p-relay /out/neha-p2p-relay

FROM debian:bookworm-slim AS relay
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --gid 10001 neha \
    && useradd --uid 10001 --gid neha --no-create-home --shell /usr/sbin/nologin neha
COPY --from=build /out/neha-p2p-relay /usr/local/bin/neha-p2p-relay
# The relay binds TCP 80/443 and UDP 443 by default. The image runs as UID
# 10001; p2p-relay.compose.yml overrides that to root with NET_BIND_SERVICE added,
# or change the listener ports to unprivileged ones in p2p-relay.toml.
USER 10001:10001
EXPOSE 80 443 443/udp
ENTRYPOINT ["neha-p2p-relay", "--config", "/etc/neha-relay/p2p-relay.toml"]
