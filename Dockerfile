FROM rust:1.83-slim AS builder

# rust-toolchain.toml di repo pin GNU Windows; override untuk build Linux.
ENV RUSTUP_TOOLCHAIN=stable-x86_64-unknown-linux-gnu
RUN apt-get update && apt-get install -y --no-install-recommends \
    pkg-config libssl-dev ca-certificates curl \
    && rm -rf /var/lib/apt/lists/*
RUN rustup target add wasm32-unknown-unknown \
    && cargo install trunk --version 0.22.2 --locked

WORKDIR /app
COPY . .
RUN cd crates/web && trunk build --release
RUN cargo build --release

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /app
COPY --from=builder /app/target/release/ambis-router /usr/local/bin/ambis-router
COPY --from=builder /app/crates/web/dist /app/crates/web/dist

ENV PORT=20128
ENV DATA_DIR=/data
ENV WEB_DIST=/app/crates/web/dist
VOLUME /data
EXPOSE 20128
CMD ["ambis-router"]
