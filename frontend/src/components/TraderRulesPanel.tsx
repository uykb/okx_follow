import { useEffect, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { api } from "@/lib/api";
import { BelowMinAction, CopySizingMode, LeverageMode, Trader, TraderCopyRule } from "@/types";
import { formatSizingPreview } from "@/lib/copySizing";
import { MachinedToggle } from "@/components/motion/MachinedToggle";
import { emitIsland } from "@/components/motion/DynamicIsland";
import { GlassSelect } from "@/components/motion/GlassSelect";

interface TraderRulesPanelProps {
  traders: Trader[];
}

export function TraderRulesPanel({ traders }: TraderRulesPanelProps) {
  const queryClient = useQueryClient();
  const [selectedId, setSelectedId] = useState<number>(() => traders[0]?.id ?? 0);
  const [enabled, setEnabled] = useState(true);
  const [multInput, setMultInput] = useState("");
  const [sizingModeInput, setSizingModeInput] = useState<"" | CopySizingMode>("");
  const [copyRatioInput, setCopyRatioInput] = useState("");
  const [fixedNotionalInput, setFixedNotionalInput] = useState("");
  const [maxNotionalInput, setMaxNotionalInput] = useState("");
  const [belowMinInput, setBelowMinInput] = useState<"" | BelowMinAction>("");
  const [leverageModeInput, setLeverageModeInput] = useState<"" | LeverageMode>("");
  const [fixedLevInput, setFixedLevInput] = useState("");
  const [investAmountInput, setInvestAmountInput] = useState("");
  const [refEquityInput, setRefEquityInput] = useState("");
  const [smartScaleInput, setSmartScaleInput] = useState("");
  const [traderStopLossUsdInput, setTraderStopLossUsdInput] = useState("");
  const [dirInput, setDirInput] = useState("");
  const [reverseCopy, setReverseCopy] = useState(false);
  const [tpInput, setTpInput] = useState("");
  const [slInput, setSlInput] = useState("");
  const [whitelistInput, setWhitelistInput] = useState("");
  const [blacklistInput, setBlacklistInput] = useState("");

  const { data: rules = [] } = useQuery({
    queryKey: ["traderCopyRules"],
    queryFn: api.getTraderCopyRules,
  });

  useEffect(() => {
    if (!selectedId && traders.length > 0) {
      setSelectedId(traders[0].id);
    }
  }, [traders, selectedId]);

  useEffect(() => {
    const found = rules.find((r) => r.trader_id === selectedId);
    if (found) {
      setEnabled(found.enabled);
      setMultInput(found.notional_multiplier != null ? String(found.notional_multiplier) : "");
      setSizingModeInput(found.sizing_mode || "");
      setCopyRatioInput(found.copy_ratio != null ? String(found.copy_ratio) : "");
      setFixedNotionalInput(
        found.fixed_notional_usd != null ? String(found.fixed_notional_usd) : ""
      );
      setMaxNotionalInput(
        found.max_order_notional_usd != null ? String(found.max_order_notional_usd) : ""
      );
      setBelowMinInput(found.below_min_action || "");
      setLeverageModeInput(found.leverage_mode || "");
      setFixedLevInput(found.fixed_leverage != null ? String(found.fixed_leverage) : "");
      setInvestAmountInput(found.invest_amount_usd != null ? String(found.invest_amount_usd) : "");
      setRefEquityInput(
        found.trader_ref_equity_usd != null ? String(found.trader_ref_equity_usd) : ""
      );
      setSmartScaleInput(found.smart_scale != null ? String(found.smart_scale) : "");
      setTraderStopLossUsdInput(
        found.trader_stop_loss_usd != null ? String(found.trader_stop_loss_usd) : ""
      );
      setDirInput(found.direction_filter || "");
      setReverseCopy(found.reverse_copy);
      setTpInput(found.take_profit_pct != null ? String(found.take_profit_pct) : "");
      setSlInput(found.stop_loss_pct != null ? String(found.stop_loss_pct) : "");
      setWhitelistInput((found.symbol_whitelist || []).join(", "));
      setBlacklistInput((found.symbol_blacklist || []).join(", "));
    } else {
      setEnabled(true);
      setMultInput("");
      setSizingModeInput("");
      setCopyRatioInput("");
      setFixedNotionalInput("");
      setMaxNotionalInput("");
      setBelowMinInput("");
      setLeverageModeInput("");
      setFixedLevInput("");
      setInvestAmountInput("");
      setRefEquityInput("");
      setSmartScaleInput("");
      setTraderStopLossUsdInput("");
      setDirInput("");
      setReverseCopy(false);
      setTpInput("");
      setSlInput("");
      setWhitelistInput("");
      setBlacklistInput("");
    }
  }, [selectedId, rules]);

  const saveMutation = useMutation({
    mutationFn: (payload: TraderCopyRule) => api.upsertTraderCopyRule(payload.trader_id, payload),
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: ["traderCopyRules"] });
      emitIsland({ message: "已保存", tone: "success", durationMs: 1600 });
    },
    onError: (err: any) => {
      emitIsland({ message: err?.message || "保存失败", tone: "error" });
    },
  });

  const deleteMutation = useMutation({
    mutationFn: (tid: number) => api.deleteTraderCopyRule(tid),
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: ["traderCopyRules"] });
      emitIsland({ message: "已重置", tone: "warning", durationMs: 1600 });
    },
  });

  if (traders.length === 0) {
    return <div className="py-3 text-center text-xs text-gray-400">暂无交易员</div>;
  }

  const hasSaved = rules.some((r) => r.trader_id === selectedId);
  const selectedTrader = traders.find((t) => t.id === selectedId);

  const handleSave = () => {
    if (!selectedId) return;
    const parseOptNum = (s: string) => {
      const t = s.trim();
      if (!t) return null;
      const n = Number(t);
      return Number.isFinite(n) ? n : null;
    };
    const parseList = (s: string) =>
      s
        .split(/[\s,，]+/)
        .map((x) => x.trim().toUpperCase())
        .filter(Boolean);
    saveMutation.mutate({
      trader_id: selectedId,
      enabled,
      notional_multiplier: parseOptNum(multInput),
      sizing_mode: sizingModeInput || null,
      copy_ratio: parseOptNum(copyRatioInput),
      fixed_notional_usd: parseOptNum(fixedNotionalInput),
      max_order_notional_usd: parseOptNum(maxNotionalInput),
      below_min_action: belowMinInput || null,
      leverage_mode: leverageModeInput || null,
      fixed_leverage:
        leverageModeInput === "FIXED" && parseOptNum(fixedLevInput) != null
          ? Math.round(parseOptNum(fixedLevInput)!)
          : null,
      invest_amount_usd: parseOptNum(investAmountInput),
      trader_ref_equity_usd: parseOptNum(refEquityInput),
      smart_scale: parseOptNum(smartScaleInput),
      trader_stop_loss_usd: parseOptNum(traderStopLossUsdInput),
      direction_filter: dirInput || null,
      reverse_copy: reverseCopy,
      take_profit_pct: parseOptNum(tpInput),
      stop_loss_pct: parseOptNum(slInput),
      symbol_whitelist: parseList(whitelistInput),
      symbol_blacklist: parseList(blacklistInput),
    });
  };

  return (
    <div className="space-y-3 text-xs">
      <div className="flex items-center gap-2">
        <GlassSelect
          size="sm"
          triggerClassName="h-9"
          className="flex-1 min-w-0"
          value={selectedId}
          options={traders.map((t) => ({
            value: t.id,
            label: `#${t.slot_no ?? t.id} ${t.nick_name || t.unique_code.slice(-6)}`,
          }))}
          onChange={(val) => setSelectedId(Number(val))}
          ariaLabel="选择交易员"
        />
        <MachinedToggle
          size="sm"
          checked={enabled}
          onChange={() => setEnabled((v) => !v)}
          ariaLabel="启用规则"
        />
      </div>

      {selectedTrader?.detected_equity_usd && (
        <div className="flex items-center justify-between px-3 py-1.5 rounded-lg bg-surface-subtle border border-surface-border text-[11px]">
          <span className="text-gray-500">交易员实时权益</span>
          <span className="font-mono font-semibold text-gray-900 dark:text-white">
            {Number(selectedTrader.detected_equity_usd).toLocaleString("en-US", {
              maximumFractionDigits: 2,
            })}{" "}
            U
          </span>
        </div>
      )}

      <div className="grid grid-cols-2 gap-2">
        <div className="space-y-1">
          <label className="text-[11px] text-gray-500">仓位模式</label>
          <GlassSelect
            size="sm"
            value={sizingModeInput}
            options={[
              { value: "", label: "全局默认" },
              { value: "smart_ratio", label: "智能跟单" },
              { value: "proportional", label: "等比跟单" },
              { value: "fixed_notional", label: "固定金额" },
              { value: "min_notional_mult", label: "最小额倍率" },
            ]}
            onChange={(val) => setSizingModeInput(val as "" | CopySizingMode)}
            ariaLabel="仓位模式"
          />
        </div>
        {sizingModeInput === "smart_ratio" && (
          <>
            <div className="space-y-1">
              <label className="text-[11px] text-gray-500">跟单投资额 (U)</label>
              <input
                type="number"
                step="50"
                placeholder="默认"
                value={investAmountInput}
                onChange={(e) => setInvestAmountInput(e.target.value)}
                className="w-full h-8 px-2 rounded-lg border border-surface-border bg-surface font-mono"
              />
            </div>
            <div className="space-y-1">
              <label className="text-[11px] text-gray-500">风险系数 (x)</label>
              <input
                type="number"
                step="0.1"
                min="0.1"
                max="10"
                placeholder="1"
                value={smartScaleInput}
                onChange={(e) => setSmartScaleInput(e.target.value)}
                className="w-full h-8 px-2 rounded-lg border border-surface-border bg-surface font-mono"
              />
            </div>
            <div className="space-y-1">
              <label className="text-[11px] text-gray-500">参考权益 (U)</label>
              <input
                type="number"
                step="100"
                placeholder={selectedTrader?.exchange === "okx" ? "OKX 必填" : "留空自动"}
                value={refEquityInput}
                onChange={(e) => setRefEquityInput(e.target.value)}
                className="w-full h-8 px-2 rounded-lg border border-surface-border bg-surface font-mono"
              />
            </div>
          </>
        )}
        {sizingModeInput === "proportional" && (
          <div className="space-y-1">
            <label className="text-[11px] text-gray-500">等比系数</label>
            <input
              type="number"
              step="0.01"
              placeholder="默认"
              value={copyRatioInput}
              onChange={(e) => setCopyRatioInput(e.target.value)}
              className="w-full h-8 px-2 rounded-lg border border-surface-border bg-surface font-mono"
            />
          </div>
        )}
        {sizingModeInput === "fixed_notional" && (
          <div className="space-y-1">
            <label className="text-[11px] text-gray-500">固定名义 (U)</label>
            <input
              type="number"
              step="10"
              placeholder="默认"
              value={fixedNotionalInput}
              onChange={(e) => setFixedNotionalInput(e.target.value)}
              className="w-full h-8 px-2 rounded-lg border border-surface-border bg-surface font-mono"
            />
          </div>
        )}
        {(sizingModeInput === "" || sizingModeInput === "min_notional_mult") && (
          <div className="space-y-1">
            <label className="text-[11px] text-gray-500">倍率</label>
            <input
              type="number"
              step="0.5"
              placeholder="默认"
              value={multInput}
              onChange={(e) => setMultInput(e.target.value)}
              className="w-full h-8 px-2 rounded-lg border border-surface-border bg-surface font-mono"
            />
          </div>
        )}
        <div className="space-y-1">
          <label className="text-[11px] text-gray-500">单笔上限 (U)</label>
          <input
            type="number"
            step="10"
            placeholder="全局默认"
            value={maxNotionalInput}
            onChange={(e) => setMaxNotionalInput(e.target.value)}
            className="w-full h-8 px-2 rounded-lg border border-surface-border bg-surface font-mono"
          />
        </div>
        <div className="space-y-1">
          <label className="text-[11px] text-gray-500">低于最小额</label>
          <GlassSelect
            size="sm"
            value={belowMinInput}
            options={[
              { value: "", label: "全局默认" },
              { value: "SKIP", label: "跳过" },
              { value: "CLAMP_MIN", label: "补齐最小额" },
            ]}
            onChange={(val) => setBelowMinInput(val as "" | BelowMinAction)}
            ariaLabel="低于最小额策略"
          />
        </div>
        <div className="space-y-1">
          <label className="text-[11px] text-gray-500">杠杆策略</label>
          <GlassSelect
            size="sm"
            value={leverageModeInput}
            options={[
              { value: "", label: "全局默认" },
              { value: "FOLLOW_TRADER", label: "跟随交易员" },
              { value: "MAX_CAP", label: "最大杠杆上限" },
              { value: "FIXED", label: "固定杠杆" },
            ]}
            onChange={(val) => setLeverageModeInput(val as "" | LeverageMode)}
            ariaLabel="杠杆策略"
          />
        </div>
        {leverageModeInput === "FIXED" ? (
          <div className="space-y-1">
            <label className="text-[11px] text-gray-500">固定杠杆 (x)</label>
            <input
              type="number"
              step="1"
              min="1"
              max="125"
              placeholder="10"
              value={fixedLevInput}
              onChange={(e) => setFixedLevInput(e.target.value)}
              className="w-full h-8 px-2 rounded-lg border border-surface-border bg-surface font-mono"
            />
          </div>
        ) : (
          <div className="space-y-1">
            <label className="text-[11px] text-gray-500">方向</label>
            <GlassSelect
              size="sm"
              value={dirInput}
              options={[
                { value: "", label: "全局默认" },
                { value: "BOTH", label: "双向" },
                { value: "LONG_ONLY", label: "仅多" },
                { value: "SHORT_ONLY", label: "仅空" },
              ]}
              onChange={(val) => setDirInput(val)}
              ariaLabel="方向过滤"
            />
          </div>
        )}
        {leverageModeInput === "FIXED" && (
          <div className="col-span-2 space-y-1">
            <label className="text-[11px] text-gray-500">方向</label>
            <GlassSelect
              size="sm"
              value={dirInput}
              options={[
                { value: "", label: "全局默认" },
                { value: "BOTH", label: "双向" },
                { value: "LONG_ONLY", label: "仅多" },
                { value: "SHORT_ONLY", label: "仅空" },
              ]}
              onChange={(val) => setDirInput(val)}
              ariaLabel="方向过滤"
            />
          </div>
        )}
        <div className="space-y-1">
          <label className="text-[11px] text-gray-500">本地止盈 (%)</label>
          <input
            type="number"
            step="0.5"
            placeholder="关闭"
            value={tpInput}
            onChange={(e) => setTpInput(e.target.value)}
            className="w-full h-8 px-2 rounded-lg border border-surface-border bg-surface font-mono"
          />
        </div>
        <div className="space-y-1">
          <label className="text-[11px] text-gray-500">本地止损 (%)</label>
          <input
            type="number"
            step="0.5"
            placeholder="关闭"
            value={slInput}
            onChange={(e) => setSlInput(e.target.value)}
            className="w-full h-8 px-2 rounded-lg border border-surface-border bg-surface font-mono"
          />
        </div>
        <div className="col-span-2 space-y-1">
          <label className="text-[11px] text-gray-500">白名单币种</label>
          <input
            type="text"
            placeholder="留空不限，如 BTCUSDT, ETHUSDT"
            value={whitelistInput}
            onChange={(e) => setWhitelistInput(e.target.value)}
            className="w-full h-8 px-2 rounded-lg border border-surface-border bg-surface font-mono"
          />
        </div>
        <div className="space-y-1">
          <label className="text-[11px] text-gray-500">跟单总止损 (U)</label>
          <input
            type="number"
            step="10"
            placeholder="关闭"
            value={traderStopLossUsdInput}
            onChange={(e) => setTraderStopLossUsdInput(e.target.value)}
            className="w-full h-8 px-2 rounded-lg border border-surface-border bg-surface font-mono"
          />
        </div>
        <div className="col-span-2 space-y-1">
          <label className="text-[11px] text-gray-500">黑名单币种</label>
          <input
            type="text"
            placeholder="如 DOGEUSDT"
            value={blacklistInput}
            onChange={(e) => setBlacklistInput(e.target.value)}
            className="w-full h-8 px-2 rounded-lg border border-surface-border bg-surface font-mono"
          />
        </div>
      </div>

      {sizingModeInput !== "" && (
        <div className="px-2.5 py-2 rounded-lg bg-surface-subtle border border-surface-border font-mono text-[11px] text-gray-700 dark:text-gray-200">
          {formatSizingPreview({
            sizingMode: sizingModeInput,
            copyRatio: copyRatioInput,
            fixedNotionalUsd: fixedNotionalInput,
            notionalMultiplier: multInput,
            investAmountUsd: investAmountInput,
            smartScale: smartScaleInput,
            traderEquityUsd: refEquityInput || selectedTrader?.detected_equity_usd,
            maxOrderNotionalUsd: maxNotionalInput,
            belowMinAction: belowMinInput,
          })}
        </div>
      )}

      <div className="flex items-center justify-between pt-1">
        <div className="flex items-center gap-2">
          <span className="text-gray-700 dark:text-gray-200 font-medium">反向跟单</span>
          <MachinedToggle
            size="sm"
            tone="amber"
            checked={reverseCopy}
            onChange={() => setReverseCopy((v) => !v)}
            ariaLabel="反向跟单"
          />
        </div>
        <div className="flex items-center gap-1.5">
          {hasSaved && (
            <button
              type="button"
              disabled={deleteMutation.isPending}
              onClick={() => deleteMutation.mutate(selectedId)}
              className="px-3 py-1.5 rounded-lg border border-surface-border bg-surface text-gray-600 dark:text-gray-300 font-semibold"
            >
              重置
            </button>
          )}
          <button
            type="button"
            disabled={saveMutation.isPending}
            onClick={handleSave}
            className="px-3.5 py-1.5 rounded-lg bg-black dark:bg-white text-white dark:text-black font-bold disabled:opacity-50"
          >
            {saveMutation.isPending ? "保存中..." : "保存"}
          </button>
        </div>
      </div>
    </div>
  );
}
