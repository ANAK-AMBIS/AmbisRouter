FROM node:22-alpine AS web-builder
WORKDIR /web
COPY web/package*.json ./
RUN npm ci
COPY web/ ./
RUN npm run build

FROM rust:1.99-slim-bookworm AS builder

# rust-toolchain.toml di repo pin GNU Windows; override untuk build Linux.
ENV RUSTUP_TOOLCHAIN=stable-x86_64-unknown-linux-gnu
RUN apt-get update && apt-get install -y --no-install-recommends \
    pkg-config libssl-dev ca-certificates curl \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /app
COPY . .
# Dashboard ditanam ke exe saat kompilasi.
COPY --from=web-builder /web/dist ./web/dist
RUN cargo build --release --locked

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /app
COPY --from=builder /app/target/release/ambis-router /usr/local/bin/ambis-router

ENV PORT=20128
ENV DATA_DIR=/data
# Di dalam container harus terbuka; batasi lewat pemetaan port (lihat docker-compose.yml).
ENV HOST=0.0.0.0
ENV OPEN_BROWSER=0
VOLUME /data
EXPOSE 20128
CMD ["ambis-router"]
