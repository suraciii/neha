# syntax=docker/dockerfile:1.7
# Each Rust image has its own target
# build stage so a Supervisor, Worker, Space, or Relay image never compiles the
# others' crates, the database, or the browser client. The GNU build stages
# mount the same BuildKit Cargo caches, so a `docker buildx bake`
# (deploy/docker-bake.hcl) reuses compatible Cargo artifacts across targets (a
# target whose feature set differs recompiles only the units that differ),
# while a single `--target worker` or `--target relay` build skips the rest of
# the workspace.
FROM rust:1.100.1-bookworm AS rust-build-supervisor
ARG TARGETARCH
ARG CARGO_PROFILE=release
ARG CARGO_INCREMENTAL=""
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
# The Standalone Supervisor links only its own crate and the shared kernel.
RUN --mount=type=cache,id=neha-cargo-registry-${TARGETARCH},target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,id=neha-cargo-git-${TARGETARCH},target=/usr/local/cargo/git,sharing=locked \
    --mount=type=cache,id=neha-target-${TARGETARCH},target=/src/target,sharing=locked \
    set -eu; \
    if [ -z "${CARGO_INCREMENTAL}" ]; then unset CARGO_INCREMENTAL; fi; \
    cargo build --locked --profile "${CARGO_PROFILE}" -p neha-supervisor-docker --bin neha-supervisor-docker --features bin; \
    profile_dir="${CARGO_PROFILE}"; \
    if [ "${profile_dir}" = "dev" ]; then profile_dir="debug"; fi; \
    mkdir -p /out; \
    cp "/src/target/${profile_dir}/neha-supervisor-docker" /out/neha-supervisor-docker

FROM rust:1.100.1-bookworm AS rust-build-worker
ARG TARGETARCH
ARG CARGO_PROFILE=release
ARG CARGO_INCREMENTAL=""
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
# The Hosted Computer worker links the Computer daemon and the Bot CLI, not the
# Space, the database, or the browser client.
RUN --mount=type=cache,id=neha-cargo-registry-${TARGETARCH},target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,id=neha-cargo-git-${TARGETARCH},target=/usr/local/cargo/git,sharing=locked \
    --mount=type=cache,id=neha-target-${TARGETARCH},target=/src/target,sharing=locked \
    set -eu; \
    if [ -z "${CARGO_INCREMENTAL}" ]; then unset CARGO_INCREMENTAL; fi; \
    cargo build --locked --profile "${CARGO_PROFILE}" -p neha-computer-daemon --bin neha-worker; \
    profile_dir="${CARGO_PROFILE}"; \
    if [ "${profile_dir}" = "dev" ]; then profile_dir="debug"; fi; \
    mkdir -p /out; \
    cp "/src/target/${profile_dir}/neha-worker" /out/neha-worker

# Build natively on each release runner. Alpine's rustc uses the matching
# x86_64-unknown-linux-musl or aarch64-unknown-linux-musl target by default.
FROM rust:1.100.1-alpine3.23 AS rust-build-worker-musl
ARG TARGETARCH
ARG CARGO_PROFILE=release
ARG CARGO_INCREMENTAL=""
RUN apk add --no-cache build-base cmake linux-headers perl
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
RUN --mount=type=cache,id=neha-musl-registry-${TARGETARCH},target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,id=neha-musl-target-${TARGETARCH},target=/src/target,sharing=locked \
    set -eu; \
    if [ -z "${CARGO_INCREMENTAL}" ]; then unset CARGO_INCREMENTAL; fi; \
    cargo build --locked --profile "${CARGO_PROFILE}" -p neha-computer-daemon --bin neha-worker; \
    profile_dir="${CARGO_PROFILE}"; \
    if [ "${profile_dir}" = dev ]; then profile_dir=debug; fi; \
    mkdir -p /out; \
    cp "target/${profile_dir}/neha-worker" /out/neha-worker; \
    ln -s neha-worker /out/neha

# The guard runs before dropping privileges. Neither its loader nor any
# library it uses may come from the selected business image.
FROM alpine:3.23 AS worker-tools
ARG TARGETARCH
RUN apk add --no-cache build-base curl libmnl-dev libmnl-static libnftnl-dev linux-headers
RUN set -eu; \
    case "$TARGETARCH" in \
      amd64) sum=c5b0666b4cb676901f90dfcb37106783c5fe2077b04590973b885950611b30ee ;; \
      arm64) sum=eae1d3aa50c48fb23b8cbdf4e369d0910dfc538566bfd09df89a774aa84a48b9 ;; \
      *) exit 1 ;; \
    esac; \
    mkdir /out; \
    curl -fsSL --retry 3 "https://github.com/krallin/tini/releases/download/v0.19.0/tini-static-${TARGETARCH}" -o /out/tini; \
    echo "$sum  /out/tini" | sha256sum -c -; \
    chmod 755 /out/tini
RUN set -eu; \
    curl -fsSL --retry 3 https://netfilter.org/projects/nftables/files/nftables-1.1.5.tar.xz -o nft.tar.xz; \
    echo '1daf10f322e14fd90a017538aaf2c034d7cc1eb1cc418ded47445d714ea168d4  nft.tar.xz' | sha256sum -c -; \
    tar -xf nft.tar.xz; \
    cd nftables-1.1.5; \
    ./configure --disable-shared --enable-static --without-cli --disable-man-doc --disable-debug --with-mini-gmp; \
    make -j"$(nproc)" LDFLAGS=-all-static src/nft; \
    install -s -m 755 src/nft /out/nft
COPY --from=rust-build-worker-musl /out/ /out/
RUN set -eu; \
    mkdir -p /workspace-empty; \
    for binary in /out/neha-worker /out/tini /out/nft; do \
      readelf -l -d "$binary" > /tmp/elf; \
      if grep -Eq 'INTERP|NEEDED' /tmp/elf; then echo "not static: $binary"; exit 1; fi; \
    done; \
    /out/neha-worker --version; /out/tini --version; /out/nft --version

FROM scratch AS worker-bin
COPY --from=worker-tools /out/ /bin/
COPY --from=rust-build-worker-musl /etc/ssl/certs/ca-certificates.crt /etc/ssl/certs/ca-certificates.crt
COPY --from=worker-tools --chown=10001:10001 /workspace-empty /workspace
USER 10001:10001
WORKDIR /workspace
ENTRYPOINT ["/bin/neha-worker"]

FROM rust:1.100.1-bookworm AS rust-build-space
ARG TARGETARCH
ARG CARGO_PROFILE=release
ARG CARGO_INCREMENTAL=""
ARG NEHA_BUILD_ID=""
ARG NEHA_RELEASE_CHANNEL=stable
ARG NEHA_RELEASE_BASE_URL=""
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
COPY eng/office-runtime/manifest-v1.json ./eng/office-runtime/manifest-v1.json
COPY eng/office-runtime/sitecustomize.py ./eng/office-runtime/sitecustomize.py
# Cluster images need the optional PostgreSQL and Gateway roles; the desktop
# binary keeps the same features off.
RUN --mount=type=cache,id=neha-cargo-registry-${TARGETARCH},target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,id=neha-cargo-git-${TARGETARCH},target=/usr/local/cargo/git,sharing=locked \
    --mount=type=cache,id=neha-target-${TARGETARCH},target=/src/target,sharing=locked \
    set -eu; \
    if [ -z "${CARGO_INCREMENTAL}" ]; then unset CARGO_INCREMENTAL; fi; \
    NEHA_BUILD_ID="${NEHA_BUILD_ID}" \
    NEHA_RELEASE_CHANNEL="${NEHA_RELEASE_CHANNEL}" \
    NEHA_RELEASE_BASE_URL="${NEHA_RELEASE_BASE_URL}" \
    cargo build --locked --profile "${CARGO_PROFILE}" -p neha-app --bin neha --features postgres; \
    profile_dir="${CARGO_PROFILE}"; \
    if [ "${profile_dir}" = "dev" ]; then profile_dir="debug"; fi; \
    mkdir -p /out; \
    cp "/src/target/${profile_dir}/neha" /out/neha

FROM rust:1.100.1-bookworm AS rust-build-relay
ARG TARGETARCH
ARG CARGO_PROFILE=release
ARG CARGO_INCREMENTAL=""
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
# The Relay server is a standalone binary with no Space, database, or browser
# client.
RUN --mount=type=cache,id=neha-cargo-registry-${TARGETARCH},target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,id=neha-cargo-git-${TARGETARCH},target=/usr/local/cargo/git,sharing=locked \
    --mount=type=cache,id=neha-target-${TARGETARCH},target=/src/target,sharing=locked \
    set -eu; \
    if [ -z "${CARGO_INCREMENTAL}" ]; then unset CARGO_INCREMENTAL; fi; \
    cargo build --locked --profile "${CARGO_PROFILE}" -p neha-relay --bin neha-relay --no-default-features --features server; \
    profile_dir="${CARGO_PROFILE}"; \
    if [ "${profile_dir}" = "dev" ]; then profile_dir="debug"; fi; \
    mkdir -p /out; \
    cp "/src/target/${profile_dir}/neha-relay" /out/neha-relay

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
        ffmpeg \
        file \
        fontconfig \
        git \
        jq \
        libatomic1 \
        libreoffice-calc \
        libreoffice-impress \
        libreoffice-writer \
        locales \
        nftables \
        pandoc \
        poppler-data \
        poppler-utils \
        procps \
        python3 \
        python3-docx \
        python3-matplotlib \
        python3-openpyxl \
        python3-pandas \
        python3-pypdf \
        python3-pil \
        python3-reportlab \
        ripgrep \
        sqlite3 \
        unzip \
        tigervnc-standalone-server \
        openbox \
        chromium \
        xfonts-base \
        fonts-noto-cjk \
        fonts-noto-color-emoji \
        fonts-wqy-zenhei \
        dbus-x11 \
        ibus \
        ibus-gtk3 \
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
ARG UV_VERSION=0.14.0
RUN set -eu; \
    arch="${TARGETARCH:-$(dpkg --print-architecture)}"; \
    case "${arch}" in \
        amd64) uv_arch=x86_64-unknown-linux-gnu; uv_sha=5ef099434875a9c9178db4c6d058b829f9b0619aaf9258ee38dec848acc216b9 ;; \
        arm64) uv_arch=aarch64-unknown-linux-gnu; uv_sha=8c02faed8eca1fba99194a9ee56c4795ff78d894bb28559cc2898257d7a88fef ;; \
        *) echo "unsupported architecture: ${arch}" >&2; exit 1 ;; \
    esac; \
    curl -fsSLo /tmp/uv.tar.gz \
        "https://github.com/astral-sh/uv/releases/download/${UV_VERSION}/uv-${uv_arch}.tar.gz"; \
    echo "${uv_sha}  /tmp/uv.tar.gz" | sha256sum -c -; \
    tar -xzf /tmp/uv.tar.gz -C /tmp; \
    install -m 0755 "/tmp/uv-${uv_arch}/uv" /usr/local/bin/uv; \
    install -m 0755 "/tmp/uv-${uv_arch}/uvx" /usr/local/bin/uvx; \
    rm -rf /tmp/uv.tar.gz "/tmp/uv-${uv_arch}"

# A Bot's JavaScript toolchain is the Node.js LTS the image pins, installed
# under `/usr/local` so the read-only root filesystem never needs writing.
# Verify the release archive before anything is unpacked; the two
# architectures are the ones the Worker image is published for.
ARG NODE_VERSION=26.15.0
RUN set -eu; \
    arch="${TARGETARCH:-$(dpkg --print-architecture)}"; \
    case "${arch}" in \
        amd64) node_arch=linux-x64; node_sha=a531f5c08156828506cb0db029ef0ed4c4411482a2961763bcb1408ff2dbc0c0 ;; \
        arm64) node_arch=linux-arm64; node_sha=7fee839b2ac4e5f1ed4cf56c2e484b317e9ca8e06b7829fa10ba465a98251e67 ;; \
        *) echo "unsupported architecture: ${arch}" >&2; exit 1 ;; \
    esac; \
    curl -fsSLo /tmp/node.tar.gz \
        "https://nodejs.org/dist/v${NODE_VERSION}/node-v${NODE_VERSION}-${node_arch}.tar.gz"; \
    echo "${node_sha}  /tmp/node.tar.gz" | sha256sum -c -; \
    tar -xzf /tmp/node.tar.gz -C /usr/local --strip-components=1 --no-same-owner \
        --exclude=CHANGELOG.md --exclude=README.md; \
    rm -f /tmp/node.tar.gz; \
    node --version; \
    npm --version

# pnpm is installed as its standalone executable, not through `corepack
# prepare`: corepack writes the package manager into `/workspace`, which the
# Worker's PVC mounts over at run time, and it would fetch the package at run
# time under an egress policy that allows no such download. The pinned release
# archive is verified before the executable is installed.
ARG PNPM_VERSION=12.29.0
RUN set -eu; \
    arch="${TARGETARCH:-$(dpkg --print-architecture)}"; \
    case "${arch}" in \
        amd64) pnpm_arch=linux-x64; pnpm_sha=a53b536f534d100d1b1d7e7409495910bd52b2014a73156ae1dd463db8b61eaf ;; \
        arm64) pnpm_arch=linux-arm64; pnpm_sha=62da1af9a1f23233c9871b5501cfc5ba380d985f9e584018871314d7359780e2 ;; \
        *) echo "unsupported architecture: ${arch}" >&2; exit 1 ;; \
    esac; \
    curl -fsSLo /tmp/pnpm.tar.gz \
        "https://github.com/pnpm/pnpm/releases/download/v${PNPM_VERSION}/pnpm-${pnpm_arch}.tar.gz"; \
    echo "${pnpm_sha}  /tmp/pnpm.tar.gz" | sha256sum -c -; \
    tar -xzf /tmp/pnpm.tar.gz -C /tmp; \
    install -m 0755 /tmp/pnpm /usr/local/bin/pnpm; \
    rm -rf /tmp/pnpm.tar.gz /tmp/pnpm /tmp/dist; \
    pnpm --version

# Debian bookworm has no `python3-pptx` package, so uv installs the pinned
# wheel and its transitive dependencies into the system Python at build time.
# Every package is version- and hash-locked for both Worker architectures.
#
# Reportlab cannot load the CFF outlines of `fonts-noto-cjk`, and matplotlib
# 3.6.3 only indexes the JP face of that TTC. `fonts-wqy-zenhei` is a
# TrueType collection whose `WenQuanYi Zen Hei` face both libraries find, so
# system matplotlib defaults and the build smoke tests use it. `poppler-data`
# supplies the CJK CMaps for non-embedded CID PDFs.
COPY deploy/office-requirements.txt /tmp/office-requirements.txt
RUN uv pip install --system --break-system-packages --no-cache \
        --require-hashes -r /tmp/office-requirements.txt \
    && rm -f /tmp/office-requirements.txt \
    && sed -i \
        -e 's/^#font.sans-serif:.*/font.sans-serif: WenQuanYi Zen Hei, DejaVu Sans/' \
        -e 's/^#axes.unicode_minus:.*/axes.unicode_minus: False/' /etc/matplotlibrc \
    && sed -i 's#<cachedir prefix="xdg">fontconfig</cachedir>#<cachedir>/tmp/fontconfig</cachedir>#' /etc/fonts/fonts.conf \
    && MPLBACKEND=Agg MPLCONFIGDIR=/tmp/matplotlib python3 -c 'import docx, matplotlib, openpyxl, pandas, pypdf, pptx, reportlab' \
    && MPLBACKEND=Agg MPLCONFIGDIR=/tmp/matplotlib python3 -c 'import warnings, matplotlib; warnings.filterwarnings("error", message=".*findfont.*"); matplotlib.use("Agg"); assert matplotlib.rcParams["font.sans-serif"][0] == "WenQuanYi Zen Hei"; assert matplotlib.rcParams["axes.unicode_minus"] is False; from matplotlib import font_manager, pyplot; assert font_manager.findfont(font_manager.FontProperties(family="WenQuanYi Zen Hei"), fallback_to_default=False).endswith("wqy-zenhei.ttc"); fig, ax = pyplot.subplots(figsize=(4, 2)); ax.bar(["一班", "二班"], [85, 92]); ax.set_title("中文成绩图表"); fig.savefig("/tmp/w209-matplotlib-smoke.png")' \
    && test -s /tmp/w209-matplotlib-smoke.png \
    && python3 -c 'from reportlab.pdfbase import pdfmetrics; from reportlab.pdfbase.ttfonts import TTFont; from reportlab.pdfgen import canvas; pdfmetrics.registerFont(TTFont("WenQuanYiZenHei", "/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc", subfontIndex=0)); c = canvas.Canvas("/tmp/w209-reportlab-smoke.pdf"); c.setFont("WenQuanYiZenHei", 18); c.drawString(72, 720, "中文 PDF 烟测 成绩统计"); c.save()' \
    && pdftotext /tmp/w209-reportlab-smoke.pdf - | grep -q '中文 PDF 烟测 成绩统计' \
    && pdftoppm -png -r 100 /tmp/w209-reportlab-smoke.pdf /tmp/w209-reportlab-smoke \
    && test -s /tmp/w209-reportlab-smoke-1.png \
    && python3 -c 'from reportlab.pdfbase import pdfmetrics; from reportlab.pdfbase.cidfonts import UnicodeCIDFont; from reportlab.pdfgen import canvas; pdfmetrics.registerFont(UnicodeCIDFont("STSong-Light")); c = canvas.Canvas("/tmp/w209-cid-smoke.pdf"); c.setFont("STSong-Light", 18); c.drawString(72, 720, "中文 CID 烟测 成绩统计"); c.save()' \
    && pdftotext /tmp/w209-cid-smoke.pdf - | grep -q '中文 CID 烟测 成绩统计' \
    && pdftoppm -png -r 100 /tmp/w209-cid-smoke.pdf /tmp/w209-cid-smoke \
    && test -s /tmp/w209-cid-smoke-1.png \
    && fc-cache -f \
    && soffice --version \
    && pandoc --version \
    && fc-list | grep -qi 'Noto Sans CJK SC' \
    && fc-list | grep -qi 'WenQuanYi Zen Hei' \
    && test -f /usr/share/poppler/cMap/Adobe-GB1/UniGB-UCS2-H \
    && rm -rf /tmp/matplotlib /tmp/fontconfig /tmp/w209-matplotlib-smoke.png /tmp/w209-reportlab-smoke.pdf /tmp/w209-reportlab-smoke-1.png /tmp/w209-cid-smoke.pdf /tmp/w209-cid-smoke-1.png

# himalaya is the single-file Rust mail CLI the official email plugin drives.
# Verify the pinned release archive for both Worker architectures before the
# static binary is installed; the root filesystem stays read-only at run time.
ARG HIMALAYA_VERSION=3.0.0
RUN set -eu; \
    arch="${TARGETARCH:-$(dpkg --print-architecture)}"; \
    case "${arch}" in \
        amd64) himalaya_arch=x86_64-linux; himalaya_sha=508514408465f03578b36d2c57e7ad5bbcfd023193931d7524a3a36664a2128b ;; \
        arm64) himalaya_arch=aarch64-linux; himalaya_sha=2045bb610f8c6829866a5f89f5e0e91606c3612c66533ff93c7eebbf36c1815f ;; \
        *) echo "unsupported architecture: ${arch}" >&2; exit 1 ;; \
    esac; \
    curl -fsSLo /tmp/himalaya.tgz \
        "https://github.com/pimalaya/himalaya/releases/download/v${HIMALAYA_VERSION}/himalaya.${himalaya_arch}.tgz"; \
    echo "${himalaya_sha}  /tmp/himalaya.tgz" | sha256sum -c -; \
    tar -xzf /tmp/himalaya.tgz -C /tmp himalaya; \
    install -m 0755 /tmp/himalaya /usr/local/bin/himalaya; \
    rm -f /tmp/himalaya.tgz /tmp/himalaya; \
    himalaya --version

# gh is the GitHub CLI the coding Skill drives for private repositories,
# branch pushes, and pull requests. Verify the pinned release archive for both
# Worker architectures before the binary is installed; the root filesystem
# stays read-only at run time.
ARG GH_VERSION=2.108.0
RUN set -eu; \
    arch="${TARGETARCH:-$(dpkg --print-architecture)}"; \
    case "${arch}" in \
        amd64) gh_arch=amd64; gh_sha=09e70fd99387e52be0194131aafbac111d3404970ccc0a936f77654bba5f691e ;; \
        arm64) gh_arch=arm64; gh_sha=46bb1b078dc84ce817b6a14dc1eeb3e1d7c7e6c16f61a84b73ed8a2f4466df02 ;; \
        *) echo "unsupported architecture: ${arch}" >&2; exit 1 ;; \
    esac; \
    curl -fsSLo /tmp/gh.tgz \
        "https://github.com/cli/cli/releases/download/v${GH_VERSION}/gh_${GH_VERSION}_linux_${gh_arch}.tar.gz"; \
    echo "${gh_sha}  /tmp/gh.tgz" | sha256sum -c -; \
    tar -xzf /tmp/gh.tgz -C /tmp "gh_${GH_VERSION}_linux_${gh_arch}/bin/gh"; \
    install -m 0755 "/tmp/gh_${GH_VERSION}_linux_${gh_arch}/bin/gh" /usr/local/bin/gh; \
    rm -rf /tmp/gh.tgz "/tmp/gh_${GH_VERSION}_linux_${gh_arch}"; \
    gh --version

# A Bot's tools write only under its Workspace: the root filesystem is
# read-only and `/tmp` cannot execute anything. The Worker process carries
# these values, and its shell inherits exactly this list
# (`crates/neha-computer/src/local/shell.rs`), so `uv tool install`,
# `npm install -g`, and `pnpm add -g` put their CLIs in one directory on the
# mounted Workspace: `/workspace/.local/bin`.
#
# pnpm 12 puts global CLIs in `$PNPM_HOME/bin`, so `PNPM_HOME` is the parent
# directory and not the bin directory itself. `npm_config_store_dir` is the
# npm-side setting; pnpm 12 reads its own `pnpm_config_store_dir`, and both
# point the caches at the persistent Workspace.
ENV LANG=C.UTF-8 \
    HOME=/home/neha \
    UV_CACHE_DIR=/workspace/.cache/uv \
    UV_TOOL_DIR=/workspace/.local/share/uv/tools \
    UV_PYTHON_INSTALL_DIR=/workspace/.local/share/uv/python \
    UV_TOOL_BIN_DIR=/workspace/.local/bin \
    NPM_CONFIG_PREFIX=/workspace/.local \
    npm_config_cache=/workspace/.cache/npm \
    PNPM_HOME=/workspace/.local \
    npm_config_store_dir=/workspace/.cache/pnpm \
    pnpm_config_store_dir=/workspace/.cache/pnpm \
    MPLBACKEND=Agg \
    MPLCONFIGDIR=/tmp/matplotlib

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
COPY ui/patches ./patches
RUN --mount=type=cache,id=neha-pnpm-store,target=/pnpm/store,sharing=locked \
    pnpm install --frozen-lockfile --store-dir /pnpm/store
COPY ui ./
# Dependencies are already frozen-installed in the previous layer; disable
# pnpm's pre-run workspace check so a cached install layer paired with a newer
# `COPY ui ./` mtime never triggers an implicit `pnpm install` without the
# store cache mount.
RUN pnpm --config.verify-deps-before-run=false run build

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

FROM debian:bookworm-slim AS relay
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --gid 10001 neha \
    && useradd --uid 10001 --gid neha --no-create-home --shell /usr/sbin/nologin neha
COPY --from=rust-build-relay /out/neha-relay /usr/local/bin/neha-relay
USER 10001:10001
EXPOSE 8080
ENTRYPOINT ["neha-relay"]
