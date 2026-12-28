import { useEffect, useState } from "react";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import { api } from "@/lib/api";
import { Trader, TraderCopyRule } from "@/types";
import { BottomSheet } from "@/components/BottomSheet";
import { MachinedToggle } from "@/components/motion/MachinedToggle";
import { emitIsland } from "@/components/motion/DynamicIsland";
import { GlassSelect } from "@/components/motion/GlassSelect";

interface TraderRuleSheetProps {
  open: boolean;
  onClose: () => void;
  trader: Trader | null;
  rule?: TraderCopyRule | null;
}

export function TraderRuleSheet({ open, onClose, trader, rule }: TraderRuleSheetProps) {
  const queryClient = useQueryClient();
  const [isTarget, setIsTarget] = useState(false);
  const [enabled, setEnabled] = useState(false);
  const [multInput, setMultInput] = useState("");
  const [dirInput, setDirInput] = useState("");
  const [reverseCopy, setReverseCopy] = useState(false);
  const [tpInput, setTpInput] = useState("");
  const [slInput, setSlInput] = useState("");
  const [whitelistInput, setWhitelistInput] = useState("");
  const [blacklistInput, setBlacklistInput] = useState("");

  useEffect(() => {
    if (!trader) return;
    const effectiveRule = rule ?? trader.copy_rule ?? null;
    setIsTarget(Boolean(trader.is_copy_target));
    if (effectiveRule) {
      setEnabled(effectiveRule.enabled);
      setMultInput(
        effectiveRule.notional_multiplier != null ? String(effectiveRule.notional_multiplier) : ""
      );
      setDirInput(effectiveRule.direction_filter || "");
      setReverseCopy(effectiveRule.reverse_copy);
      setTpInput(
        effectiveRule.take_profit_pct != null ? String(effectiveRule.take_profit_pct) : ""
      );
      setSlInput(effectiveRule.stop_loss_pct != null ? String(effectiveRule.stop_loss_pct) : "");
      setWhitelistInput((effectiveRule.symbol_whitelist || []).join(", "));
      setBlacklistInput((effectiveRule.symbol_blacklist || []).join(", "));
    } else {
      setEnabled(false);
      setMultInput("");
      setDirInput("");
      setReverseCopy(false);
      setTpInput("");
      setSlInput("");
      setWhitelistInput("");
      setBlacklistInput("");
    }
  }, [trader, rule, open]);

  const invalidateAll = () => {
    queryClient.invalidateQueries({ queryKey: ["traderCopyRules"] });
    queryClient.invalidateQueries({ queryKey: ["traders"] });
    queryClient.invalidateQueries({ queryKey: ["copytradeStatus"] });
    queryClient.invalidateQueries({ queryKey: ["copytradeRisk"] });
  };

  const targetMutation = useMutation({
    mutationFn: ({ traderId, next }: { traderId: number; next: boolean }) =>
      api.setCopyTradeTarget(traderId, next),
    onSuccess: (res) => {
      setIsTarget(res.enabled);
      invalidateAll();
      emitIsland({
        message: res.enabled ? "已加入跟单" : "已取消跟单",
        tone: res.enabled ? "success" : "warning",
        durationMs: 1400,
      });
    },
    onError: (err: any) => {
      emitIsland({ message: err?.message || "操作失败", tone: "error" });
    },
  });

  const saveMutation = useMutation({
    mutationFn: (payload: TraderCopyRule) => api.upsertTraderCopyRule(payload.trader_id, payload),
    onSuccess: () => {
      invalidateAll();
      emitIsland({ message: "已保存", tone: "success", durationMs: 1400 });
      onClose();
    },
    onError: (err: any) => {
      emitIsland({ message: err?.message || "保存失败", tone: "error" });
    },
  });

  const deleteMutation = useMutation({
    mutationFn: (tid: number) => api.deleteTraderCopyRule(tid),
    onSuccess: () => {
      invalidateAll();
      emitIsland({ message: "已重置", tone: "warning", durationMs: 1400 });
      onClose();
    },
  });

  if (!trader) return null;

  const hasSaved = Boolean(rule ?? trader.copy_rule);
  const title = `#${trader.slot_no ?? trader.id} ${trader.nick_name || trader.unique_code.slice(-6)}`;

  const handleSave = () => {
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
      trader_id: trader.id,
      enabled,
      notional_multiplier: parseOptNum(multInput),
      direction_filter: dirInput || null,
      reverse_copy: reverseCopy,
      take_profit_pct: parseOptNum(tpInput),
      stop_loss_pct: parseOptNum(slInput),
      symbol_whitelist: parseList(whitelistInput),
      symbol_blacklist: parseList(blacklistInput),
    });
  };

  return (
    <BottomSheet open={open} onClose={onClose} title={title}>
      <div className="space-y-3 text-xs">
        <div className="flex items-center justify-between px-3 py-2.5 rounded-xl bg-surface-subtle border border-surface-border">
          <span className="font-semibold text-gray-900 dark:text-white">自动跟单</span>
          <MachinedToggle
            size="sm"
            tone="emerald"
            checked={isTarget}
            disabled={targetMutation.isPending}
            onChange={() => targetMutation.mutate({ traderId: trader.id, next: !isTarget })}
            ariaLabel="自动跟单"
          />
        </div>

        <div className="flex items-center justify-between px-3 py-2 border-t border-surface-border">
          <span className="font-semibold text-gray-800 dark:text-gray-200">独立规则</span>
          <MachinedToggle
            size="sm"
            checked={enabled}
            onChange={() => setEnabled((v) => !v)}
            ariaLabel="独立规则"
          />
        </div>

        <div className="grid grid-cols-2 gap-2">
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

        <div className="flex items-center justify-between pt-2 border-t border-surface-border">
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
                onClick={() => deleteMutation.mutate(trader.id)}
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
    </BottomSheet>
  );
}
