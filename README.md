# OKX Sentinel

基于 **Rust (Axum + Tokio + SQLx/SQLite WAL + Cloudflare R2 快照)** 纯后端 API（`debian:bookworm-slim`）与 **React 18 + Capacitor 7 独立 Android APK** 构建的 OKX 交易员信号监控、本机实时告警、币安 USDⓈ-M 合约自动跟单与 `HYPEUSDT` 马丁网格系统（`v0.6.0`）。

## 核心能力

- **Level 0 单变量启动 + 明文 SQLite 配置热更新**：Koyeb 生产环境仅需配置 **1 个环境变量 `SENTINEL_BOOT`**（`okxs1:<base64url>`，含 R2 连接信息）；管理员口令（PBKDF2-SHA256）、OKX/币安凭证、跟单策略与别名映射全部持久化在 R2 `app.db` 的 `runtime_configs` 表中，支持 App 内热更新、`If-Match: ETag` 防覆盖保护及滚动发布初始指纹防误报。
- **高可靠信号采集与共享推送**：OKX REST 按交易员加锁轮询（无变化跳过空写事务 + 30s 节流 `last_polled_at`），OKX Public WS 实时价缓存（自动退订清理）；后端共享 K 线中心与 `ETag`/`304` 协商缓存，全站响应启用 gzip 压缩（自动排除 SSE）。
- **跟单规则、风控与补偿队列**：`copy_rules` 方向/黑白名单过滤（`REDUCE`/`CLOSE` 豁免）；有利价市价全跟、不利价市价+限价拆单；4 层防漏平、人工暂停/连败熔断及 `outbox_jobs` 死信队列 retry/dismiss。
- **`HYPEUSDT` 马丁网格（双向隔离）**：首仓余额 `6%`（下限 `6 USDT`）Maker 挂单超时回退市价，建仓后布置 9 层安全买单与均价 `+0.80%` 全额止盈单；`martin_` 与 `okx_` 前缀严格隔离，合并 5s REST 轮询（权重减半），支持生物识别保护一键全平。
- **Android 15 后台保活与应用内自动更新**：`specialUse` 前台服务（`IMPORTANCE_MIN` 静默保活通道）+ `WorkManager` 15 分钟兜底巡检 + `BootReceiver` / `onTimeout` / HTTP 401 主动通知；Keystore AES-GCM 凭证加密、生物识别锁、防截屏（`FLAG_SECURE`）、原生 `SplashScreen` 适配与 SHA-256 强制校验的 GitHub Release 应用内更新。

## 目录结构

```text
OKXgd/
├── .env.example                       # 环境变量模板（严禁提交真实 .env）
├── Dockerfile                         # 两阶段纯 Rust + debian:bookworm-slim
├── .github/workflows/
│   ├── backend-ci.yml                 # cargo clippy + cargo test
│   └── android-apk.yml                # Gradle 缓存 + 单元测试 + Release 强签名构建
├── backend/src/
│   ├── main.rs / lib.rs / config.rs / config_store.rs / scheduler.rs / models/
│   ├── db/mod.rs                      # SQLite WAL 每连接 PRAGMA、复合索引、PASSIVE checkpoint
│   ├── api/                           # mod / auth (Bearer) / traders / positions / copytrade / martin / notifications / system
│   ├── collectors/                    # okx (无 regex) / okx_ws / binance / binance_ws / limiter
│   └── services/                      # sync / detector / copytrade / martin / pending / r2_backup / risk / rules / outbox / locks / metrics / notifier
└── frontend/
    ├── capacitor.config.ts            # Capacitor 7 配置 (com.uykb.okxsentinel)
    ├── android/                       # Android 15 原生工程 (specialUse FGS / WorkManager / Biometric / Updater)
    └── src/                           # App (ErrorBoundary + Lazy routes) / pages/ / components/ / lib/
```

## 核心 API

| 路径 | 权限 | 说明 |
| :--- | :--- | :--- |
| `GET /` · `GET /health` | 公开 | 服务状态、版本、`public_ip` 与 `data.r2_backup` |
| `POST /api/auth/login` · `bootstrap` · `logout` · `GET /me` | 公开 / Bearer | 管理员 Bearer 会话与首次启动初始化 |
| `GET /api/v1/auth/sessions` · `DELETE /:id` · `POST /auth/logout-all` | Bearer | 多设备会话管理 |
| `GET /api/v1/app/snapshot` | Bearer | 首页聚合快照 |
| `GET / DELETE /api/v1/alerts` · `DELETE /:id` · `POST /read` · `/:id/ack` · `/test` · `GET /stream` | Bearer | 告警中心、单删/清理、已读/确认与 SSE 实时推送 |
| `GET / PUT /api/v1/settings` · `GET / PUT /api/v1/system/config` | Bearer | 运行期设置、交易所 API 凭证与策略热更新 |
| `GET /api/v1/system/app-update` · `/download` · `diagnostics` · `POST /backup` | Bearer | 应用内 APK 更新发现/流式代理、诊断与手动 R2 备份 |
| `GET / POST /api/v1/traders` · `PATCH / DELETE /:id` · `POST /:id/sync` | Bearer | 监控交易员管理 |
| `GET /api/v1/traders/:id/positions` · `GET /api/v1/notifications` | Bearer | 实时持仓与推送流水 |
| `GET /api/v1/copytrade/{status,positions,orders,pending-orders,risk,jobs/dead}` | Bearer | 跟单状态、仓位、挂单、风控与死信队列 |
| `POST /api/v1/copytrade/risk/{pause,resume,reset-circuit}` · `POST /emergency-close` | Bearer | 暂停/恢复、解除熔断与紧急全平 |
| `GET / PUT /api/v1/copytrade/rules` · `POST /jobs/:id/retry` · `DELETE /jobs/:id` | Bearer | 跟单规则与死信任务重试/忽略 |
| `GET /api/v1/martin/{state,klines,kline-stream}` · `POST /{pause,resume,emergency-close}` | Bearer | 马丁状态、K 线、SSE 流与控制 |

## 本地开发与测试

```bash
# 后端
cargo test --manifest-path backend/Cargo.toml
cargo clippy --manifest-path backend/Cargo.toml --all-targets -- -D warnings

# 前端与 Capacitor 同步
npm --prefix frontend run build
npx --prefix frontend cap sync android

# Android 单元测试
cd frontend/android && ./gradlew testDebugUnitTest
```

## 部署（Koyeb + Cloudflare R2 + Android APK）

1. **后端（Koyeb `fra`）**：关联 GitHub `main` 分支，Builder 选 `Dockerfile`。仅需配置 **`SENTINEL_BOOT`**（通过 `okx-sentinel-backend boot pack` 生成并保存在 Bitwarden）。
2. **首次启动 / 迁移**：若 R2 中已有 `app.db`，启动自动恢复并加载全部凭证与密码；若为空库，日志会输出一次性 `setup_code`，打开 APK 登录页即可完成初始化。
3. **Android APK**：推送 `v*` Tag 时 CI 强制校验 `ANDROID_KEYSTORE_*` Secrets 并发布签名 Release APK + `.sha256` 到 GitHub Releases，客户端可直接在设置页下载校验并调起系统安装。
4. **币安账户要求**：必须设为 **单向持仓 (One-Way Mode / `BOTH`)**，禁开提现权限。
