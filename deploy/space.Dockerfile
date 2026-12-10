# syntax=docker/dockerfile:1.7
# One Dockerfile builds the three Rust images. Each image has its own target
# build stage so a Supervisor or Worker image never compiles the Space, the
# database, or the browser client. All three stages mount the same BuildKit
# Cargo caches, so a `docker buildx bake` (deploy/docker-bake.hcl) reuses
# compatible Cargo artifacts across targets (a target whose feature set differs
# recompiles only the units that differ), while a single `--target worker` or
# `--target supervisor` build skips the rest of the workspace.
FROM rust:1.99.0-bookworm AS rust-build-supervisor
ARG TARGETARCH
ARG CARGO_PROFILE=release
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
# The Standalone Supervisor links only its own crate and the shared kernel.
RUN --mount=type=cache,id=neha-cargo-registry-${TARGETARCH},target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,id=neha-cargo-git-${TARGETARCH},target=/usr/local/cargo/git,sharing=locked \
    --mount=type=cache,id=neha-target-${TARGETARCH},target=/src/target,sharing=locked \
    set -eu; \
    cargo build --locked --profile "${CARGO_PROFILE}" -p neha-supervisor-docker --bin neha-supervisor-docker --features bin; \
    profile_dir="${CARGO_PROFILE}"; \
    if [ "${profile_dir}" = "dev" ]; then profile_dir="debug"; fi; \
    mkdir -p /out; \
    cp "/src/target/${profile_dir}/neha-supervisor-docker" /out/neha-supervisor-docker

FROM rust:1.99.0-bookworm AS rust-build-worker
ARG TARGETARCH
ARG CARGO_PROFILE=release
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
# The Hosted Computer worker links the Computer daemon and the Bot CLI, not the
# Space, the database, or the browser client.
RUN --mount=type=cache,id=neha-cargo-registry-${TARGETARCH},target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,id=neha-cargo-git-${TARGETARCH},target=/usr/local/cargo/git,sharing=locked \
    --mount=type=cache,id=neha-target-${TARGETARCH},target=/src/target,sharing=locked \
    set -eu; \
    cargo build --locked --profile "${CARGO_PROFILE}" -p neha-computer --bin neha-worker --features daemon; \
    profile_dir="${CARGO_PROFILE}"; \
    if [ "${profile_dir}" = "dev" ]; then profile_dir="debug"; fi; \
    mkdir -p /out; \
    cp "/src/target/${profile_dir}/neha-worker" /out/neha-worker

FROM rust:1.99.0-bookworm AS rust-build-space
ARG TARGETARCH
ARG CARGO_PROFILE=release
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
# Cluster images need the optional PostgreSQL and Gateway roles; the desktop
# binary keeps the same features off.
RUN --mount=type=cache,id=neha-cargo-registry-${TARGETARCH},target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,id=neha-cargo-git-${TARGETARCH},target=/usr/local/cargo/git,sharing=locked \
    --mount=type=cache,id=neha-target-${TARGETARCH},target=/src/target,sharing=locked \
    set -eu; \
    cargo build --locked --profile "${CARGO_PROFILE}" -p neha-app --bin neha --features postgres; \
    profile_dir="${CARGO_PROFILE}"; \
    if [ "${profile_dir}" = "dev" ]; then profile_dir="debug"; fi; \
    mkdir -p /out; \
    cp "/src/target/${profile_dir}/neha" /out/neha

FROM debian:bookworm-slim AS supervisor
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/*
COPY --from=rust-build-supervisor /out/neha-supervisor-docker /usr/local/bin/neha-supervisor-docker
# The Docker socket is root-owned and Workspace management needs `fchown` to
# UID/GID 10001; the Supervisor publishes no port and stays on internal networks.
USER root
EXPOSE 8787
ENTRYPOINT ["neha-supervisor-docker", "--mode", "standalone"]

FROM debian:bookworm-slim AS worker
# A Hosted Computer's Bot has a screen: a headless X server, a window manager,
# and one browser. The VNC server is view-only, so a viewer sees the desktop
# without being able to move it.
#
# The command-line tools are the ones a Bot reaches for first when it reads a
# page, unpacks an archive, inspects a document, or queries a file. `uv` gives
# it a Python environment that writes only under its Workspace: the root
# filesystem is read-only and `/tmp` is `noexec`.
RUN apt-get update \
    && apt-get install -y --no-install-recommends \
        ca-certificates \
        coreutils \
        curl \
        file \
        git \
        jq \
        locales \
        nftables \
        poppler-utils \
        procps \
        python3 \
        python3-openpyxl \
        python3-pil \
        ripgrep \
        sqlite3 \
        unzip \
        tigervnc-standalone-server \
        openbox \
        chromium \
        xfonts-base \
        fonts-noto-cjk \
        fonts-noto-color-emoji \
        dbus-x11 \
        xdg-desktop-portal \
        xdg-desktop-portal-gtk \
    && rm -rf /var/lib/apt/lists/* \
    && sed -i 's/^# *\(C\.UTF-8 UTF-8\|zh_CN\.UTF-8 UTF-8\)/\1/' /etc/locale.gen \
    && locale-gen \
    && groupadd --gid 10001 neha \
    && useradd --uid 10001 --gid neha --no-create-home --shell /usr/sbin/nologin neha \
    && mkdir -p /workspace \
    && chown neha:neha /workspace

# Pin uv and verify the release archive before anything is unpacked. The two
# architectures are the ones the Worker image is published for.
ARG TARGETARCH
ARG UV_VERSION=0.13.13
RUN set -eu; \
    arch="${TARGETARCH:-$(dpkg --print-architecture)}"; \
    case "${arch}" in \
        amd64) uv_arch=x86_64-unknown-linux-gnu; uv_sha=f5721ccf97321af0b405ca7d615a830a332848e3dfb293bcd93e95c829ab37a9 ;; \
        arm64) uv_arch=aarch64-unknown-linux-gnu; uv_sha=0fde2c32458c8679c6abfd391a99a3c313527d777859ac2331aa9882bff0aa9e ;; \
        *) echo "unsupported architecture: ${arch}" >&2; exit 1 ;; \
    esac; \
    curl -fsSLo /tmp/uv.tar.gz \
        "https://github.com/astral-sh/uv/releases/download/${UV_VERSION}/uv-${uv_arch}.tar.gz"; \
    echo "${uv_sha}  /tmp/uv.tar.gz" | sha256sum -c -; \
    tar -xzf /tmp/uv.tar.gz -C /tmp; \
    install -m 0755 "/tmp/uv-${uv_arch}/uv" /usr/local/bin/uv; \
    install -m 0755 "/tmp/uv-${uv_arch}/uvx" /usr/local/bin/uvx; \
    rm -rf /tmp/uv.tar.gz "/tmp/uv-${uv_arch}"

# A Bot's Python environment lives in its Workspace: the root filesystem is
# read-only and `/tmp` cannot execute anything.
ENV LANG=C.UTF-8 \
    UV_CACHE_DIR=/workspace/.cache/uv \
    UV_TOOL_DIR=/workspace/.local/share/uv/tools \
    UV_PYTHON_INSTALL_DIR=/workspace/.local/share/uv/python

# The Bot's shell keeps the `neha` command name: the Worker binary is a
# multicall that serves `file get`, `chat send --file`, and `page save`.
COPY --from=rust-build-worker /out/neha-worker /usr/local/bin/neha-worker
RUN ln -s /usr/local/bin/neha-worker /usr/local/bin/neha
# A Supervisor refuses to start an `auto` Worker whose image lacks this
# marker: an older image would ignore the guard request and serve without
# the netns policy. It is the enforced part of "one version per deployment".
LABEL org.neha.egress-guard="1"
USER 10001:10001
WORKDIR /workspace
ENTRYPOINT ["neha-worker"]

FROM node:24-bookworm-slim AS ui-build
WORKDIR /src/ui
RUN corepack enable && corepack prepare pnpm@11.21.0 --activate
COPY ui/package.json ui/pnpm-lock.yaml ui/pnpm-workspace.yaml ./
RUN --mount=type=cache,id=neha-pnpm-store,target=/pnpm/store,sharing=locked \
    pnpm install --frozen-lockfile --store-dir /pnpm/store
COPY ui ./
RUN pnpm run build

FROM debian:bookworm-slim AS space
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --gid 10001 neha \
    && useradd --uid 10001 --gid neha --no-create-home --shell /usr/sbin/nologin neha
COPY --from=rust-build-space /out/neha /usr/local/bin/neha
COPY --from=ui-build /src/ui/dist /app/ui
USER 10001:10001
ENV NEHA_HOME=/data \
    HOME=/data/home \
    NEHA_DEPLOYMENT_MODE=standalone \
    NEHA_BIND=0.0.0.0 \
    NEHA_CONTAINERIZED=1 \
    NEHA_UI_DIR=/app/ui
EXPOSE 7337
ENTRYPOINT ["neha", "serve", "--port", "7337", "--ui", "/app/ui"]
