# Multi-stage Dockerfile: builds React SPA + Rust Axum single binary with SQLite
FROM node:22-alpine AS frontend-builder
WORKDIR /app/frontend
ENV NODE_OPTIONS="--max-old-space-size=1024"
COPY frontend/package*.json ./
RUN npm ci
COPY frontend/ ./
RUN npm run build

FROM rust:alpine AS backend-builder
RUN apk add --no-cache musl-dev gcc
WORKDIR /app/backend
ENV CARGO_BUILD_JOBS=2
ENV CARGO_INCREMENTAL=0
COPY backend/Cargo.toml backend/Cargo.lock ./
RUN mkdir -p src && echo "fn main() {}" > src/main.rs && echo "" > src/lib.rs \
    && cargo build --release \
    && rm -rf src
COPY backend/src ./src
RUN touch src/main.rs src/lib.rs && cargo build --release && strip target/release/okx-sentinel-backend

FROM alpine:3.21
RUN apk add --no-cache ca-certificates curl
WORKDIR /app
COPY --from=backend-builder /app/backend/target/release/okx-sentinel-backend /app/okx-sentinel-backend
COPY --from=frontend-builder /app/frontend/dist /app/frontend/dist
RUN mkdir -p /app/data

ENV SERVER_HOST=0.0.0.0
ENV DATABASE_URL=sqlite:////app/data/app.db
ENV STATIC_DIR=/app/frontend/dist

EXPOSE 8000
STOPSIGNAL SIGTERM
HEALTHCHECK --interval=30s --timeout=5s --start-period=15s --retries=3 \
    CMD curl -fsS "http://127.0.0.1:${SERVER_PORT:-${PORT:-8000}}/health" || exit 1
CMD ["/app/okx-sentinel-backend"]
