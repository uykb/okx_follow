# OKX Sentinel

基于 **Rust (Axum + Tokio + SQLx/SQLite WAL + Cloudflare R2 快照)** 纯后端 API（`debian:bookworm-slim`，无 Node / 无 Alpine）与 **React 18 + Capacitor 7 独立 Android APK** 构建的 OKX 交易员信号监控、Telegram 推送、币安 USDⓈ-M 合约自动跟单与 `HYPEUSDT` 马丁网格系统。

## 核心能力

- **高可靠信号采集与共享推送**：OKX REST 按交易员加锁轮询（活跃持仓 `>= 2` 突返空列表时 `1.5s` 二次复核防误平）+ OKX Public WS 实时价缓存（`25s` 鲜度、`45s` 僵尸重连）；后端共享 K 线中心与 `ETag`/`304` 协商缓存，全站响应启用 **gzip 压缩（自动排除 `text/event-stream` SSE）**。
- **跟单规则、风控与补偿队列**：`copy_rules` 方向/黑白名单过滤（`REDUCE`/`CLOSE` 豁免）；有利价市价全跟、不利价市价+限价拆单；4 层防漏平（错误传播、`dedup_id` 防冲突、平仓重试、孤儿仓位与 `okx_` 挂单清扫）；支持 `PUT /api/v1/copytrade/risk` 调整风控阈值、人工暂停/连败熔断及 `outbox_jobs` 死信队列 **retry/dismiss**。
- **`HYPEUSDT` 马丁网格（双向隔离）**：首仓余额 `6%`（下限 `6 USDT`）Maker 挂单超时回退市价，建仓后布置 9 层安全买单与均价 `+0.80%` 全额止盈单；`martin_` 与 `okx_` 前缀严格隔离，私有 WS + REST `userTrades` 成交去重，前端 `klinecharts` 支持全屏横屏与鉴权 SSE 实时更新（切后台自动断连）。
- **R2 快照与系统运维**：内置 AWS SigV4 同步 SQLite 至 Cloudflare R2（仅监控 Tier-1 关键状态变化，`1s` 防抖、`15s` 巡检、`3600s` 兜底，支持 Fail-Closed 启动校验与优雅停机 `wal_checkpoint(TRUNCATE)`）；提供 `GET /api/v1/system/diagnostics`、手动备份 `POST /api/v1/system/backup` 及运行期设置 `/api/v1/settings`（告警静音、静默时段、Telegram 开关）。
- **独立 Android APK（P0/P1/P2）**：Capacitor 7 原生壳（`com.uykb.okxsentinel`）已移除废弃 PWA `sw.js`/`manifest.json`，全页面统一为 **移动端单列 / 平板双列响应式卡片**；原生层集成 **Keystore AES-GCM** 凭证加密、**生物识别锁（Biometric Lock）**、**防截屏（`FLAG_SECURE`）**、**Android 15 FGS `onTimeout` + `BootReceiver` + `NetworkCallback`** 保活恢复、**单色自适应图标与 App Shortcuts**、**应用内 APK 检查更新** 与 **环形缓冲崩溃日志导出**。

## 目录结构

```text
OKXgd/
├── .env.example                      # 环境变量模板（严禁提交真实 .env）
├── Dockerfile                        # 两阶段纯 Rust + debian:bookworm-slim
├── .github/workflows/android-apk.yml # 云端自动构建 Android APK
├── backend/src/
│   ├── main.rs / lib.rs / config.rs / scheduler.rs / models/
│   ├── db/mod.rs                     # SQLite WAL 初始化、裁剪与 Fail-Closed 暂停
│   ├── api/                          # mod / auth / traders / positions / copytrade / martin / notifications / system
│   ├── collectors/                   # okx / okx_ws / binance / binance_ws / limiter
│   └── services/                     # sync / detector / copytrade / martin / pending / r2_backup / risk / rules / outbox / locks / metrics / notifier
└── frontend/
    ├── capacitor.config.ts           # Capacitor 7 配置
    ├── android/                      # Android 原生 Gradle 工程（Keystore/Biometric/FGS/Updater/LogBuffer）
    └── src/                          # App / pages/ / components/motion/ / lib/(api,native,queryCache,date,theme)
```

## 核心 API

| 路径 | 权限 | 说明 |
| :--- | :--- | :--- |
| `GET /` · `GET /health` | 公开 | API 状态、版本兼容信息与 `data.r2_backup` 同步状态 |
| `POST /api/auth/login` · `logout` · `GET /me` | 公开 / 登录 | `SHA-256` 双模会话（Bearer + `HttpOnly` Cookie） |
| `GET /api/v1/auth/sessions` · `DELETE /:id` · `POST /auth/logout-all` | 已登录 | 多设备活跃会话查询、单设备下线与全部注销 |
| `GET /api/v1/app/snapshot` | 已登录 | 首页聚合快照（交易员/跟单/马丁/告警计数），降低移动端轮询开销 |
| `GET /api/v1/alerts` · `POST /read` · `/:id/ack` · `/test` · `GET /stream` | 已登录 | 告警中心、已读/确认、游标分页（`before_id`）与 SSE 延迟补拉恢复 |
| `GET / PUT /api/v1/settings` | 读 / `admin` | 运行期设置：告警静音、静默时段、Telegram 推送开关 |
| `GET /api/v1/system/diagnostics` · `POST /api/v1/system/backup` | `admin` | 系统诊断快照与手动触发 R2 备份 |
| `GET / POST /api/v1/traders` · `PATCH / DELETE /:id` · `POST /:id/sync` | 读 / `admin` | 监控交易员、轮询周期与手动同步 |
| `GET /api/v1/traders/:id/positions` · `GET /api/v1/notifications` · `POST /test-tg` | 读 / `admin` | 实时持仓、推送流水（支持 `before_id` 游标）与 TG 测试 |
| `GET /api/v1/copytrade/{status,positions,orders,pending-orders,risk,jobs/dead}` | 已登录 | 跟单状态、仓位、挂单、流水、风控与死信队列 |
| `PUT /api/v1/copytrade/risk` · `POST /risk/{pause,resume,reset-circuit}` · `POST /emergency-close` | `admin` | 风控参数更新、暂停/恢复、解除熔断与紧急全平 |
| `POST /api/v1/copytrade/jobs/:id/retry` · `DELETE /jobs/:id` | `admin` | `outbox_jobs` 死信任务手动重试或忽略 |
| `GET / PUT /api/v1/copytrade/rules` · `GET /api/v1/metrics/summary` | 读 / `admin` | 跟单规则与运行质量指标（P50/P95/滑点/成功率） |
| `GET /api/v1/martin/{state,klines,kline-stream}` · `POST /{pause,resume,emergency-close}` | 读 / `admin` | 马丁状态、支持 `ETag`/`304` 的 K 线、SSE 实时流与控制 |
| `GET /api/v1/audit-logs` | 已登录 | 操作审计日志查询（支持 `before_id` 游标分页） |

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

1. **后端部署（Koyeb `fra`）**：关联 GitHub `main` 分支，Builder 选 `Dockerfile`（`was` 节点会被币安 `451` / OKX `403` 拦截；动态出口 IP 如需白名单请配合代理或 VPS）。
2. **核心环境变量**：
   - 必填：`APP_ENV=production`、`COOKIE_SECURE=true`、`ADMIN_PASSWORD`、`BINANCE_API_KEY`、`BINANCE_SECRET_KEY`、`BINANCE_COPY_TRADE_ENABLED=true`、`OKX_API_KEY`/`OKX_SECRET_KEY`/`OKX_PASSPHRASE`、`TELEGRAM_BOT_TOKEN`/`TELEGRAM_CHAT_ID`。
   - CORS：`ALLOWED_ORIGINS` 留空时生产默认放行 `https://localhost,capacitor://localhost`；已放行 `Last-Event-ID`、`If-None-Match` 与 `X-App-*` 请求头。
   - R2 持久化：`R2_ENDPOINT`（不带末尾 `/<bucket>`）、`R2_BUCKET`、`R2_ACCESS_KEY_ID`、`R2_SECRET_ACCESS_KEY`、`R2_OBJECT_KEY=okx-sentinel/app.db`、`R2_SYNC_INTERVAL_SEC=15`、`R2_MAX_BACKUP_AGE_SEC=3600`、`R2_REQUIRE_RESTORE=true`（确认快照存在后开启）。
3. **保活与迁移**：外部监控每 `20–30 min` 请求 `GET /health` 防止免费实例休眠；迁移旧库使用 `sqlite3 app.db "VACUUM INTO '/tmp/app.db'"` 上传 R2 并停用旧进程防双开。
4. **Android APK**：推送 `frontend/**` 或手动触发 `Build Android APK` Workflow 下载产物（配置 `ANDROID_KEYSTORE_*` 自动签名 Release 包）；登录页与设置页均可动态切换服务端地址并检查应用内更新。
5. **币安账户要求**：必须设为 **单向持仓 (One-Way Mode / `BOTH`)**。
