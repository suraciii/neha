# syntax=docker/dockerfile:1.7
FROM rust:1.100.1-bookworm AS rust-build
ARG TARGETARCH
ARG CARGO_PROFILE=release
ARG CARGO_INCREMENTAL=""
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
# Share the Cargo registry and target cache mounts with deploy/space.Dockerfile
# so common workspace dependencies are not compiled twice.
RUN --mount=type=cache,id=neha-cargo-registry-${TARGETARCH},target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,id=neha-cargo-git-${TARGETARCH},target=/usr/local/cargo/git,sharing=locked \
    --mount=type=cache,id=neha-target-${TARGETARCH},target=/src/target,sharing=locked \
    set -eu; \
    if [ -z "${CARGO_INCREMENTAL}" ]; then unset CARGO_INCREMENTAL; fi; \
    cargo build --locked --profile "${CARGO_PROFILE}" -p neha-supervisor-k8s; \
    profile_dir="${CARGO_PROFILE}"; \
    if [ "${profile_dir}" = "dev" ]; then profile_dir="debug"; fi; \
    mkdir -p /out; \
    cp "/src/target/${profile_dir}/neha-supervisor-k8s" /out/neha-supervisor-k8s

FROM debian:bookworm-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --gid 10001 neha \
    && useradd --uid 10001 --gid neha --no-create-home --shell /usr/sbin/nologin neha
COPY --from=rust-build /out/neha-supervisor-k8s /usr/local/bin/neha-supervisor-k8s
USER 10001:10001
EXPOSE 8787
ENTRYPOINT ["neha-supervisor-k8s"]
