import { useEffect, useState } from "react";
import { useMutation } from "@tanstack/react-query";
import { api } from "@/lib/api";
import { BottomSheet } from "@/components/BottomSheet";
import { emitIsland } from "@/components/motion/DynamicIsland";
import { GlassSelect } from "@/components/motion/GlassSelect";
import { MartinBacktestResult, MartinSlotConfig } from "@/types";

interface MartinBacktestSheetProps {
  open: boolean;
  onClose: () => void;
  defaultSymbol: string;
  defaultConfig?: MartinSlotConfig;
}

function EquitySparkline({ points }: { points: { time: number; equity: number }[] }) {
  if (points.length < 2) return null;
  const w = 320;
  const h = 84;
  const vals = points.map((p) => p.equity);
  const min = Math.min(...vals);
  const max = Math.max(...vals);
  const span = max - min || 1;
  const d = points
    .map((p, i) => {
      const x = (i / (points.length - 1)) * w;
      const y = h - 6 - ((p.equity - min) / span) * (h - 12);
      return `${i === 0 ? "M" : "L"}${x.toFixed(1)},${y.toFixed(1)}`;
    })
    .join(" ");
  const up = points[points.length - 1].equity >= points[0].equity;
  return (
    <svg viewBox={`0 0 ${w} ${h}`} className="w-full h-24 rounded-xl bg-surface-subtle border border-surface-border">
      <path
        d={d}
        fill="none"
        stroke={up ? "#00c076" : "#f6465d"}
        strokeWidth="2"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
    </svg>
  );
}

export function MartinBacktestSheet({
  open,
  onClose,
  defaultSymbol,
  defaultConfig,
}: MartinBacktestSheetProps) {
  const [symbol, setSymbol] = useState(defaultSymbol);
  const [interval, setInterval] = useState("15m");
  const [limit, setLimit] = useState("500");
  const [initialBalance, setInitialBalance] = useState("1000");
  const [leverage, setLeverage] = useState("10");
  const [result, setResult] = useState<MartinBacktestResult | null>(null);

  useEffect(() => {
    if (open) {
      setSymbol(defaultSymbol);
      setResult(null);
    }
  }, [open, defaultSymbol]);

  const runMutation = useMutation({
    mutationFn: () =>
      api.runMartinBacktest({
        symbol: symbol.trim().toUpperCase(),
        interval,
        limit: Math.max(50, Math.min(1000, Number(limit) || 500)),
        initial_balance: Math.max(10, Number(initialBalance) || 1000),
        leverage: Math.max(1, Math.min(125, Number(leverage) || 10)),
        base_ratio: defaultConfig?.base_ratio,
        min_order_value: defaultConfig?.min_order_value,
        tp_multiplier: defaultConfig?.tp_multiplier,
        grid_pcts: defaultConfig?.grid_pcts,
        safety_allocations: defaultConfig?.safety_allocations,
      }),
    onSuccess: (res) => {
      setResult(res);
    },
    onError: (err: any) => {
      emitIsland({ message: err?.message || "回测失败", tone: "error" });
    },
  });

  return (
    <BottomSheet open={open} onClose={onClose} title="马丁回测" maxWidthClass="sm:max-w-md">
      <div className="space-y-3 text-xs">
        <div className="grid grid-cols-2 gap-2">
          <div className="space-y-1">
            <label className="text-[11px] text-gray-500">标的</label>
            <input
              value={symbol}
              onChange={(e) => setSymbol(e.target.value.toUpperCase())}
              className="w-full h-9 px-2.5 rounded-lg border border-surface-border bg-surface font-mono"
            />
          </div>
          <div className="space-y-1">
            <label className="text-[11px] text-gray-500">周期</label>
            <GlassSelect
              size="sm"
              triggerClassName="h-9 font-mono"
              value={interval}
              options={["5m", "15m", "30m", "1h", "4h"].map((iv) => ({
                value: iv,
                label: iv,
              }))}
              onChange={(val) => setInterval(val)}
              ariaLabel="选择回测周期"
            />
          </div>
          <div className="space-y-1">
            <label className="text-[11px] text-gray-500">K 线数</label>
            <input
              type="number"
              min={50}
              max={1000}
              value={limit}
              onChange={(e) => setLimit(e.target.value)}
              className="w-full h-9 px-2.5 rounded-lg border border-surface-border bg-surface font-mono"
            />
          </div>
          <div className="space-y-1">
            <label className="text-[11px] text-gray-500">本金 (U)</label>
            <input
              type="number"
              min={10}
              value={initialBalance}
              onChange={(e) => setInitialBalance(e.target.value)}
              className="w-full h-9 px-2.5 rounded-lg border border-surface-border bg-surface font-mono"
            />
          </div>
          <div className="space-y-1 col-span-2">
            <label className="text-[11px] text-gray-500">杠杆</label>
            <input
              type="number"
              min={1}
              max={125}
              value={leverage}
              onChange={(e) => setLeverage(e.target.value)}
              className="w-full h-9 px-2.5 rounded-lg border border-surface-border bg-surface font-mono"
            />
          </div>
        </div>

        <button
          type="button"
          disabled={runMutation.isPending}
          onClick={() => runMutation.mutate()}
          className="w-full py-2.5 rounded-xl bg-black dark:bg-white text-white dark:text-black font-bold disabled:opacity-50"
        >
          {runMutation.isPending ? "计算中..." : "开始回测"}
        </button>

        {result && (
          <div className="space-y-2.5 pt-2 border-t border-surface-border">
            <EquitySparkline points={result.equity_curve} />
            <div className="grid grid-cols-3 gap-2 font-mono">
              <div className="p-2 rounded-lg bg-surface-subtle border border-surface-border">
                <span className="text-[10px] text-gray-400 block font-sans">净收益</span>
                <span
                  className={`font-bold ${
                    result.net_pnl >= 0 ? "text-[#008a52] dark:text-[#00c076]" : "text-[#f6465d]"
                  }`}
                >
                  {result.net_pnl >= 0 ? "+" : ""}
                  {result.net_pnl.toFixed(2)}U
                </span>
              </div>
              <div className="p-2 rounded-lg bg-surface-subtle border border-surface-border">
                <span className="text-[10px] text-gray-400 block font-sans">收益率</span>
                <span className="font-bold">{result.return_pct.toFixed(2)}%</span>
              </div>
              <div className="p-2 rounded-lg bg-surface-subtle border border-surface-border">
                <span className="text-[10px] text-gray-400 block font-sans">最大回撤</span>
                <span className="font-bold text-[#f6465d]">
                  {result.max_drawdown_pct.toFixed(2)}%
                </span>
              </div>
              <div className="p-2 rounded-lg bg-surface-subtle border border-surface-border">
                <span className="text-[10px] text-gray-400 block font-sans">周期数</span>
                <span className="font-bold">{result.completed_cycles}</span>
              </div>
              <div className="p-2 rounded-lg bg-surface-subtle border border-surface-border">
                <span className="text-[10px] text-gray-400 block font-sans">最深补仓</span>
                <span className="font-bold">L{result.max_grid_level_reached}</span>
              </div>
              <div className="p-2 rounded-lg bg-surface-subtle border border-surface-border">
                <span className="text-[10px] text-gray-400 block font-sans">强平</span>
                <span className={`font-bold ${result.liquidated ? "text-[#f6465d]" : ""}`}>
                  {result.liquidated ? "是" : "否"}
                </span>
              </div>
            </div>
          </div>
        )}
      </div>
    </BottomSheet>
  );
}
