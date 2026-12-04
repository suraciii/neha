# syntax=docker/dockerfile:1.7
FROM rust:1.99.0-bookworm AS rust-build
WORKDIR /src
COPY Cargo.toml Cargo.lock rust-toolchain.toml ./
COPY crates ./crates
RUN cargo build --locked --release -p neha-supervisor-k8s

FROM debian:bookworm-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --gid 10001 neha \
    && useradd --uid 10001 --gid neha --no-create-home --shell /usr/sbin/nologin neha
COPY --from=rust-build /src/target/release/neha-supervisor-k8s /usr/local/bin/neha-supervisor-k8s
USER 10001:10001
EXPOSE 8787
ENTRYPOINT ["neha-supervisor-k8s"]
