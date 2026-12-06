# syntax=docker/dockerfile:1
FROM node:24-trixie-slim AS assets
WORKDIR /app
COPY package.json package-lock.json ./
RUN npm ci --ignore-scripts
COPY crates/templates ./crates/templates
RUN npm run build

FROM rust:trixie AS builder
WORKDIR /app
RUN apt-get update && apt-get install -y --no-install-recommends cmake && rm -rf /var/lib/apt/lists/*
COPY rust-toolchain.toml ./
RUN rustup show active-toolchain
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
COPY migrations ./migrations
COPY docs/legal ./docs/legal
ENV SQLX_OFFLINE=true
RUN --mount=type=cache,target=/usr/local/cargo/registry cargo build --locked --release --bin miropencart-app

FROM debian:trixie-slim AS runtime
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates tzdata && rm -rf /var/lib/apt/lists/*
RUN useradd -m -u 10001 appuser
WORKDIR /app
COPY --from=builder /app/target/release/miropencart-app /app/miropencart-app
COPY --from=assets /app/crates/templates/static /app/static
RUN install -d -o appuser -g appuser /app/storage
ENV STATIC_DIR=/app/static
USER appuser
EXPOSE 8080
ENTRYPOINT ["/app/miropencart-app"]
