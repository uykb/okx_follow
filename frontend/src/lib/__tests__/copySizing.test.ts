import { describe, expect, it } from "vitest";
import { formatSizingPreview, formatTraderRuleSizingBadge } from "@/lib/copySizing";
import { TraderCopyRule } from "@/types";

function baseRule(overrides: Partial<TraderCopyRule> = {}): TraderCopyRule {
  return {
    trader_id: 1,
    enabled: true,
    notional_multiplier: null,
    direction_filter: null,
    reverse_copy: false,
    take_profit_pct: null,
    stop_loss_pct: null,
    symbol_whitelist: [],
    symbol_blacklist: [],
    ...overrides,
  };
}

describe("copySizing helpers", () => {
  it("formats proportional preview and applies cap truncation", () => {
    expect(
      formatSizingPreview({
        sizingMode: "proportional",
        copyRatio: 0.05,
        belowMinAction: "SKIP",
      })
    ).toBe("交易员开 10,000 U → 我方约 500 U");

    expect(
      formatSizingPreview({
        sizingMode: "proportional",
        copyRatio: 0.05,
        maxOrderNotionalUsd: 300,
        belowMinAction: "SKIP",
      })
    ).toBe("交易员开 10,000 U → 我方约 300 U（上限 300 U）");
  });

  it("shows skip hint when proportional or fixed amount is below min notional", () => {
    expect(
      formatSizingPreview({
        sizingMode: "proportional",
        copyRatio: 0.0002,
        belowMinAction: "SKIP",
        sampleMinNotional: 5,
      })
    ).toBe("交易员开 10,000 U → 2 U（低于 5 U 将跳过）");

    expect(
      formatSizingPreview({
        sizingMode: "fixed_notional",
        fixedNotionalUsd: 120,
      })
    ).toBe("单笔定额 → 我方约 120 U");

    expect(
      formatSizingPreview({
        sizingMode: "min_notional_mult",
        notionalMultiplier: 10,
      })
    ).toBe("最小额 5 U × 10 → 我方约 50 U");
  });

  it("formats trader card sizing badges for each mode", () => {
    expect(
      formatTraderRuleSizingBadge(
        baseRule({ sizing_mode: "proportional", copy_ratio: 0.05 })
      )
    ).toBe("5%");
    expect(
      formatTraderRuleSizingBadge(
        baseRule({ sizing_mode: "fixed_notional", fixed_notional_usd: 80 })
      )
    ).toBe("80U");
    expect(
      formatTraderRuleSizingBadge(baseRule({ notional_multiplier: 12 }))
    ).toBe("12x");
    expect(
      formatTraderRuleSizingBadge(
        baseRule({ enabled: false, sizing_mode: "proportional", copy_ratio: 0.05 })
      )
    ).toBeNull();
    expect(
      formatTraderRuleSizingBadge(
        baseRule({ sizing_mode: "smart_ratio", invest_amount_usd: 500 })
      )
    ).toBe("智能 500U");
    expect(
      formatTraderRuleSizingBadge(baseRule({ sizing_mode: "smart_ratio" }))
    ).toBe("智能");
  });

  it("formats smart_ratio preview with equity, scale, and cap", () => {
    expect(
      formatSizingPreview({
        sizingMode: "smart_ratio",
        investAmountUsd: 1000,
        smartScale: 1,
        traderEquityUsd: 20000,
        sampleTraderNotional: 2000,
        belowMinAction: "SKIP",
      })
    ).toBe("权益 20,000 U 开 2,000 U → 我方约 100 U");

    expect(
      formatSizingPreview({
        sizingMode: "smart_ratio",
        investAmountUsd: 1000,
        smartScale: 2,
        traderEquityUsd: 20000,
        sampleTraderNotional: 2000,
        maxOrderNotionalUsd: 150,
        belowMinAction: "SKIP",
      })
    ).toBe("权益 20,000 U 开 2,000 U → 我方约 150 U（上限 150 U）");
  });
});
