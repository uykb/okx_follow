# OKX Sentinel (Axum + React + SQLite)

基于 **Rust (Axum + Tokio + SQLx/SQLite WAL)** 与 **React 18 (Vite + TypeScript + Tailwind CSS + TanStack Query)** 构建的轻量级 OKX 交易员信号监控、Telegram 推送及币安 USDⓈ-M 合约自动跟单系统（单体二进制 + SPA，适配低内存 VPS 部署）。

---

## 核心特性

1. **信号源高可靠采集**
   - **OKX REST 轮询**：按交易员加互斥锁避免定时任务与手动同步并发踩踏；当活跃持仓 `>= 2` 却返回空列表时自动延迟 `1.5s` 二次复核，防止瞬态空返回触发误平仓；连续 `3` 次抓取失败触发带冷却告警，恢复后自动通知。
   - **OKX Public WebSocket 实时行情**：`25s` 行情缓存鲜度控制；超过 `45s` 无任何帧自动判定僵尸连接并强制退避重连；断线超过 `60s` 触发冷却告警。
2. **跟单规则引擎与智能拆单**
   - **跟单规则引擎 (`copy_rules`)**：支持 `BOTH` / `LONG_ONLY` / `SHORT_ONLY` 方向过滤及标的黑白名单；`REDUCE` / `CLOSE` 信号完全豁免规则拦截（下单量由 `BINANCE_NOTIONAL_MULTIPLIER` 控制）。
   - **优劣势价位智能拆单**：根据 OKX 实时价与交易员触发价比较，优势价位 100% 市价跟随，劣势价位按比例市价 + 限价挂单补齐。
   - **4 层防漏平安全网**：接口错误向上传播、`dedup_id` 包含开仓周期与数量防冲突、平仓失败 3 次重试与全平数量收敛、每 `30s` 两击验证孤儿持仓兜底平仓 + 每 `60s` 清扫 `okx_` 前缀孤儿挂单。
3. **风控开关与 Outbox 补偿**
   - **风控保护 (`risk_limits`)**：连续失败自动熔断、人工暂停开仓/恢复跟单与一键紧急全平（平仓/减仓始终放行）。
   - **Outbox 持久化补偿 (`outbox_jobs`)**：对 `UNKNOWN` 传输异常下单、失败的 `CLOSE` 或挂单撤单自动入队，指数退避重试，超限后转入死信 (`DEAD`) 供控制台审计。
4. **安全认证、可观测性与统一 GMT+8**
   - **认证与权限**：32 字节随机 Session Token 经 `SHA-256` 哈希落库（Cookie `HttpOnly`）；支持 `admin` / `viewer` 双角色 RBAC；同 IP 连续 5 次登录失败锁定 15 分钟；写操作自动写入脱敏审计日志 (`audit_logs`)。
   - **运行质量指标**：内存环形缓冲统计信号延迟 `P50 / P95`、平均滑点 (`bps`)、下单成功率、风控拦截与 OKX 异常次数，并在「监控总览」实时展示。
   - **Telegram 通知**：全站与通知时间戳统一为 `GMT+8`，内置 3 次重试（支持识别 HTTP `429 retry_after`）及同类系统告警冷却防刷屏。
5. **`HYPEUSDT` 马丁网格策略（原生整合 & 隔离运行）**
   - **策略规范（硬编码原版逻辑）**：默认随服务自动启动；首仓按账户余额 `6%`（下限 `6.0 USDT`）以 `currentPrice + 2*tickSize` 挂 Maker 买单，`10s` 超时自动回退市价；建仓后自动布置 9 层安全买单（间距 `-1.0% .. -7.7%`，配资 `3% .. 116%`）并按均价 `× 1.008`（`+0.80%`）挂出全额 `reduceOnly` 止盈单（支持原子改单与防追价保护）。
   - **实时 K 线与成交通道**：前端集成无水印 `klinecharts` 渲染 K 线与网格/止盈价位叠加线，由后端 SSE `GET /api/v1/martin/kline-stream` 实时转发币安合约 `/market/ws/hypeusdt@kline_<interval>`；成交记录通过私有 WS `wss://fstream.binance.com/private/ws/<listenKey>` 实时订阅，并结合 REST `GET /fapi/v1/userTrades` 补全与 `order_id` 幂等去重入库。
   - **双向隔离**：所有马丁挂单使用 `martin_` 前缀，撤单精准过滤绝不误伤跟单 `okx_` 挂单；OKX 跟单引擎自动禁止并跳过 `HYPEUSDT` 开/加/减/平仓与对账接管，避免同账户单向持仓冲突。
6. **极简交互、零依赖微动效与 PWA 体验**
   - **精简导航**：底部 / 顶栏统一为 4 项主导航（`总览 / 信号 / 跟单 / 马丁`），信号中心内部通过 `SignalsShell` 分段标签切换 `实时持仓 / 交易员 / 推送流水`；全局复用统一 `AuthGuard` 布局路由消除切页鉴权闪烁，高危操作统一采用二次确认弹窗。
   - **零依赖物理微动效**：基于纯 CSS 与轻量组件实现 `RollingNumber`（等宽滚轮数字 + 涨跌脉冲）、`useSpringIndicator`（弹簧滑块分段栏与底部 Dock）、`DynamicIsland`（顶部全局反馈胶囊）、`.motion-shimmer-pill`（流光状态描边）及 `MachinedToggle`（精密机械开关），并兼容 `prefers-reduced-motion`。
   - **按需加载与 PWA 安装**：`MartinPage` 与 `klinecharts` 独立分包按需懒加载；内置 `manifest.json`、图标集与交易接口免缓存的 `sw.js`，支持 Chrome 桌面端及移动端安装为独立应用窗口。

---

## 系统架构与数据流

```mermaid
flowchart LR
    OKX_REST["OKX 仓位轮询 / Orbit"] --> Sync["SyncService (按交易员加锁 + 空响应复核)"]
    OKX_WS["OKX Public WS 行情"] --> Sync
    Sync --> Detector["ChangeDetector (OPEN/ADD/REDUCE/CLOSE)"]
    Detector --> DB[("SQLite WAL (snapshots / events / signal_tape)")]
    Detector --> Rules["CopyRuleEngine (仅限开/加仓)"]
    Rules --> Risk["RiskEngine (暂停 / 熔断)"]
    Risk --> Exec["CopyTradeService (BinanceApi: Live 实盘)"]
    Exec --> Pending["PendingOrderService (限价挂单监控 + okx_ 清扫)"]
    Exec --> Outbox["OutboxWorker (未知单/平仓/撤单补偿)"]
    Exec --> Metrics["MetricsRegistry (延迟/滑点/成功率)"]
    Sync --> Notifier["TelegramNotifier (GMT+8 + 重试 + 冷却)"]
    Exec --> Notifier
```

### 目录结构

```text
OKXgd/
├── .env.example                 # 环境变量模板（严禁提交真实密钥的 .env）
├── README.md                    # 架构与运维文档
├── backend/
│   ├── Cargo.toml
│   ├── src/
│   │   ├── lib.rs               # AppState 组装与依赖注入
│   │   ├── main.rs              # 服务启动、后台巡检与优雅退出
│   │   ├── config.rs            # Settings 环境变量解析
│   │   ├── db/mod.rs            # SQLite WAL 初始化、增量迁移与历史数据裁剪
│   │   ├── models/mod.rs        # 领域模型与 DTO
│   │   ├── scheduler.rs         # 按交易员独立调度的 Tokio 轮询器
│   │   ├── api/                 # auth / traders / positions / copytrade / martin / notifications
│   │   ├── collectors/          # okx / okx_ws / binance / binance_ws / limiter
│   │   └── services/            # sync / detector / copytrade / martin / pending / risk / rules / outbox / locks / metrics / notifier
│   └── tests/integration_tests.rs
└── frontend/
    ├── vite.config.ts           # 分包策略 (vendor / klinecharts) 与开发代理
    ├── public/                  # manifest.json / sw.js (交易 API 免缓存) / icons/
    └── src/
        ├── App.tsx              # 布局路由鉴权 (AuthGuard) 与 MartinPage 懒加载
        ├── components/          # NavBar.tsx / SignalsShell.tsx / motion/ (RollingNumber / DynamicIsland / MachinedToggle / useSpringIndicator)
        ├── lib/                 # api.ts / date.ts (GMT+8) / theme.tsx
        ├── pages/               # DashboardPage / TradersPage / PositionsPage / CopyTradePage / MartinPage / LogsPage / LoginPage
        └── types/index.ts
```

---

## 数据库表与自动留存策略

| 表名 | 用途 | 留存/裁剪上限 |
| :--- | :--- | :--- |
| `monitored_traders` | 监控交易员配置、轮询间隔、连续错误计数 | 永久保留 |
| `trader_positions` | 交易员 OKX 持仓快照 | `open` 永久保留；历史已平仓保留最近 **50** 条 |
| `position_events` | 去重后的仓位变动事件流水 | 保留最近 **20** 条有效事件 |
| `copy_trade_positions` | 我方 Binance 跟单持仓状态 | `open` 永久保留；`closed` 保留最近 **100** 条 |
| `copy_trade_orders` | 跟单/平仓/兜底下单流水（含 `executed_qty`、`slippage_bps`） | 保留最近 **200** 条 |
| `copy_trade_pending_orders` | 劣势拆单限价挂单生命周期 | `PENDING`/`PARTIAL` 永久保留；终态保留最近 **50** 条 |
| `risk_limits` | 人工暂停、连败自动熔断状态及开关（单例） | 单例（`id = 1`） |
| `copy_rules` | 全局跟单规则（方向过滤、黑白名单，单例） | 单例（`id = 1`） |
| `outbox_jobs` | 异步补偿任务与死信状态 (`PENDING/RUNNING/DONE/DEAD`) | `DONE` 状态保留最近 **200** 条 |
| `signal_tape` | 原始信号录像带（用于回放与延时分析） | 保留最近 **5000** 条 |
| `martin_state` / `martin_fills` / `martin_alerts` | 马丁策略状态持久化、成交记录与日志 | 成交/日志各保留最近 **100** 条 |
| `auth_sessions` / `audit_logs` | 会话哈希、RBAC 与管理操作审计流水 | 过期会话自动清理；审计日志保留 **1000** 条 |
| `system_meta` / `runtime_configs` | 运行时配置元数据 | 永久保留 |

---

## API 接口清单

| 方法与路径 | 权限 | 说明 |
| :--- | :--- | :--- |
| `GET /health` | 公开 | 服务健康检查 |
| `POST /api/auth/login` · `POST /api/auth/logout` · `GET /api/auth/me` | 公开 / 登录 | 登录认证（带失败锁定）、注销与会话状态 |
| `GET /api/v1/audit-logs` | 已登录 | 分页查询操作审计日志（支持 `action`、`actor` 过滤） |
| `GET / POST /api/v1/traders` · `PATCH / DELETE /api/v1/traders/:trader_id` | 读 / `admin` 写 | 管理监控交易员与轮询间隔 |
| `GET /api/v1/traders/:trader_id/positions` · `POST /api/v1/traders/:trader_id/sync` | 读 / `admin` 写 | 查询交易员实时持仓与手动触发抓取 |
| `GET /api/v1/notifications` · `POST /api/v1/notifications/test-tg` | 读 / `admin` 写 | 查询事件流水与测试 Telegram 连通 |
| `GET /api/v1/copytrade/status` | 已登录 | 跟单引擎状态、实时仓位概况与 WS 状态 |
| `GET /api/v1/copytrade/positions` · `orders` · `pending-orders` | 已登录 | 分页查询跟单持仓、下单流水与拆单挂单 |
| `GET /api/v1/copytrade/risk` | 已登录 | 查询暂停、熔断与敞口状态 |
| `POST /api/v1/copytrade/risk/pause` · `resume` · `reset-circuit` | `admin` | 人工暂停开仓、恢复跟单、手动解除熔断 |
| `POST /api/v1/copytrade/emergency-close` | `admin` | 撤销挂单并市价全平跟单持仓 |
| `GET /api/v1/copytrade/jobs/dead` | 已登录 | 查询失败超限的补偿死信任务 |
| `GET / PUT /api/v1/copytrade/rules` | 读 / `admin` 写 | 查询/更新跟单规则（方向过滤、黑白名单） |
| `GET /api/v1/metrics/summary` | 已登录 | 运行质量指标（延迟 P50/P95、成功率、滑点、WS 与队列深度） |
| `GET /api/v1/martin/state` · `klines` · `kline-stream` | 已登录 | 查询马丁策略状态快照（持仓/9层网格/成交/日志）、历史 K 线与 SSE 实时 K 线流 |
| `POST /api/v1/martin/pause` · `resume` · `emergency-close` | `admin` | 暂停/恢复马丁策略、一键撤销马丁挂单并平仓（带强确认） |

---

## 本地开发与测试

### 1. 配置环境变量
```bash
cp .env.example .env
# 按需填写 ADMIN_PASSWORD、TELEGRAM_BOT_TOKEN、TELEGRAM_CHAT_ID、OKX_API_KEY、BINANCE_API_KEY 等
```

### 2. 启动开发服务
```bash
# 终端 1：启动 Rust Axum 后端（默认监听 8000 端口）
cd backend && cargo run

# 终端 2：启动 React Vite 前端（默认监听 3000 端口，自动代理 /api 与 /health）
cd frontend && npm install && npm run dev
```

### 3. 运行测试与前端构建验证
```bash
cargo test --manifest-path backend/Cargo.toml
npm --prefix frontend run build
```

---

## 生产交叉编译与部署（Alpine Linux / x86_64 musl）

在 Windows 开发机上可使用 `cargo-zigbuild` 与 Python `ziglang` 交叉编译静态链接二进制：

```powershell
# 1. 构建前端生产静态资源
npm --prefix frontend run build

# 2. 交叉编译后端 musl 二进制
$zigDir = Split-Path (python -c "import ziglang; print(ziglang.__file__)")
if (Test-Path "$zigDir\zig.exe") { $env:PATH = "$zigDir;$env:PATH" }
cargo zigbuild --manifest-path backend/Cargo.toml --release --target x86_64-unknown-linux-musl
```

### 生产运维要点
- 生产主机运行目录为 `/opt/okx_monitor/`，已接入 Alpine OpenRC 服务（`rc-service okx-monitor {start|stop|restart|status}`，默认随系统自启）及 `/opt/okx_monitor/manage.sh`（支持 `start | stop | restart | status`）。
- **进程守护与维护锁**：root `crontab` 每分钟运行 `/opt/okx_monitor/watchdog.sh` 检查进程存活并自动拉起；手工升级/维护时可先创建 `/var/run/okx_sentinel.maint` 临时抑制守护拉起，完成后移除。
- **日志轮转与环境隔离**：`/etc/periodic/hourly/okx_sentinel_logrotate` 与 `manage.sh` 均按 **10MB** 上限 copytruncate 轮转 `/var/log/okx_sentinel.log`（保留最近 3 份历史归档 `.1`~`.3`）；生产 `.env` 设置 `APP_ENV=production`（收紧默认 CORS 策略）并保持 `chmod 600 /opt/okx_monitor/.env`。
- **停服注意事项**：`manage.sh stop` 内部通过 `pkill -f` 匹配二进制路径，通过 SSH 远程停服时请单独执行 `/opt/okx_monitor/manage.sh stop`，避免在同一 SSH 命令行中出现完整二进制路径字符串误伤自身会话。
- **持仓模式要求**：币安合约账户须设置为 **单向持仓 (One-Way Mode / `BOTH`)**，若检测到双向持仓模式启动时会自动触发 Telegram 风险告警。

---

## Koyeb 免费版 + Cloudflare R2 持久化部署（方案 A1）

适合从到期 VPS 迁移至临时磁盘容器平台，保持 **纯 SQLite 零改写**、**零新增 Rust Crate**：

1. **先验区域连通性**：Koyeb 免费区仅提供 `was`（美东，币安 `fapi` 返 `451`、OKX 全球站返 `403`，不可用）和 `fra`（法兰克福）。正式迁移前务必在 `fra` 节点实测 `https://fapi.binance.com/fapi/v1/time` 与 `https://www.okx.com/api/v5/public/time`；同时注意 Koyeb 为动态出口 IP，若 API Key 绑了单 IP 白名单需提前放宽或改用代理/VPS。
2. **直接关联 GitHub 仓库自动构建纯 Rust 后端（Debian Bookworm Slim，无 Node / 无 Alpine）**：在 Koyeb 中选择 **GitHub → `uykb/okx_follow` (`main` 分支) → Builder 选择 Dockerfile**。[Dockerfile](Dockerfile) 采用两阶段 `rust:1-slim-bookworm` + `debian:bookworm-slim` 构建，仅包含无前端的纯 API 服务（支持 `Bearer` Token 与 Cookie 双模鉴权，`ALLOWED_ORIGINS` 默认放行 `https://localhost` 与 `capacitor://localhost`）。
3. **Android 离线客户端 APK（Capacitor 7）**：
   - 前端工程已集成 Capacitor Android（[capacitor.config.ts](frontend/capacitor.config.ts)、`frontend/android/`），并通过 [.github/workflows/android-apk.yml](.github/workflows/android-apk.yml) 在 GitHub Actions 云端自动构建 APK（推送 `frontend/**` 或手动 `workflow_dispatch` 即可在 **Actions → Artifacts** 下载安装包）。
   - 登录页支持通过右上角服务器图标动态填写/切换 Koyeb 或 VPS 后端地址（切换服务器无需重编 APK）。
   - 默认产出可直接安装的 Debug APK；如需固定签名覆盖升级，在仓库 Secrets 中配置 `ANDROID_KEYSTORE_BASE64`、`ANDROID_KEYSTORE_PASSWORD`、`ANDROID_KEY_ALIAS`、`ANDROID_KEY_PASSWORD` 后自动产出 Release 签名包。
3. **配置 Cloudflare R2 环境变量**（免费 10GB / 100 万次 Class A PUT / 零出口费）：
   ```dotenv
   DATABASE_URL=sqlite:////app/data/app.db
   R2_ENDPOINT=https://<ACCOUNT_ID>.r2.cloudflarestorage.com
   R2_BUCKET=<BUCKET_NAME>
   R2_ACCESS_KEY_ID=<ACCESS_KEY_ID>
   R2_SECRET_ACCESS_KEY=<SECRET_ACCESS_KEY>
   R2_REGION=auto
   R2_OBJECT_KEY=okx-sentinel/app.db
   R2_SYNC_INTERVAL_SEC=15
   R2_MAX_BACKUP_AGE_SEC=3600
   R2_REQUIRE_RESTORE=true
   ```
   > 后端内置 AWS SigV4 签名，仅在 Tier-1 核心状态变更（交易员增删改、仓位/挂单变化、风控暂停/熔断、`martin_state`、待重试 `outbox_jobs`）时通过 `VACUUM INTO` 上传完整快照，忽略 3s `last_polled_at` 心跳噪音；`SIGTERM` 退出时自动执行 `wal_checkpoint(TRUNCATE)` 并强制刷盘。
4. **旧 VPS 存量数据迁移**：在旧机停服或执行 `sqlite3 /opt/okx_monitor/data/app.db "VACUUM INTO '/tmp/app.db'"` 后，将 `/tmp/app.db` 上传至 R2 的 `okx-sentinel/app.db` 对象路径（首启动确认拉取成功后再开启 `R2_REQUIRE_RESTORE=true`）。
5. **保活与健康检查**：Koyeb 免费实例在 1 小时无入站 HTTP 流量后自动休眠（出站 WS 不重置计时）。建议使用外部监控（如 UptimeRobot / Cron）每 `20–30 分钟` 请求 `GET https://<your-app>.koyeb.app/health`，返回 JSON 的 `data.r2_backup` 字段会实时展示最近一次快照上传状态。
