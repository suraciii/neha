# syntax=docker/dockerfile:1.7
FROM rust:1.99.0-bookworm AS rust-build
WORKDIR /src
COPY Cargo.toml Cargo.lock rust-toolchain.toml ./
COPY crates ./crates
COPY apps ./apps
RUN cargo build --locked --release -p neha-app --bin neha

FROM debian:bookworm-slim
# A Hosted Computer's Bot has a screen: a headless X server, a window manager,
# and one browser. The VNC server is view-only, so a viewer sees the desktop
# without being able to move it.
RUN apt-get update \
    && apt-get install -y --no-install-recommends \
        ca-certificates \
        coreutils \
        tigervnc-standalone-server \
        openbox \
        chromium \
        xfonts-base \
        fonts-noto-cjk \
        dbus-x11 \
        xdg-desktop-portal \
        xdg-desktop-portal-gtk \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --gid 10001 neha \
    && useradd --uid 10001 --gid neha --no-create-home --shell /usr/sbin/nologin neha \
    && mkdir -p /workspace \
    && chown neha:neha /workspace
COPY --from=rust-build /src/target/release/neha /usr/local/bin/neha
USER 10001:10001
WORKDIR /workspace
ENTRYPOINT ["neha", "computer", "worker"]
