# Multi-stage Dockerfile: builds React SPA + Rust Axum single binary with SQLite
FROM node:22-alpine AS frontend-builder
WORKDIR /app/frontend
COPY frontend/package*.json ./
RUN npm ci
COPY frontend/ ./
RUN npm run build

FROM rust:alpine AS backend-builder
RUN apk add --no-cache musl-dev gcc
WORKDIR /app/backend
COPY backend/Cargo.toml backend/Cargo.lock ./
COPY backend/src ./src
RUN cargo build --release && strip target/release/okx-sentinel-backend

FROM alpine:3.21
RUN apk add --no-cache ca-certificates curl
WORKDIR /app
COPY --from=backend-builder /app/backend/target/release/okx-sentinel-backend /app/okx-sentinel-backend
COPY --from=frontend-builder /app/frontend/dist /app/frontend/dist
RUN mkdir -p /app/data

ENV SERVER_HOST=0.0.0.0
ENV SERVER_PORT=8000
ENV DATABASE_URL=sqlite:////app/data/app.db
ENV STATIC_DIR=/app/frontend/dist

EXPOSE 8000
CMD ["/app/okx-sentinel-backend"]
