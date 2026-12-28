export type PluginFieldType = "number" | "select" | "boolean" | "string" | "string_list";

export interface PluginFieldSchema {
  key: string;
  label: string;
  type: PluginFieldType;
  step?: string;
  min?: number;
  max?: number;
  options?: { value: string; label: string }[];
}

export const PLUGIN_FIELD_SCHEMAS: Record<string, PluginFieldSchema[]> = {
  "risk.martin_conflict": [
    {
      key: "mode",
      label: "模式",
      type: "select",
      options: [
        { value: "strict_reserve", label: "严格独占" },
        { value: "opposite_only", label: "仅拦反向" },
      ],
    },
    {
      key: "reserved_symbols",
      label: "保留标的",
      type: "string_list",
    },
  ],
  "risk.exposure_guard": [
    {
      key: "max_symbol_exposure_usd",
      label: "单币上限(U)",
      type: "number",
      step: "10",
      min: 0,
    },
    {
      key: "max_total_exposure_usd",
      label: "总敞口上限(U)",
      type: "number",
      step: "50",
      min: 0,
    },
  ],
  "risk.daily_loss_guard": [
    {
      key: "max_daily_loss_usd",
      label: "日亏上限(U)",
      type: "number",
      step: "5",
      min: 0,
    },
    {
      key: "auto_trip_circuit",
      label: "自动熔断",
      type: "boolean",
    },
  ],
  "scheduler.adaptive_polling": [
    {
      key: "burst_interval_sec",
      label: "极速间隔(s)",
      type: "number",
      step: "1",
      min: 1,
      max: 10,
    },
    {
      key: "burst_hold_sec",
      label: "极速保持(s)",
      type: "number",
      step: "10",
      min: 10,
      max: 600,
    },
    {
      key: "eco_idle_after_sec",
      label: "节能触发(s)",
      type: "number",
      step: "30",
      min: 30,
      max: 7200,
    },
    {
      key: "eco_multiplier",
      label: "节能倍率",
      type: "number",
      step: "1",
      min: 1,
      max: 10,
    },
    {
      key: "eco_max_interval_sec",
      label: "节能上限(s)",
      type: "number",
      step: "5",
      min: 5,
      max: 120,
    },
    {
      key: "volatility_trigger_pct",
      label: "波动阈值(%)",
      type: "number",
      step: "0.1",
      min: 0.1,
      max: 50,
    },
  ],
  "source.hyperliquid": [
    {
      key: "info_url",
      label: "Info URL",
      type: "string",
    },
  ],
  "source.binance_lead": [
    {
      key: "mode",
      label: "采集模式",
      type: "select",
      options: [
        { value: "auto", label: "自动" },
        { value: "positions", label: "公开持仓" },
        { value: "shadow_ledger", label: "订单推演" },
      ],
    },
    {
      key: "base_url",
      label: "接口地址",
      type: "string",
    },
    {
      key: "fail_closed_on_drift",
      label: "漂移熔断",
      type: "boolean",
    },
    {
      key: "min_poll_interval_sec",
      label: "轮询间隔(s)",
      type: "number",
      step: "1",
      min: 5,
      max: 120,
    },
  ],
  "source.webhook": [
    {
      key: "secret",
      label: "签名密钥",
      type: "string",
    },
    {
      key: "auto_copytrade",
      label: "自动跟单",
      type: "boolean",
    },
  ],
  "venue.binance_futures": [
    {
      key: "position_mode",
      label: "持仓模式",
      type: "select",
      options: [
        { value: "one_way", label: "单向" },
        { value: "hedge", label: "双向" },
        { value: "auto", label: "自动" },
      ],
    },
    {
      key: "allow_hedge_coexistence",
      label: "双向共存",
      type: "boolean",
    },
  ],
  "venue.router": [
    {
      key: "default_venue",
      label: "默认通道",
      type: "select",
      options: [
        { value: "venue.binance_futures", label: "币安合约" },
        { value: "venue.okx_swap", label: "OKX 合约" },
        { value: "venue.hyperliquid", label: "Hyperliquid" },
      ],
    },
    {
      key: "same_exchange_copy",
      label: "同所跟单",
      type: "boolean",
    },
  ],
  "venue.okx_swap": [
    {
      key: "td_mode",
      label: "保证金模式",
      type: "select",
      options: [
        { value: "cross", label: "全仓" },
        { value: "isolated", label: "逐仓" },
      ],
    },
    {
      key: "position_mode",
      label: "持仓模式",
      type: "select",
      options: [
        { value: "net", label: "净持仓" },
        { value: "long_short", label: "开平仓" },
      ],
    },
    {
      key: "dry_run",
      label: "模拟模式",
      type: "boolean",
    },
  ],
  "venue.hyperliquid": [
    {
      key: "exchange_url",
      label: "Exchange URL",
      type: "string",
    },
    {
      key: "wallet_address",
      label: "钱包地址",
      type: "string",
    },
    {
      key: "slippage_bps",
      label: "滑点(bps)",
      type: "number",
      step: "5",
      min: 1,
      max: 1000,
    },
    {
      key: "dry_run",
      label: "模拟模式",
      type: "boolean",
    },
  ],
  "sentinel.funding_radar": [
    {
      key: "abs_rate_warn_pct",
      label: "阈值(%)",
      type: "number",
      step: "0.01",
      min: 0.01,
      max: 5,
    },
    {
      key: "poll_interval_sec",
      label: "扫描间隔(s)",
      type: "number",
      step: "30",
      min: 30,
      max: 3600,
    },
    {
      key: "cooldown_sec",
      label: "冷却(s)",
      type: "number",
      step: "60",
      min: 60,
      max: 86400,
    },
  ],
  "backup.r2_pitr": [
    {
      key: "min_interval_sec",
      label: "归档间隔(s)",
      type: "number",
      step: "60",
      min: 0,
      max: 86400,
    },
    {
      key: "max_versions",
      label: "保留版本",
      type: "number",
      step: "1",
      min: 1,
      max: 200,
    },
  ],
};
