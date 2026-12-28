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
};
