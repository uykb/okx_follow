import { BelowMinAction, CopySizingMode, TraderCopyRule } from "@/types";

export interface SizingPreviewInput {
  sizingMode: CopySizingMode | "" | null | undefined;
  copyRatio?: number | string | null;
  fixedNotionalUsd?: number | string | null;
  notionalMultiplier?: number | string | null;
  investAmountUsd?: number | string | null;
  smartScale?: number | string | null;
  traderEquityUsd?: number | string | null;
  maxOrderNotionalUsd?: number | string | null;
  belowMinAction?: BelowMinAction | "" | null;
  sampleTraderNotional?: number;
  sampleMinNotional?: number;
}

function toPosNum(v: number | string | null | undefined): number | null {
  if (v === null || v === undefined || v === "") return null;
  const n = typeof v === "number" ? v : Number(String(v).trim());
  return Number.isFinite(n) && n > 0 ? n : null;
}

function fmtUsd(v: number): string {
  if (Number.isInteger(v)) return v.toLocaleString("en-US");
  return v.toLocaleString("en-US", { minimumFractionDigits: 0, maximumFractionDigits: 2 });
}

export function formatSizingPreview(input: SizingPreviewInput): string {
  const mode = input.sizingMode || "min_notional_mult";
  const sampleTrader = input.sampleTraderNotional ?? 10_000;
  const sampleMin = input.sampleMinNotional ?? 5;
  const maxCap = toPosNum(input.maxOrderNotionalUsd);

  let raw = 0;
  let prefix = "";
  if (mode === "smart_ratio") {
    const invest = toPosNum(input.investAmountUsd) ?? 500;
    const scale = toPosNum(input.smartScale) ?? 1;
    const equity = toPosNum(input.traderEquityUsd) ?? 20_000;
    const trade = input.sampleTraderNotional ?? Math.round(equity * 0.1);
    raw = invest * (trade / equity) * scale;
    prefix = `权益 ${fmtUsd(equity)} U 开 ${fmtUsd(trade)} U → `;
  } else if (mode === "proportional") {
    const ratio = toPosNum(input.copyRatio) ?? 0.1;
    raw = sampleTrader * ratio;
    prefix = `交易员开 ${fmtUsd(sampleTrader)} U → `;
  } else if (mode === "fixed_notional") {
    raw = toPosNum(input.fixedNotionalUsd) ?? 50;
    prefix = "单笔定额 → ";
  } else {
    const mult = toPosNum(input.notionalMultiplier) ?? 10;
    raw = sampleMin * mult;
    prefix = `最小额 ${fmtUsd(sampleMin)} U × ${mult} → `;
  }

  let effective = raw;
  let note = "";
  if (maxCap !== null && effective > maxCap) {
    effective = maxCap;
    note = `（上限 ${fmtUsd(maxCap)} U）`;
  } else if (input.belowMinAction === "SKIP" && effective < sampleMin) {
    return `${prefix}${fmtUsd(effective)} U（低于 ${fmtUsd(sampleMin)} U 将跳过）`;
  }

  return `${prefix}我方约 ${fmtUsd(effective)} U${note}`;
}

export function formatTraderRuleSizingBadge(rule?: TraderCopyRule | null): string | null {
  if (!rule || !rule.enabled) return null;
  if (rule.sizing_mode === "smart_ratio") {
    return rule.invest_amount_usd != null && rule.invest_amount_usd > 0
      ? `智能 ${fmtUsd(rule.invest_amount_usd)}U`
      : "智能";
  }
  if (rule.sizing_mode === "proportional" && rule.copy_ratio != null && rule.copy_ratio > 0) {
    const pct = Number((rule.copy_ratio * 100).toFixed(2));
    return `${pct}%`;
  }
  if (rule.sizing_mode === "fixed_notional" && rule.fixed_notional_usd != null && rule.fixed_notional_usd > 0) {
    return `${fmtUsd(rule.fixed_notional_usd)}U`;
  }
  if (rule.notional_multiplier != null && rule.notional_multiplier > 0) {
    return `${rule.notional_multiplier}x`;
  }
  return null;
}
