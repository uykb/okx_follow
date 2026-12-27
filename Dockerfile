# Two-stage Dockerfile: pure Rust Axum headless API on Debian Bookworm Slim (no Node, no Alpine)
FROM rust:1-slim-bookworm AS backend-builder
RUN apt-get update \
    && apt-get install -y --no-install-recommends pkg-config gcc libc6-dev \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /app/backend
ENV CARGO_BUILD_JOBS=2
ENV CARGO_INCREMENTAL=0
COPY backend/Cargo.toml backend/Cargo.lock ./
RUN mkdir -p src && echo "fn main() {}" > src/main.rs && echo "" > src/lib.rs \
    && cargo build --release \
    && rm -rf src
COPY backend/src ./src
RUN touch src/main.rs src/lib.rs && cargo build --release && strip target/release/okx-sentinel-backend

FROM debian:bookworm-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /app
COPY --from=backend-builder /app/backend/target/release/okx-sentinel-backend /app/okx-sentinel-backend
RUN mkdir -p /app/data

ENV SERVER_HOST=0.0.0.0
ENV APP_ENV=production
ENV DATABASE_URL=sqlite:////app/data/app.db

EXPOSE 8000
STOPSIGNAL SIGTERM
HEALTHCHECK --interval=30s --timeout=5s --start-period=15s --retries=3 \
    CMD curl -fsS "http://127.0.0.1:${SERVER_PORT:-${PORT:-8000}}/health" || exit 1
CMD ["/app/okx-sentinel-backend"]
