export interface PageResult<T> {
  total: number;
  page: number;
  page_size: number;
  items: T[];
}

export interface Trader {
  id: number;
  slot_no?: number | null;
  exchange: string;
  unique_code: string;
  nick_name: string;
  is_active: boolean;
  poll_interval: number;
  last_polled_at: string | null;
  created_at: string;
  updated_at: string;
  active_position_count?: number;
  poll_tier?: "burst" | "normal" | "eco" | "fixed" | string;
  effective_poll_interval?: number;
  source_mode?: "positions" | "shadow_ledger" | "drift" | string;
  is_copy_target?: boolean;
  copy_rule?: TraderCopyRule | null;
  detected_equity_usd?: string | null;
}

export interface TraderCreatePayload {
  exchange: string;
  unique_code: string;
  nick_name?: string;
  poll_interval?: number;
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

export interface GlobalPauseState {
  paused: boolean;
  reason?: string | null;
  updated_at?: string | null;
  updated_by?: string | null;
}

export interface EffectiveQuotas {
  max_traders: number;
  max_martin_slots: number;
  max_price_alerts: number;
  max_devices: number;
}

export type CopySizingMode =
  | "min_notional_mult"
  | "fixed_notional"
  | "proportional"
  | "smart_ratio";
export type BelowMinAction = "SKIP" | "CLAMP_MIN";
export type LeverageMode = "MAX_CAP" | "FOLLOW_TRADER" | "FIXED";

export interface CopyTradeStatus {
  enabled: boolean;
  manual_paused?: boolean;
  global_pause?: GlobalPauseState;
  circuit_broken?: boolean;
  circuit_reason?: string | null;
  dead_jobs_count?: number;
  has_api_key: boolean;
  target_trader_codes: string[];
  margin_type: string;
  notional_multiplier: number;
  sizing_mode?: CopySizingMode;
  fixed_notional_usd?: number;
  copy_ratio?: number;
  max_order_notional_usd?: number | null;
  below_min_action?: BelowMinAction;
  leverage_mode?: LeverageMode;
  fixed_leverage?: number;
  invest_amount_usd?: number;
  smart_scale?: number;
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
  user_stream_connected?: boolean;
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
  is_reversed?: boolean;
  tp_pct?: string | null;
  sl_pct?: string | null;
  tp_price?: string | null;
  sl_price?: string | null;
  trader_slot_no?: number | null;
  trader_nick_name?: string | null;
  trader_exchange?: string | null;
  created_at: string;
  updated_at: string;
}

export interface CopyTradeOrder {
  id: number;
  trader_id: number;
  trader_slot_no?: number | null;
  trader_nick_name?: string | null;
  trader_exchange?: string | null;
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

export interface RiskStatus {
  manual_paused: boolean;
  global_pause?: GlobalPauseState;
  circuit_broken: boolean;
  circuit_reason: string | null;
  circuit_broken_at: string | null;
  max_consecutive_failures: number;
  consecutive_failures: number;
  total_exposure_usd: string;
  today_realized_loss_usd: string;
  active_guards?: string[];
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

export interface TraderCopyRule {
  trader_id: number;
  enabled: boolean;
  notional_multiplier: number | null;
  direction_filter: string | null;
  reverse_copy: boolean;
  take_profit_pct: number | null;
  stop_loss_pct: number | null;
  symbol_whitelist: string[];
  symbol_blacklist: string[];
  sizing_mode?: CopySizingMode | null;
  copy_ratio?: number | null;
  fixed_notional_usd?: number | null;
  max_order_notional_usd?: number | null;
  below_min_action?: BelowMinAction | null;
  leverage_mode?: LeverageMode | null;
  fixed_leverage?: number | null;
  invest_amount_usd?: number | null;
  trader_ref_equity_usd?: number | null;
  smart_scale?: number | null;
  trader_stop_loss_usd?: number | null;
}

export interface MartinSlotConfig {
  slot_id: string;
  symbol: string;
  base_ratio: number;
  min_order_value: number;
  tp_multiplier: number;
  grid_pcts: number[];
  safety_allocations: number[];
  entry_timeout_secs: number;
  tp_cooldown_secs: number;
}

export interface MartinSlotSummary {
  slot_id: string;
  symbol: string;
  paused: boolean;
  state: string;
  state_label: string;
  has_position: boolean;
  unrealized_pnl: number;
  cycle_id: number;
  config: MartinSlotConfig;
}

export interface MartinBacktestRequest {
  symbol?: string;
  interval: string;
  limit: number;
  initial_balance: number;
  leverage: number;
  maker_fee_bps?: number;
  taker_fee_bps?: number;
  base_ratio?: number;
  min_order_value?: number;
  tp_multiplier?: number;
  grid_pcts?: number[];
  safety_allocations?: number[];
}

export interface MartinBacktestResult {
  symbol: string;
  interval: string;
  bars_tested: number;
  initial_balance: number;
  final_equity: number;
  net_pnl: number;
  return_pct: number;
  annualized_return_pct: number;
  completed_cycles: number;
  total_safety_fills: number;
  max_grid_level_reached: number;
  total_fees: number;
  max_drawdown_pct: number;
  max_margin_used_pct: number;
  unclosed_pnl: number;
  liquidated: boolean;
  equity_curve: { time: number; equity: number }[];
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
  slot_id?: string;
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
  config?: MartinSlotConfig;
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
  ipa_name?: string | null;
  ipa_size_bytes?: number;
  ipa_url?: string | null;
  ipa_sha256?: string | null;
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
  bark_enabled?: boolean;
  bark_url?: string;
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
  pairing_open?: boolean;
  pairing_expires_at?: string | null;
  has_trusted_device?: boolean;
  pairing_mode_env_active?: boolean;
  api_version?: string;
  server_version?: string;
  public_ip?: string | null;
  min_app_version?: string;
  latest_app_version?: string;
  release_url?: string;
  data?: {
    boot_mode?: "ready" | "setup_required" | string;
    pairing_open?: boolean;
    pairing_expires_at?: string | null;
    has_trusted_device?: boolean;
    pairing_mode_env_active?: boolean;
    capabilities?: HealthCapabilities;
    r2_backup?: R2BackupStatus;
    public_ip?: string | null;
    min_app_version?: string;
    latest_app_version?: string;
    release_url?: string;
  };
}

export interface TrustedDeviceInfo {
  public_key: string;
  fingerprint: string;
  device_id?: string | null;
  device_name?: string | null;
  platform?: string | null;
  app_version?: string | null;
  bound_at: string;
}

export interface AuthMeResponse {
  authenticated: boolean;
  user_id?: string;
  username?: string;
  display_name?: string;
  role?: string;
  is_owner?: boolean;
  device_id?: string | null;
  enrollment_required?: boolean;
  pairing_mode_env_active?: boolean;
  global_pause?: GlobalPauseState;
  quotas?: EffectiveQuotas;
  device?: TrustedDeviceInfo | null;
}

export interface UserDeviceItem {
  id: string;
  fingerprint: string;
  device_id?: string | null;
  device_name?: string | null;
  platform?: string | null;
  app_version?: string | null;
  bound_at: string;
  last_seen_at?: string | null;
  is_current?: boolean;
}

export interface UserDevicesResponse {
  devices: UserDeviceItem[];
  max_devices: number;
  active_count?: number;
}

export interface EnrollmentCodeResponse {
  enrollment_code: string;
  expires_at: string;
  purpose: string;
}

export interface MyCredentialsResponse {
  exchange_binance: {
    configured: boolean;
    api_key_masked: string;
    has_api_key: boolean;
    has_secret_key: boolean;
    futures_base_url: string;
  };
  exchange_okx: {
    configured: boolean;
    api_key_masked: string;
    has_api_key: boolean;
    has_secret_key: boolean;
    has_passphrase: boolean;
    base_url: string;
  };
  exchange_hyperliquid?: {
    configured: boolean;
    has_private_key: boolean;
    private_key_masked: string;
    wallet_address: string;
    signer_address: string;
    vault_address: string;
    exchange_url: string;
    info_url: string;
  };
  webhook: {
    configured: boolean;
    webhook_url_path?: string | null;
    webhook_token?: string | null;
    has_secret?: boolean;
    secret_masked?: string;
  };
}

export interface MyCredentialsPatch {
  exchange_binance?: {
    api_key?: string;
    secret_key?: string;
    futures_base_url?: string;
    clear_credentials?: boolean;
  };
  exchange_okx?: {
    api_key?: string;
    secret_key?: string;
    passphrase?: string;
    base_url?: string;
    clear_credentials?: boolean;
  };
  exchange_hyperliquid?: {
    wallet_address?: string;
    private_key?: string;
    vault_address?: string;
    exchange_url?: string;
    info_url?: string;
    clear_credentials?: boolean;
  };
}

export interface MyCopyTradeStrategy {
  enabled: boolean;
  target_trader_codes: string[];
  notional_multiplier: number;
  margin_type: string;
  sizing_mode?: CopySizingMode;
  fixed_notional_usd?: number;
  copy_ratio?: number;
  max_order_notional_usd?: number | null;
  below_min_action?: BelowMinAction;
  leverage_mode?: LeverageMode;
  fixed_leverage?: number;
  invest_amount_usd?: number;
  smart_scale?: number;
  max_open_age_sec: number;
  max_add_multiplier: number;
  avg_px_drift_warn_pct: number;
  symbol_leverage_caps: Record<string, number>;
  unfavorable_half_ratio: number;
  limit_time_in_force: string;
  limit_max_wait_sec: number;
  limit_move_price_ticks: number;
  limit_expire_fallback_market: boolean;
  limit_poll_interval_sec: number;
}

export interface AdminUserCard {
  id: string;
  display_name: string;
  role: "owner" | "member" | string;
  status: "active" | "suspended" | "deleted" | string;
  created_at: string;
  updated_at: string;
  suspended_at?: string | null;
  quotas: {
    max_traders?: number | null;
    max_martin_slots?: number | null;
    max_price_alerts?: number | null;
    max_devices?: number | null;
    effective_max_traders: number;
    effective_max_martin_slots: number;
    effective_max_price_alerts: number;
    effective_max_devices: number;
  };
  summary: {
    active_devices: number;
    trader_subscriptions: number;
    active_copy_positions: number;
    active_martin_slots: number;
    unread_error_alerts: number;
    copytrade_paused: boolean;
  };
}

export interface AdminUsersListResponse {
  users: AdminUserCard[];
  default_quotas: EffectiveQuotas;
}

export interface FeaturedTraderItem {
  id: number;
  exchange: string;
  unique_code: string;
  nick_name: string;
  is_active?: boolean;
  poll_interval: number;
  subscriber_count?: number;
  subscribed: boolean;
  slot_no?: number | null;
}

export interface TrustedDeviceStatusResponse {
  device: TrustedDeviceInfo | null;
  enrollment_required: boolean;
  pairing_mode_env_active: boolean;
  current_session: {
    id: number;
    ip_addr: string | null;
    device_name: string | null;
    platform: string | null;
    app_version: string | null;
    created_at: string;
    last_seen_at: string | null;
    expires_at: string;
  } | null;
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
    sizing_mode?: CopySizingMode;
    fixed_notional_usd?: number;
    copy_ratio?: number;
    max_order_notional_usd?: number | null;
    below_min_action?: BelowMinAction;
    leverage_mode?: LeverageMode;
    fixed_leverage?: number;
    invest_amount_usd?: number;
    smart_scale?: number;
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
    session_ttl_days: number;
  };
  polling: PollingSettings;
  app_release: AppReleaseInfo;
  auth: {
    has_trusted_device: boolean;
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
    sizing_mode?: CopySizingMode;
    fixed_notional_usd?: number;
    copy_ratio?: number;
    max_order_notional_usd?: number | null;
    below_min_action?: BelowMinAction;
    leverage_mode?: LeverageMode;
    fixed_leverage?: number;
    invest_amount_usd?: number;
    smart_scale?: number;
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
    session_ttl_days?: number;
  };
  polling?: PollingSettings;
  app_release?: AppReleaseInfo;
}

export interface ExchangeTestResponse {
  okx: {
    ok: boolean;
    skipped?: boolean;
    balance_usdt?: string | null;
    pos_mode?: string | null;
    message: string;
  };
  binance: {
    ok: boolean;
    skipped?: boolean;
    balance_usdt?: string | null;
    dual_position_mode?: boolean;
    message: string;
  };
  hyperliquid?: {
    ok: boolean;
    skipped?: boolean;
    account_value_usd?: string | null;
    signer_address?: string;
    agent_authorized?: boolean | null;
    message: string;
  };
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

export type PluginKind =
  | "risk_guard"
  | "signal_source"
  | "execution_venue"
  | "strategy"
  | "scheduler"
  | "sentinel"
  | "system";

export interface PluginItem {
  id: string;
  kind: PluginKind;
  name: string;
  version: string;
  enabled: boolean;
  configurable: boolean;
  core?: boolean;
  scope?: "platform" | "user";
  ui_scope?: string;
  config: Record<string, any>;
}

export interface PluginUpdatePayload {
  enabled?: boolean;
  config?: Record<string, any>;
}

export interface DailyPnlPoint {
  date: string;
  pnl: number;
  trades: number;
}

export interface SymbolAttribution {
  symbol: string;
  trades: number;
  win_rate_pct: number;
  realized_pnl: number;
  avg_slippage_bps: number;
}

export interface AnalyticsOverview {
  days: number;
  total_realized_pnl: number;
  win_trades: number;
  loss_trades: number;
  win_rate_pct: number;
  profit_factor: number;
  avg_slippage_bps: number;
  p50_slippage_bps: number;
  p95_slippage_bps: number;
  filled_orders: number;
  skipped_orders: number;
  failed_orders: number;
  latency_p50_ms: number | null;
  latency_p95_ms: number | null;
  daily_pnl: DailyPnlPoint[];
  symbol_breakdown: SymbolAttribution[];
}

export interface TraderDimensionScores {
  win_rate: number;
  profit_factor: number;
  stability: number;
  slippage_friendliness: number;
  holding_discipline: number;
  activity: number;
}

export interface TraderScoreCard {
  trader_id: number;
  exchange: string;
  nick_name: string;
  unique_code: string;
  overall_score: number;
  dimensions: TraderDimensionScores;
  trades_count: number;
  open_positions: number;
  realized_pnl: number;
  win_rate_pct: number;
  avg_slippage_bps: number;
}

export interface PriceAlertItem {
  id: number;
  symbol: string;
  condition: "ABOVE" | "BELOW" | string;
  target_price: string;
  note: string;
  triggered: boolean;
  triggered_at: string | null;
  created_at: string;
}

export interface FundingRateItem {
  symbol: string;
  funding_rate: number;
  rate_pct: number;
  annualized_pct: number;
  mark_price: number;
  next_funding_time: number;
  is_extreme: boolean;
}

export interface FundingRadarSnapshot {
  items: FundingRateItem[];
  extreme_count: number;
  threshold_pct: number;
  updated_at: string;
}

export interface R2SnapshotVersion {
  key: string;
  name: string;
  size_bytes: number;
  last_modified: string;
  etag: string | null;
  compressed: boolean;
}

export interface R2SnapshotsResponse {
  enabled: boolean;
  items: R2SnapshotVersion[];
  pitr_config: Record<string, any>;
}

export interface ExecutionVenuesResponse {
  router: Record<string, any>;
  venues: Array<{
    id: string;
    name: string;
    enabled: boolean;
    config: Record<string, any>;
  }>;
}
