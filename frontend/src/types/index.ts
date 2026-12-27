export interface ApiResponse<T> {
  code: number;
  msg: string;
  data: T;
}

export interface PageResult<T> {
  total: number;
  page: number;
  page_size: number;
  items: T[];
}

export interface Trader {
  id: number;
  exchange: string;
  unique_code: string;
  nick_name: string;
  is_active: boolean;
  poll_interval: number;
  last_polled_at: string | null;
  created_at: string;
  updated_at: string;
  active_position_count?: number;
}

export interface TraderCreatePayload {
  exchange: string;
  unique_code: string;
  nick_name?: string;
  poll_interval: number;
}

export interface TraderUpdatePayload {
  nick_name?: string;
  is_active?: boolean;
  poll_interval?: number;
}

export interface Position {
  id: number;
  trader_id: number;
  sub_pos_id: string;
  inst_id: string;
  pos_side: "long" | "short" | "net";
  open_avg_px: string;
  open_time: number;
  sub_pos_status: string;
  margin_mode: string;
  leverage: string;
  raw_data: Record<string, any>;
  created_at: string;
  updated_at: string;
}

export interface TraderPositionsData {
  trader_id: number;
  positions: Position[];
}

export interface NotificationEvent {
  id: number;
  dedup_id: string;
  trader_id: number;
  sub_pos_id: string;
  event_type: "OPEN" | "CLOSE" | "ADD" | "REDUCE" | "UPDATE" | string;
  inst_id: string;
  pos_side: "long" | "short" | "net";
  trigger_price: string;
  current_price?: string | null;
  notify_status: "PENDING" | "SENT" | "FAILED" | "SKIPPED";
  notify_error: string | null;
  sent_at: string | null;
  created_at: string;
}

export interface OkxWsStatus {
  connected: boolean;
  auto_subscribe: boolean;
  ws_url: string;
  subscribed_count: number;
  subscribed_inst_ids: string[];
  cached_ticker_count: number;
}

export interface CopyTradeStatus {
  enabled: boolean;
  manual_paused?: boolean;
  circuit_broken?: boolean;
  circuit_reason?: string | null;
  dead_jobs_count?: number;
  has_api_key: boolean;
  target_trader_codes: string[];
  margin_type: string;
  notional_multiplier: number;
  max_slippage_pct: number;
  max_open_age_sec: number;
  max_add_multiplier: number;
  avg_px_drift_warn_pct: number;
  symbol_leverage_caps: Record<string, number>;
  copy_unfavorable_half_ratio?: number;
  copy_limit_time_in_force?: string;
  copy_limit_max_wait_sec?: number;
  copy_limit_move_price_ticks?: number;
  copy_limit_expire_fallback_market?: boolean;
  copy_limit_poll_interval_sec?: number;
  open_positions_count: number;
  total_orders_count: number;
  pending_orders_count?: number;
  total_realized_pnl: string;
  unrealized_pnl?: string | null;
  wallet_balance?: string | null;
  available_balance?: string | null;
  margin_balance?: string | null;
  okx_ws?: OkxWsStatus;
}

export interface CopyTradePosition {
  id: number;
  trader_id: number;
  sub_pos_id: string;
  inst_id: string;
  binance_symbol: string;
  side: "long" | "short";
  binance_qty: string;
  open_price: string;
  close_price: string | null;
  leverage: number;
  notional_usd: string;
  status: "open" | "closed" | string;
  realized_pnl: string | null;
  mark_price?: string | null;
  unrealized_pnl?: string | null;
  margin_type?: string | null;
  closed_at: string | null;
  pending_qty?: string | null;
  pending_price?: string | null;
  pending_order_id?: string | null;
  pending_status?: string | null;
  pending_expire_at?: string | null;
  created_at: string;
  updated_at: string;
}

export interface CopyTradeOrder {
  id: number;
  trader_id: number;
  sub_pos_id: string;
  action: string;
  binance_symbol: string;
  binance_order_id: string | null;
  client_order_id: string | null;
  side: string;
  quantity: string;
  price: string | null;
  notional_usd: string | null;
  status: "FILLED" | "FAILED" | "SKIPPED" | "PENDING" | "CANCELLED" | string;
  error_message: string | null;
  raw_response: Record<string, any>;
  created_at: string;
}

export interface CopyTradePendingOrder {
  id: number;
  trader_id: number;
  sub_pos_id: string;
  inst_id: string;
  binance_symbol: string;
  side: string;
  pos_side: string;
  trigger_price: string;
  limit_price: string;
  total_target_qty: string;
  filled_market_qty: string;
  pending_qty: string;
  filled_limit_qty: string;
  limit_avg_price: string | null;
  binance_order_id: string | null;
  client_order_id: string | null;
  time_in_force: string;
  status: "PENDING" | "PARTIAL" | "FILLED" | "CANCELLED" | "EXPIRED" | "EXPIRED_FILLED" | "FAILED" | string;
  error_message: string | null;
  expire_at: string;
  created_at: string;
  updated_at: string;
}

export interface AuditLog {
  id: number;
  actor: string;
  role: string;
  ip_addr: string | null;
  action: string;
  target_type: string;
  target_id: string | null;
  before_json: string | null;
  after_json: string | null;
  result: string;
  created_at: string;
}

export interface RiskStatus {
  manual_paused: boolean;
  circuit_broken: boolean;
  circuit_reason: string | null;
  circuit_broken_at: string | null;
  max_consecutive_failures: number;
  consecutive_failures: number;
  max_single_order_usd?: number;
  max_symbol_notional_usd?: number;
  max_total_notional_usd?: number;
  max_daily_loss_usd?: number;
  max_hard_slippage_pct?: number;
  total_exposure_usd: string;
  today_realized_loss_usd: string;
}

export interface RiskLimitsUpdatePayload {
  max_consecutive_failures?: number;
  max_single_order_usd?: number;
  max_symbol_notional_usd?: number;
  max_total_notional_usd?: number;
  max_daily_loss_usd?: number;
  max_hard_slippage_pct?: number;
}

export interface DeadOutboxJob {
  id: number;
  job_key: string;
  job_type: string;
  payload: string;
  attempts: number;
  max_attempts: number;
  last_error: string | null;
  updated_at: string;
}

export interface CopyRuleConfig {
  direction_filter: "BOTH" | "LONG_ONLY" | "SHORT_ONLY" | string;
  symbol_whitelist: string[];
  symbol_blacklist: string[];
}

export interface CopyRuleUpdatePayload {
  direction_filter?: string;
  symbol_whitelist?: string[];
  symbol_blacklist?: string[];
}

export interface MetricsSummary {
  signal_latency_p50_ms: number | null;
  signal_latency_p95_ms: number | null;
  signal_latency_samples: number;
  avg_slippage_bps: number | null;
  slippage_samples: number;
  orders_filled: number;
  orders_failed: number;
  orders_skipped: number;
  risk_rejected: number;
  okx_poll_errors: number;
  order_success_rate_pct: number | null;
  pending_outbox_count: number;
  dead_outbox_count: number;
  ws_connected: boolean;
  ws_last_rx_age_sec: number | null;
}

export interface MartinPositionInfo {
  has_position: boolean;
  side: string;
  size: number;
  entry_price: number;
  initial_entry_price: number;
  mark_price: number;
  leverage: number;
  unrealized_pnl: number;
  unrealized_pct: number;
}

export interface MartinOrderInfo {
  order_id: string;
  client_order_id: string;
  side: string;
  type: string;
  price: number;
  quantity: number;
  status: string;
  reduce_only: boolean;
}

export interface MartinGridInfo {
  placed: boolean;
  max_levels: number;
  filled_levels: number;
  placed_levels: number;
}

export interface MartinFillInfo {
  time: string;
  side: string;
  price: number;
  quantity: number;
  type: string;
  cycle_id: number;
}

export interface MartinAlertInfo {
  time: string;
  level: string;
  message: string;
}

export interface MartinDashboardState {
  running: boolean;
  paused: boolean;
  state: "IDLE" | "WAITING_ENTRY" | "PLACING_GRID" | "IN_POSITION" | "CLOSING" | string;
  state_label: string;
  symbol: string;
  cycle_id: number;
  balance: number;
  equity: number;
  position: MartinPositionInfo;
  open_orders: MartinOrderInfo[];
  tp_order: MartinOrderInfo | null;
  grid: MartinGridInfo;
  fills: MartinFillInfo[];
  alerts: MartinAlertInfo[];
  updated_at: number;
}

export interface MartinKlineBar {
  time: number;
  open: number;
  high: number;
  low: number;
  close: number;
  volume: number;
}

export interface R2BackupStatus {
  enabled: boolean;
  restored_on_boot: boolean;
  last_sync_at: string | null;
  last_sync_bytes: number | null;
  last_sync_reason: string | null;
  last_error: string | null;
  sync_count: number;
  conflict_detected?: boolean;
  remote_etag?: string | null;
}

export interface AppReleaseInfo {
  min_app_version: string;
  latest_app_version: string;
  release_url: string;
}

export interface AppUpdateInfo {
  source: "github_release" | "configured_fallback" | string;
  tag_name: string;
  version: string;
  asset_name: string | null;
  asset_size_bytes: number;
  apk_url: string | null;
  proxy_download_path: string | null;
  sha256: string | null;
  release_url: string;
  release_notes: string;
  published_at: string | null;
  min_app_version: string;
  checked_at: string;
  error?: string | null;
}

export interface AppSnapshot {
  server_time: string;
  server_version: string;
  unread_alerts: number;
  traders: {
    total: number;
    active: number;
    open_positions: number;
  };
  copytrade: {
    enabled: boolean;
    manual_paused: boolean;
    circuit_broken: boolean;
    open_count: number;
    pending_count: number;
    wallet_balance: string | null;
    unrealized_pnl: string | null;
    realized_pnl: string | null;
  };
  martin: {
    running: boolean;
    paused: boolean;
    cycle_count: number;
    symbol: string;
    filled_levels: number;
    max_levels: number;
    unrealized_pnl: number;
  };
  metrics: {
    order_success_rate_pct: number | null;
    ws_connected: boolean;
    pending_outbox_count: number;
    dead_outbox_count: number;
    okx_poll_errors: number;
  };
  r2_backup?: R2BackupStatus | null;
}

export interface AlertPreferences {
  muted_categories: string[];
  min_severity: "info" | "warning" | "critical";
  quiet_hours_enabled: boolean;
  quiet_start_hour: number;
  quiet_end_hour: number;
  quiet_allow_critical: boolean;
}

export interface PollingSettings {
  default_poll_interval: number;
  r2_sync_interval_sec: number;
  r2_max_backup_age_sec?: number;
}

export interface RuntimeSettings {
  alerts: AlertPreferences;
  app_release: AppReleaseInfo;
  polling: PollingSettings;
}

export interface SystemDiagnostics {
  server_version: string;
  app_env: string;
  uptime_sec: number;
  r2_backup: R2BackupStatus | null;
  okx_ws: OkxWsStatus | null;
  app_release: AppReleaseInfo | null;
  db_counts: {
    app_notifications: number;
    position_events: number;
    copy_trade_positions: number;
    outbox_pending: number;
    outbox_dead: number;
    active_sessions: number;
  };
}

export interface HealthCapabilities {
  r2_enabled: boolean;
  copytrade_enabled: boolean;
}

export interface HealthResponse {
  status: string;
  boot_mode?: "ready" | "setup_required" | string;
  api_version?: string;
  server_version?: string;
  public_ip?: string | null;
  min_app_version?: string;
  latest_app_version?: string;
  release_url?: string;
  data?: {
    boot_mode?: "ready" | "setup_required" | string;
    capabilities?: HealthCapabilities;
    r2_backup?: R2BackupStatus;
    public_ip?: string | null;
    min_app_version?: string;
    latest_app_version?: string;
    release_url?: string;
  };
}

export interface BootstrapPayload {
  setup_code: string;
  admin_password: string;
  viewer_password?: string;
  okx_api_key?: string;
  okx_secret_key?: string;
  okx_passphrase?: string;
  binance_api_key?: string;
  binance_secret_key?: string;
}

export interface RuntimeConfigResponse {
  exchange_okx: {
    has_credentials: boolean;
    api_key_masked: string;
    base_url: string;
    request_timeout: number;
    rate_limit_calls: number;
    rate_limit_period: number;
    ws_url: string;
    ws_auto_subscribe: boolean;
  };
  exchange_binance: {
    has_credentials: boolean;
    api_key_masked: string;
    futures_base_url: string;
  };
  copytrade_strategy: {
    enabled: boolean;
    target_trader_codes: string[];
    notional_multiplier: number;
    margin_type: string;
    max_slippage_pct: number;
    max_open_age_sec: number;
    max_add_multiplier: number;
    avg_px_drift_warn_pct: number;
    symbol_leverage_caps: Record<string, number>;
    symbol_leverage_caps_text: string;
    unfavorable_half_ratio: number;
    limit_time_in_force: string;
    limit_max_wait_sec: number;
    limit_move_price_ticks: number;
    limit_expire_fallback_market: boolean;
    limit_poll_interval_sec: number;
  };
  security_http: {
    allowed_origins: string[];
    cookie_secure: boolean;
    session_ttl_days: number;
  };
  polling: PollingSettings;
  app_release: AppReleaseInfo;
  auth: {
    has_admin_password: boolean;
    has_viewer_password: boolean;
  };
  r2_boot: {
    enabled: boolean;
    source: string;
    bucket: string;
    object_key: string;
    require_restore: boolean;
    conflict_detected: boolean;
  };
  updated_sections?: string[];
  dual_position_mode?: boolean | null;
  r2_sync_warning?: string;
}

export interface RuntimeConfigUpdatePayload {
  exchange_okx?: {
    api_key?: string;
    secret_key?: string;
    passphrase?: string;
    clear_credentials?: boolean;
    base_url?: string;
    request_timeout?: number;
    rate_limit_calls?: number;
    rate_limit_period?: number;
    ws_url?: string;
    ws_auto_subscribe?: boolean;
  };
  exchange_binance?: {
    api_key?: string;
    secret_key?: string;
    clear_credentials?: boolean;
    futures_base_url?: string;
  };
  copytrade_strategy?: {
    enabled?: boolean;
    target_trader_codes?: string[];
    notional_multiplier?: number;
    margin_type?: string;
    max_slippage_pct?: number;
    max_open_age_sec?: number;
    max_add_multiplier?: number;
    avg_px_drift_warn_pct?: number;
    symbol_leverage_caps_text?: string;
    unfavorable_half_ratio?: number;
    limit_time_in_force?: string;
    limit_max_wait_sec?: number;
    limit_move_price_ticks?: number;
    limit_expire_fallback_market?: boolean;
    limit_poll_interval_sec?: number;
  };
  security_http?: {
    allowed_origins?: string[];
    cookie_secure?: boolean;
    session_ttl_days?: number;
  };
  polling?: PollingSettings;
  app_release?: AppReleaseInfo;
  password_change?: {
    current_password?: string;
    new_admin_password?: string;
    new_viewer_password?: string;
    clear_viewer_password?: boolean;
  };
}

export interface ExchangeTestResponse {
  okx: {
    ok: boolean;
    skipped?: boolean;
    message: string;
  };
  binance: {
    ok: boolean;
    skipped?: boolean;
    balance_usdt?: string | null;
    dual_position_mode?: boolean;
    message: string;
  };
}

export interface AuthSessionItem {
  id: number;
  username: string;
  role: string;
  ip_addr: string | null;
  device_name: string | null;
  device_id: string | null;
  platform: string | null;
  app_version: string | null;
  created_at: string;
  last_seen_at: string | null;
  expires_at: string;
  is_current: boolean;
}

export interface AppAlertItem {
  id: number;
  category: string;
  severity: "info" | "warning" | "critical" | string;
  title: string;
  body: string;
  route: string | null;
  read_at: string | null;
  acked_at: string | null;
  created_at: string;
}

export interface AppAlertsResponse {
  items: AppAlertItem[];
  latest_id: number;
  unread_count: number;
}
