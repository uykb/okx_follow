import { useEffect, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Plus, SlidersHorizontal, X } from "lucide-react";
import { api } from "@/lib/api";
import { canAccessMartin } from "@/lib/role";
import {
  BelowMinAction,
  CopyRuleConfig,
  CopySizingMode,
  LeverageMode,
  PluginItem,
  Trader,
} from "@/types";
import { formatSizingPreview } from "@/lib/copySizing";
import { BottomSheet } from "@/components/BottomSheet";
import { TraderRulesPanel } from "@/components/TraderRulesPanel";
import { PluginSchemaForm } from "@/plugins/PluginSchemaForm";
import { MachinedToggle } from "@/components/motion/MachinedToggle";
import { emitIsland } from "@/components/motion/DynamicIsland";
import { GlassSelect } from "@/components/motion/GlassSelect";

interface CopyStrategySheetProps {
  open: boolean;
  onClose: () => void;
  traders: Trader[];
  copyRules?: CopyRuleConfig;
}

export function CopyStrategySheet({
  open,
  onClose,
  traders,
  copyRules,
}: CopyStrategySheetProps) {
  const queryClient = useQueryClient();
  const [tab, setTab] = useState<"params" | "rules" | "venues">("params");
  const [ruleSub, setRuleSub] = useState<"global" | "trader">("global");
  const [editingVenuePlugin, setEditingVenuePlugin] = useState<string | null>(null);

  // Strategy params
  const [sizingMode, setSizingMode] = useState<CopySizingMode>("min_notional_mult");
  const [multiplier, setMultiplier] = useState("1");
  const [fixedNotional, setFixedNotional] = useState("50");
  const [copyRatio, setCopyRatio] = useState("0.1");
  const [maxOrderNotional, setMaxOrderNotional] = useState("");
  const [belowMinAction, setBelowMinAction] = useState<BelowMinAction>("CLAMP_MIN");
  const [leverageMode, setLeverageMode] = useState<LeverageMode>("MAX_CAP");
  const [fixedLeverage, setFixedLeverage] = useState("10");
  const [investAmount, setInvestAmount] = useState("500");
  const [smartScale, setSmartScale] = useState("1");
  const [marginType, setMarginType] = useState("CROSSED");
  const [leverageCaps, setLeverageCaps] = useState("");
  const [maxOpenAge, setMaxOpenAge] = useState("60");
  const [maxAddMult, setMaxAddMult] = useState("3");

  // Global rule chips
  const [dirFilter, setDirFilter] = useState("BOTH");
  const [whitelist, setWhitelist] = useState<string[]>([]);
  const [blacklist, setBlacklist] = useState<string[]>([]);
  const [whiteInput, setWhiteInput] = useState("");
  const [blackInput, setBlackInput] = useState("");

  const { data: myStrategy } = useQuery({
    queryKey: ["myCopyTradeStrategy"],
    queryFn: api.getMyCopyTradeStrategy,
    enabled: open && tab === "params",
  });

  const { data: venuesData } = useQuery({
    queryKey: ["executionVenues"],
    queryFn: api.getExecutionVenues,
    enabled: open && tab === "venues",
  });

  const { data: plugins = [] } = useQuery({
    queryKey: ["myPlugins"],
    queryFn: api.getMyPlugins,
    enabled: open && tab === "venues",
  });

  const { data: meData } = useQuery({
    queryKey: ["auth", "me"],
    queryFn: api.checkAuth,
    staleTime: 60_000,
    enabled: open && tab === "venues",
  });
  const showMartin = canAccessMartin(meData);

  useEffect(() => {
    if (!myStrategy) return;
    setSizingMode(myStrategy.sizing_mode || "min_notional_mult");
    setMultiplier(String(myStrategy.notional_multiplier ?? 1));
    setFixedNotional(String(myStrategy.fixed_notional_usd ?? 50));
    setCopyRatio(String(myStrategy.copy_ratio ?? 0.1));
    setMaxOrderNotional(
      myStrategy.max_order_notional_usd != null ? String(myStrategy.max_order_notional_usd) : ""
    );
    setBelowMinAction(myStrategy.below_min_action || "CLAMP_MIN");
    setLeverageMode(myStrategy.leverage_mode || "MAX_CAP");
    setFixedLeverage(String(myStrategy.fixed_leverage ?? 10));
    setInvestAmount(String(myStrategy.invest_amount_usd ?? 500));
    setSmartScale(String(myStrategy.smart_scale ?? 1));
    setMarginType(myStrategy.margin_type || "CROSSED");
    setLeverageCaps(
      Object.entries(myStrategy.symbol_leverage_caps || {})
        .map(([k, v]) => `${k}:${v}`)
        .join(",")
    );
    setMaxOpenAge(String(myStrategy.max_open_age_sec ?? 60));
    setMaxAddMult(String(myStrategy.max_add_multiplier ?? 3));
  }, [myStrategy]);

  useEffect(() => {
    if (!open || !copyRules) return;
    setDirFilter(copyRules.direction_filter || "BOTH");
    setWhitelist(copyRules.symbol_whitelist || []);
    setBlacklist(copyRules.symbol_blacklist || []);
  }, [open, copyRules]);

  const parseCapsText = (raw: string): Record<string, number> => {
    const out: Record<string, number> = {};
    for (const part of raw.split(/[\s,，]+/)) {
      const [sym, val] = part.split(":");
      const s = sym?.trim().toUpperCase();
      const n = Number(val?.trim());
      if (s && Number.isFinite(n) && n > 0) {
        out[s] = Math.round(n);
      }
    }
    return out;
  };

  const saveParamsMutation = useMutation({
    mutationFn: async () => {
      const base = myStrategy || (await api.getMyCopyTradeStrategy());
      const maxCapNum = maxOrderNotional.trim() ? Number(maxOrderNotional.trim()) : null;
      return api.updateMyCopyTradeStrategy({
        ...base,
        sizing_mode: sizingMode,
        notional_multiplier: Number(multiplier) || 1,
        fixed_notional_usd: Number(fixedNotional) || 50,
        copy_ratio: Number(copyRatio) || 0.1,
        max_order_notional_usd:
          maxCapNum != null && Number.isFinite(maxCapNum) && maxCapNum > 0 ? maxCapNum : null,
        below_min_action: belowMinAction,
        leverage_mode: leverageMode,
        fixed_leverage: Math.round(Number(fixedLeverage) || 10),
        invest_amount_usd: Number(investAmount) || 500,
        smart_scale: Number(smartScale) || 1,
        margin_type: marginType,
        symbol_leverage_caps: parseCapsText(leverageCaps),
        max_open_age_sec: Number(maxOpenAge) || 60,
        max_add_multiplier: Number(maxAddMult) || 3,
      });
    },
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: ["copytradeStatus"] });
      queryClient.invalidateQueries({ queryKey: ["myCopyTradeStrategy"] });
      emitIsland({ message: "参数已保存", tone: "success", durationMs: 1400 });
    },
    onError: (err: Error) => {
      emitIsland({ message: err.message || "保存失败", tone: "error" });
    },
  });

  const saveRulesMutation = useMutation({
    mutationFn: () =>
      api.updateCopyTradeRules({
        direction_filter: dirFilter,
        symbol_whitelist: whitelist,
        symbol_blacklist: blacklist,
      }),
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: ["copytradeRules"] });
      queryClient.invalidateQueries({ queryKey: ["copytradeStatus"] });
      emitIsland({ message: "规则已保存", tone: "success", durationMs: 1400 });
    },
    onError: (err: Error) => {
      emitIsland({ message: err.message || "保存失败", tone: "error" });
    },
  });

  const togglePluginMutation = useMutation({
    mutationFn: ({ id, enabled }: { id: string; enabled: boolean }) =>
      api.updateMyPlugin(id, { enabled }),
    onSuccess: (updated) => {
      queryClient.setQueryData<PluginItem[]>(["myPlugins"], (prev) =>
        (prev || []).map((p) => (p.id === updated.id ? updated : p))
      );
      queryClient.invalidateQueries({ queryKey: ["executionVenues"] });
      emitIsland({ message: `${updated.name} 已更新`, tone: "success", durationMs: 1400 });
    },
  });

  const addChip = (kind: "white" | "black") => {
    const raw = kind === "white" ? whiteInput : blackInput;
    const tokens = raw
      .split(/[\s,，]+/)
      .map((s) => s.trim().toUpperCase())
      .filter(Boolean);
    if (tokens.length === 0) return;
    if (kind === "white") {
      setWhitelist((prev) => Array.from(new Set([...prev, ...tokens])));
      setWhiteInput("");
    } else {
      setBlacklist((prev) => Array.from(new Set([...prev, ...tokens])));
      setBlackInput("");
    }
  };

  const venuePlugins = plugins.filter((p) => p.kind === "execution_venue");

  return (
    <BottomSheet open={open} onClose={onClose} title="跟单配置" maxWidthClass="sm:max-w-md">
      <div className="space-y-3 text-xs">
        <div className="grid grid-cols-3 gap-1 p-1 rounded-xl bg-surface-subtle border border-surface-border">
          {(
            [
              { id: "params", label: "参数" },
              { id: "rules", label: "规则" },
              { id: "venues", label: "通道" },
            ] as const
          ).map((t) => (
            <button
              key={t.id}
              type="button"
              onClick={() => setTab(t.id)}
              className={`py-1.5 rounded-lg font-semibold transition-colors ${
                tab === t.id
                  ? "bg-black text-white dark:bg-white dark:text-black"
                  : "text-gray-500 dark:text-gray-400"
              }`}
            >
              {t.label}
            </button>
          ))}
        </div>

        {tab === "params" && (
          <div className="space-y-3">
            <div className="grid grid-cols-2 gap-2">
              <div className="space-y-1">
                <span className="text-[11px] text-gray-500 block">仓位模式</span>
                <GlassSelect
                  size="sm"
                  triggerClassName="h-9"
                  value={sizingMode}
                  options={[
                    { value: "smart_ratio", label: "智能跟单 (BN/HL)" },
                    { value: "proportional", label: "等比跟单" },
                    { value: "fixed_notional", label: "固定金额" },
                    { value: "min_notional_mult", label: "最小额倍率" },
                  ]}
                  onChange={(val) => {
                    const next = val as CopySizingMode;
                    setSizingMode(next);
                    if (
                      (next === "proportional" || next === "smart_ratio") &&
                      belowMinAction === "CLAMP_MIN"
                    ) {
                      setBelowMinAction("SKIP");
                    }
                    if (next === "smart_ratio" && leverageMode === "MAX_CAP") {
                      setLeverageMode("FOLLOW_TRADER");
                    }
                  }}
                  ariaLabel="仓位模式"
                />
              </div>
              {sizingMode === "smart_ratio" && (
                <>
                  <label className="space-y-1 block">
                    <span className="text-[11px] text-gray-500">跟单投资额 (U)</span>
                    <input
                      type="number"
                      step="50"
                      min="1"
                      value={investAmount}
                      onChange={(e) => setInvestAmount(e.target.value)}
                      className="w-full h-9 px-2.5 rounded-lg border border-surface-border bg-surface font-mono"
                    />
                  </label>
                  <label className="space-y-1 block">
                    <span className="text-[11px] text-gray-500">风险系数 (x)</span>
                    <input
                      type="number"
                      step="0.1"
                      min="0.1"
                      max="10"
                      value={smartScale}
                      onChange={(e) => setSmartScale(e.target.value)}
                      className="w-full h-9 px-2.5 rounded-lg border border-surface-border bg-surface font-mono"
                    />
                  </label>
                </>
              )}
              {sizingMode === "proportional" && (
                <label className="space-y-1 block">
                  <span className="text-[11px] text-gray-500">等比系数</span>
                  <input
                    type="number"
                    step="0.01"
                    min="0.0001"
                    value={copyRatio}
                    onChange={(e) => setCopyRatio(e.target.value)}
                    className="w-full h-9 px-2.5 rounded-lg border border-surface-border bg-surface font-mono"
                  />
                </label>
              )}
              {sizingMode === "fixed_notional" && (
                <label className="space-y-1 block">
                  <span className="text-[11px] text-gray-500">固定名义 (U)</span>
                  <input
                    type="number"
                    step="10"
                    min="1"
                    value={fixedNotional}
                    onChange={(e) => setFixedNotional(e.target.value)}
                    className="w-full h-9 px-2.5 rounded-lg border border-surface-border bg-surface font-mono"
                  />
                </label>
              )}
              {sizingMode === "min_notional_mult" && (
                <label className="space-y-1 block">
                  <span className="text-[11px] text-gray-500">名义倍率</span>
                  <input
                    type="number"
                    step="0.1"
                    min="0.1"
                    value={multiplier}
                    onChange={(e) => setMultiplier(e.target.value)}
                    className="w-full h-9 px-2.5 rounded-lg border border-surface-border bg-surface font-mono"
                  />
                </label>
              )}
              <label className="space-y-1 block">
                <span className="text-[11px] text-gray-500">单笔上限 (U)</span>
                <input
                  type="number"
                  step="10"
                  min="1"
                  placeholder="不限"
                  value={maxOrderNotional}
                  onChange={(e) => setMaxOrderNotional(e.target.value)}
                  className="w-full h-9 px-2.5 rounded-lg border border-surface-border bg-surface font-mono"
                />
              </label>
              <div className="space-y-1">
                <span className="text-[11px] text-gray-500 block">低于最小额</span>
                <GlassSelect
                  size="sm"
                  triggerClassName="h-9"
                  value={belowMinAction}
                  options={[
                    { value: "SKIP", label: "跳过" },
                    { value: "CLAMP_MIN", label: "补齐最小额" },
                  ]}
                  onChange={(val) => setBelowMinAction(val as BelowMinAction)}
                  ariaLabel="低于最小额策略"
                />
              </div>
              <div className="space-y-1">
                <span className="text-[11px] text-gray-500 block">杠杆策略</span>
                <GlassSelect
                  size="sm"
                  triggerClassName="h-9"
                  value={leverageMode}
                  options={[
                    { value: "FOLLOW_TRADER", label: "跟随交易员" },
                    { value: "MAX_CAP", label: "最大杠杆上限" },
                    { value: "FIXED", label: "固定杠杆" },
                  ]}
                  onChange={(val) => setLeverageMode(val as LeverageMode)}
                  ariaLabel="杠杆策略"
                />
              </div>
              {leverageMode === "FIXED" ? (
                <label className="space-y-1 block">
                  <span className="text-[11px] text-gray-500">固定杠杆 (x)</span>
                  <input
                    type="number"
                    step="1"
                    min="1"
                    max="125"
                    value={fixedLeverage}
                    onChange={(e) => setFixedLeverage(e.target.value)}
                    className="w-full h-9 px-2.5 rounded-lg border border-surface-border bg-surface font-mono"
                  />
                </label>
              ) : (
                <div className="space-y-1">
                  <span className="text-[11px] text-gray-500 block">保证金模式</span>
                  <GlassSelect
                    size="sm"
                    triggerClassName="h-9"
                    value={marginType}
                    options={[
                      { value: "CROSSED", label: "全仓 (CROSSED)" },
                      { value: "ISOLATED", label: "逐仓 (ISOLATED)" },
                    ]}
                    onChange={(val) => setMarginType(val)}
                    ariaLabel="保证金模式"
                  />
                </div>
              )}
              {leverageMode === "FIXED" && (
                <div className="col-span-2 space-y-1">
                  <span className="text-[11px] text-gray-500 block">保证金模式</span>
                  <GlassSelect
                    size="sm"
                    triggerClassName="h-9"
                    value={marginType}
                    options={[
                      { value: "CROSSED", label: "全仓 (CROSSED)" },
                      { value: "ISOLATED", label: "逐仓 (ISOLATED)" },
                    ]}
                    onChange={(val) => setMarginType(val)}
                    ariaLabel="保证金模式"
                  />
                </div>
              )}
              <label className="space-y-1 block">
                <span className="text-[11px] text-gray-500">开仓时效 (s)</span>
                <input
                  type="number"
                  min="5"
                  value={maxOpenAge}
                  onChange={(e) => setMaxOpenAge(e.target.value)}
                  className="w-full h-9 px-2.5 rounded-lg border border-surface-border bg-surface font-mono"
                />
              </label>
              <label className="space-y-1 block">
                <span className="text-[11px] text-gray-500">加仓倍率上限</span>
                <input
                  type="number"
                  step="0.5"
                  min="1"
                  value={maxAddMult}
                  onChange={(e) => setMaxAddMult(e.target.value)}
                  className="w-full h-9 px-2.5 rounded-lg border border-surface-border bg-surface font-mono"
                />
              </label>
              <label className="col-span-2 space-y-1 block">
                <span className="text-[11px] text-gray-500">币种杠杆上限</span>
                <input
                  type="text"
                  placeholder="BTCUSDT:20, ETHUSDT:15"
                  value={leverageCaps}
                  onChange={(e) => setLeverageCaps(e.target.value)}
                  className="w-full h-9 px-2.5 rounded-lg border border-surface-border bg-surface font-mono"
                />
              </label>
            </div>
            <div className="px-2.5 py-2 rounded-lg bg-surface-subtle border border-surface-border font-mono text-[11px] text-gray-700 dark:text-gray-200">
              {formatSizingPreview({
                sizingMode,
                copyRatio,
                fixedNotionalUsd: fixedNotional,
                notionalMultiplier: multiplier,
                investAmountUsd: investAmount,
                smartScale,
                maxOrderNotionalUsd: maxOrderNotional,
                belowMinAction,
              })}
            </div>
            <div className="flex justify-end">
              <button
                type="button"
                disabled={saveParamsMutation.isPending}
                onClick={() => saveParamsMutation.mutate()}
                className="px-4 py-2 rounded-xl bg-black dark:bg-white text-white dark:text-black font-bold disabled:opacity-50"
              >
                {saveParamsMutation.isPending ? "保存中..." : "保存"}
              </button>
            </div>
          </div>
        )}

        {tab === "rules" && (
          <div className="space-y-3">
            <div className="grid grid-cols-2 gap-1.5">
              {(
                [
                  { id: "global", label: "全局" },
                  { id: "trader", label: "单交易员" },
                ] as const
              ).map((r) => (
                <button
                  key={r.id}
                  type="button"
                  onClick={() => setRuleSub(r.id)}
                  className={`py-1.5 rounded-lg border font-semibold ${
                    ruleSub === r.id
                      ? "bg-surface text-gray-900 dark:text-white border-black dark:border-white"
                      : "bg-surface-subtle text-gray-500 border-surface-border"
                  }`}
                >
                  {r.label}
                </button>
              ))}
            </div>

            {ruleSub === "global" ? (
              <div className="space-y-3">
                <div className="grid grid-cols-3 gap-1.5">
                  {(
                    [
                      { id: "BOTH", label: "双向" },
                      { id: "LONG_ONLY", label: "仅多" },
                      { id: "SHORT_ONLY", label: "仅空" },
                    ] as const
                  ).map((d) => (
                    <button
                      key={d.id}
                      type="button"
                      onClick={() => setDirFilter(d.id)}
                      className={`py-1.5 rounded-lg border font-semibold ${
                        dirFilter === d.id
                          ? "bg-black text-white border-black dark:bg-white dark:text-black dark:border-white"
                          : "bg-surface-subtle text-gray-600 dark:text-gray-300 border-surface-border"
                      }`}
                    >
                      {d.label}
                    </button>
                  ))}
                </div>

                <div className="space-y-1.5">
                  <span className="text-[11px] text-gray-500 block">黑名单</span>
                  <div className="flex flex-wrap gap-1.5">
                    {blacklist.map((sym) => (
                      <span
                        key={sym}
                        className="inline-flex items-center gap-1 px-2 py-0.5 rounded-full bg-[#fef1f2] text-[#e11d48] dark:bg-[#f6465d]/15 dark:text-[#f6465d] font-mono text-[11px]"
                      >
                        {sym}
                        <button
                          type="button"
                          onClick={() => setBlacklist((p) => p.filter((x) => x !== sym))}
                        >
                          <X className="w-3 h-3" />
                        </button>
                      </span>
                    ))}
                  </div>
                  <div className="flex gap-1.5">
                    <input
                      value={blackInput}
                      onChange={(e) => setBlackInput(e.target.value)}
                      placeholder="DOGEUSDT"
                      className="flex-1 h-8 px-2 rounded-lg border border-surface-border bg-surface font-mono"
                    />
                    <button
                      type="button"
                      onClick={() => addChip("black")}
                      className="px-2.5 rounded-lg border border-surface-border bg-surface"
                    >
                      <Plus className="w-3.5 h-3.5" />
                    </button>
                  </div>
                </div>

                <div className="space-y-1.5">
                  <span className="text-[11px] text-gray-500 block">白名单</span>
                  <div className="flex flex-wrap gap-1.5">
                    {whitelist.map((sym) => (
                      <span
                        key={sym}
                        className="inline-flex items-center gap-1 px-2 py-0.5 rounded-full bg-[#eafaf3] text-[#008a52] dark:bg-[#00c076]/15 dark:text-[#00c076] font-mono text-[11px]"
                      >
                        {sym}
                        <button
                          type="button"
                          onClick={() => setWhitelist((p) => p.filter((x) => x !== sym))}
                        >
                          <X className="w-3 h-3" />
                        </button>
                      </span>
                    ))}
                  </div>
                  <div className="flex gap-1.5">
                    <input
                      value={whiteInput}
                      onChange={(e) => setWhiteInput(e.target.value)}
                      placeholder="BTCUSDT"
                      className="flex-1 h-8 px-2 rounded-lg border border-surface-border bg-surface font-mono"
                    />
                    <button
                      type="button"
                      onClick={() => addChip("white")}
                      className="px-2.5 rounded-lg border border-surface-border bg-surface"
                    >
                      <Plus className="w-3.5 h-3.5" />
                    </button>
                  </div>
                </div>

                <div className="flex justify-end">
                  <button
                    type="button"
                    disabled={saveRulesMutation.isPending}
                    onClick={() => saveRulesMutation.mutate()}
                    className="px-4 py-2 rounded-xl bg-black dark:bg-white text-white dark:text-black font-bold disabled:opacity-50"
                  >
                    {saveRulesMutation.isPending ? "保存中..." : "保存"}
                  </button>
                </div>
              </div>
            ) : (
              <TraderRulesPanel traders={traders} />
            )}
          </div>
        )}

        {tab === "venues" && (
          <div className="space-y-2 max-h-[55vh] overflow-y-auto">
            {venuesData?.venues && venuesData.venues.length > 0 && (
              <div className="flex flex-wrap gap-1.5 pb-1">
                {venuesData.venues.map((v) => (
                  <span
                    key={v.id}
                    className={`px-2 py-0.5 rounded-full text-[10px] font-mono border ${
                      v.enabled
                        ? "bg-[#eafaf3] text-[#008a52] border-[#a3e9cb] dark:bg-[#00c076]/15 dark:text-[#00c076] dark:border-[#00c076]/30"
                        : "bg-surface-subtle text-gray-400 border-surface-border"
                    }`}
                  >
                    {v.id.replace("venue.", "")}
                  </span>
                ))}
              </div>
            )}
            {venuePlugins.map((p) => {
              const hasUserConfigurableFields =
                p.id !== "venue.binance_futures" || showMartin;
              const isEditing = hasUserConfigurableFields && editingVenuePlugin === p.id;
              return (
                <div
                  key={p.id}
                  className="rounded-xl border border-surface-border bg-surface-subtle/60 px-3 py-2.5 space-y-2.5"
                >
                  <div className="flex items-center justify-between gap-2">
                    <span className="font-semibold text-gray-900 dark:text-white truncate">
                      {p.name}
                    </span>
                    <div className="flex items-center gap-2 shrink-0">
                      {hasUserConfigurableFields && (
                        <button
                          type="button"
                          onClick={() => setEditingVenuePlugin(isEditing ? null : p.id)}
                          className={`p-1.5 rounded-lg border ${
                            isEditing
                              ? "border-black bg-black text-white dark:border-white dark:bg-white dark:text-black"
                              : "border-surface-border bg-surface text-gray-600 dark:text-gray-300"
                          }`}
                        >
                          <SlidersHorizontal className="w-3.5 h-3.5" />
                        </button>
                      )}
                      {!p.core && (
                        <MachinedToggle
                          size="sm"
                          checked={p.enabled}
                          disabled={togglePluginMutation.isPending}
                          onChange={() =>
                            togglePluginMutation.mutate({ id: p.id, enabled: !p.enabled })
                          }
                          ariaLabel={p.name}
                        />
                      )}
                    </div>
                  </div>
                  {isEditing && (
                    <div className="pt-2 border-t border-surface-border">
                      <PluginSchemaForm
                        plugin={p}
                        onSaved={() => setEditingVenuePlugin(null)}
                      />
                    </div>
                  )}
                </div>
              );
            })}
          </div>
        )}
      </div>
    </BottomSheet>
  );
}
