# OKX Sentinel

基于 **Rust (Axum + Tokio + SQLx/SQLite WAL + Cloudflare R2 快照)** 纯后端 API（`debian:bookworm-slim`，无 Node / 无 Alpine）与 **React 18 + Capacitor 7 离线 Android APK** 构建的 OKX 交易员信号监控、Telegram 推送、币安 USDⓈ-M 合约自动跟单与 `HYPEUSDT` 马丁网格系统。

## 核心能力

- **高可靠信号采集**：OKX REST 按交易员加锁轮询（活跃持仓 `>= 2` 突返空列表时 `1.5s` 二次复核防误平）+ OKX Public WS 实时价缓存（`25s` 鲜度、`45s` 僵尸重连、异常/断线冷却告警）。
- **跟单规则、拆单与安全网**：`copy_rules` 方向/黑白名单过滤（`REDUCE`/`CLOSE` 豁免）；有利价市价全跟、不利价市价+限价拆单；4 层防漏平（错误传播、`dedup_id` 周期防冲突、平仓重试、孤儿仓位与 `okx_` 挂单清扫）；`risk_limits` 人工暂停/连败熔断与 `outbox_jobs` 指数退避补偿队列。
- **`HYPEUSDT` 马丁网格（双向隔离）**：首仓余额 `6%`（下限 `6 USDT`）Maker 挂单超时回退市价，建仓后布置 9 层安全买单与均价 `+0.80%` 全额止盈单；`martin_` 与 `okx_` 前缀严格隔离，私有 WS + REST `userTrades` 成交去重，前端 `klinecharts` + 鉴权 SSE 实时 K 线（切后台自动断连）。
- **R2 快照持久化与优雅退出**：内置 AWS SigV4（零新增 Crate）同步 SQLite 至 Cloudflare R2，仅监控 Tier-1 关键状态变化（排除 `last_polled_at` / `consecutive_errors`），关键写操作 `1s` 防抖、`15s` 巡检、`3600s` 兜底；启动校验缺失/损坏支持 Fail-Closed（`R2_REQUIRE_RESTORE` / 自动双暂停）；`SIGTERM`/`SIGINT` 执行 `wal_checkpoint(TRUNCATE)` 并 `12s` 超时内强制刷盘。
- **双模鉴权与离线客户端**：`SHA-256` 哈希会话支持 `Authorization: Bearer` 与 `HttpOnly` Cookie 双模、`admin`/`viewer` RBAC、失败锁定与审计日志；Capacitor 7 APK（`com.uykb.okxsentinel`）支持动态配置后端地址、物理返回键、状态栏主题联动、零依赖微动效（含 `SlideToConfirm` 震动确认与 `prefers-reduced-motion`）及统一 `GMT+8` Telegram 通知。

## 目录结构

```text
OKXgd/
├── .env.example                    # 环境变量模板（严禁提交真实 .env）
├── Dockerfile                      # 两阶段纯 Rust + debian:bookworm-slim
├── .github/workflows/android-apk.yml # 云端自动构建 Android APK
├── backend/src/
│   ├── main.rs / lib.rs / config.rs / scheduler.rs / models/
│   ├── db/mod.rs                   # SQLite WAL 初始化、裁剪与 Fail-Closed 暂停
│   ├── api/                        # mod / auth / traders / positions / copytrade / martin / notifications
│   ├── collectors/                 # okx / okx_ws / binance / binance_ws / limiter
│   └── services/                   # sync / detector / copytrade / martin / pending / r2_backup / risk / rules / outbox / locks / metrics / notifier
└── frontend/
    ├── capacitor.config.ts         # Capacitor 7 配置
    ├── android/                    # Android 原生 Gradle 工程
    └── src/                        # App / pages/ / components/motion/ / lib/(api,native,date,theme)
```

## 核心 API

| 路径 | 权限 | 说明 |
| :--- | :--- | :--- |
| `GET /` · `GET /health` | 公开 | API 状态、`api_version` 与 `data.r2_backup` 同步状态 |
| `POST /api/auth/login` · `logout` · `GET /me` | 公开 / 登录 | 返回 Bearer `token`/`expires_at` 并设 Cookie |
| `GET / POST /api/v1/traders` · `PATCH / DELETE /:id` | 读 / `admin` | 监控交易员与轮询间隔 |
| `GET /api/v1/traders/:id/positions` · `POST /sync` | 读 / `admin` | 实时持仓与手动同步 |
| `GET /api/v1/notifications` · `POST /test-tg` | 读 / `admin` | 推送流水与 Telegram 测试 |
| `GET /api/v1/copytrade/{status,positions,orders,pending-orders,risk,jobs/dead}` | 已登录 | 跟单状态、仓位、挂单、流水、风控与死信 |
| `POST /api/v1/copytrade/{risk/pause,risk/resume,risk/reset-circuit,emergency-close}` | `admin` | 暂停/恢复、解除熔断与紧急全平 |
| `GET / PUT /api/v1/copytrade/rules` · `GET /api/v1/metrics/summary` | 读 / `admin` | 跟单规则与运行质量指标（P50/P95/滑点/成功率） |
| `GET /api/v1/martin/{state,klines,kline-stream}` · `POST /{pause,resume,emergency-close}` | 读 / `admin` | 马丁状态、历史/SSE 实时 K 线与控制 |
| `GET /api/v1/audit-logs` | 已登录 | 操作审计日志查询 |

## 本地开发与测试

```bash
cp .env.example .env
# 后端 (默认 :8000，支持 PORT 回退)
cd backend && cargo run
# 前端 (默认 :3000，代理 /api 与 /health)
cd frontend && npm install && npm run dev
# 测试与构建
cargo test --manifest-path backend/Cargo.toml && npm --prefix frontend run build
```

## 部署（Koyeb + Cloudflare R2 + Android APK）

1. **后端部署（Koyeb `fra`）**：关联 GitHub `main` 分支，Builder 选 `Dockerfile`（`was` 美东节点会被币安 `451` / OKX `403` 拦截；`fra` 为动态出口 IP 池，如币安要求固定 IP 白名单需配合代理或常驻 VPS）。
2. **核心环境变量**：
   - 必填：`APP_ENV=production`、`COOKIE_SECURE=true`、`ADMIN_PASSWORD`、`BINANCE_API_KEY`、`BINANCE_SECRET_KEY`、`BINANCE_COPY_TRADE_ENABLED=true`、`OKX_API_KEY`/`OKX_SECRET_KEY`/`OKX_PASSPHRASE`（监控 Orbit）、`TELEGRAM_BOT_TOKEN`/`TELEGRAM_CHAT_ID`。
   - CORS：`ALLOWED_ORIGINS` 留空时生产默认放行 `https://localhost,capacitor://localhost`。
   - R2 持久化：`R2_ENDPOINT`（**不带末尾 `/<bucket>`**）、`R2_BUCKET`、`R2_ACCESS_KEY_ID`、`R2_SECRET_ACCESS_KEY`、`R2_OBJECT_KEY=okx-sentinel/app.db`、`R2_SYNC_INTERVAL_SEC=15`、`R2_MAX_BACKUP_AGE_SEC=3600`、`R2_REQUIRE_RESTORE=true`（首次确认快照已存在后再开启）。
3. **旧库迁移与保活**：旧机执行 `sqlite3 /opt/okx_monitor/data/app.db "VACUUM INTO '/tmp/app.db'"` 后上传至 R2 并停用旧机进程防双开；用外部监控每 `20–30 min` 请求 `GET /health` 避免 Koyeb 免费实例 1 小时休眠。
4. **Android APK**：推送 `frontend/**` 或在 GitHub Actions 手动运行 `Build Android APK` 即可在 **Artifacts** 下载安装包（配置 `ANDROID_KEYSTORE_*` Secrets 自动签名 Release 包，否则产出 Debug APK）；登录页右上角可随时修改服务端地址，免重编 APK。
5. **币安账户要求**：必须设为 **单向持仓 (One-Way Mode / `BOTH`)**。
