.PHONY: help build up down logs dev-backend dev-frontend test clean

help:
	@echo "OKX Sentinel (Axum + React + SQLite) 指令集:"
	@echo "  make dev-backend   - 启动 Rust Axum 后端 (默认 :8000)"
	@echo "  make dev-frontend  - 启动 React Vite 开发服务器 (默认 :3000)"
	@echo "  make build         - 编译前端静态资源与后端 Release 二进制"
	@echo "  make test          - 运行 Rust 集成测试与前端类型/打包检查"
	@echo "  make up            - 启动 Docker Compose 单容器部署"
	@echo "  make down          - 停止容器"

dev-backend:
	cd backend && cargo run

dev-frontend:
	cd frontend && npm run dev

build:
	cd frontend && npm run build
	cd backend && cargo build --release

test:
	cd backend && cargo test
	cd frontend && npm run build

test-android:
	cd frontend/android && ./gradlew testDebugUnitTest

up:
	docker compose up -d --build

down:
	docker compose down

logs:
	docker compose logs -f

clean:
	rm -rf backend/target frontend/dist
