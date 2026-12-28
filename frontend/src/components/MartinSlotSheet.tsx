import { useState } from "react";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import { api } from "@/lib/api";
import { BottomSheet } from "@/components/BottomSheet";
import { emitIsland } from "@/components/motion/DynamicIsland";
import { MartinSlotConfig } from "@/types";

interface MartinSlotSheetProps {
  open: boolean;
  onClose: () => void;
  onCreated: (slotId: string) => void;
}

const DEFAULT_GRID = "1.0, 1.0, 1.0, 1.1, 2.1, 2.2, 4.5, 4.8, 7.7";
const DEFAULT_ALLOC = "0.03, 0.03, 0.05, 0.05, 0.18, 0.32, 0.567, 0.578, 1.16";

export function MartinSlotSheet({ open, onClose, onCreated }: MartinSlotSheetProps) {
  const queryClient = useQueryClient();
  const [symbol, setSymbol] = useState("");
  const [baseRatioPct, setBaseRatioPct] = useState("6");
  const [minOrderVal, setMinOrderVal] = useState("6");
  const [tpPct, setTpPct] = useState("0.8");
  const [gridPctsText, setGridPctsText] = useState(DEFAULT_GRID);
  const [allocText, setAllocText] = useState(DEFAULT_ALLOC);

  const parseNums = (raw: string) =>
    raw
      .split(/[,\s，]+/)
      .map((s) => Number(s.trim()))
      .filter((n) => Number.isFinite(n) && n > 0);

  const createMutation = useMutation({
    mutationFn: (cfg: MartinSlotConfig) => api.createMartinSlot(cfg),
    onSuccess: async (created) => {
      await queryClient.invalidateQueries({ queryKey: ["martinSlots"] });
      emitIsland({ message: `已创建 ${created.symbol}`, tone: "success" });
      setSymbol("");
      onCreated(created.slot_id);
      onClose();
    },
    onError: (err: any) => {
      emitIsland({ message: err?.message || "创建失败", tone: "error" });
    },
  });

  const handleSubmit = (e: React.FormEvent) => {
    e.preventDefault();
    const sym = symbol.trim().toUpperCase();
    const grid_pcts = parseNums(gridPctsText);
    const safety_allocations = parseNums(allocText);
    if (!sym.endsWith("USDT") || sym.length < 5) {
      emitIsland({ message: "请输入 USDT 永续合约代码", tone: "error" });
      return;
    }
    if (grid_pcts.length === 0 || grid_pcts.length !== safety_allocations.length) {
      emitIsland({ message: "间距与配比层数须一致", tone: "error" });
      return;
    }
    createMutation.mutate({
      slot_id: `slot_${sym.toLowerCase()}`,
      symbol: sym,
      base_ratio: (Number(baseRatioPct) || 6) / 100,
      min_order_value: Number(minOrderVal) || 6,
      tp_multiplier: 1 + (Number(tpPct) || 0.8) / 100,
      grid_pcts,
      safety_allocations,
      entry_timeout_secs: 10,
      tp_cooldown_secs: 30,
    });
  };

  return (
    <BottomSheet open={open} onClose={onClose} title="新增马丁槽位" maxWidthClass="sm:max-w-md">
      <form onSubmit={handleSubmit} className="space-y-3 text-xs">
        <div className="grid grid-cols-2 gap-2">
          <div className="space-y-1 col-span-2">
            <label className="text-[11px] text-gray-500">合约标的</label>
            <input
              placeholder="SOLUSDT"
              value={symbol}
              onChange={(e) => setSymbol(e.target.value.toUpperCase())}
              className="w-full h-9 px-2.5 rounded-lg border border-surface-border bg-surface font-mono"
            />
          </div>
          <div className="space-y-1">
            <label className="text-[11px] text-gray-500">首仓比例 (%)</label>
            <input
              type="number"
              step="0.5"
              value={baseRatioPct}
              onChange={(e) => setBaseRatioPct(e.target.value)}
              className="w-full h-9 px-2.5 rounded-lg border border-surface-border bg-surface font-mono"
            />
          </div>
          <div className="space-y-1">
            <label className="text-[11px] text-gray-500">止盈 (%)</label>
            <input
              type="number"
              step="0.1"
              value={tpPct}
              onChange={(e) => setTpPct(e.target.value)}
              className="w-full h-9 px-2.5 rounded-lg border border-surface-border bg-surface font-mono"
            />
          </div>
          <div className="space-y-1 col-span-2">
            <label className="text-[11px] text-gray-500">单笔下限 (U)</label>
            <input
              type="number"
              step="1"
              min="5"
              value={minOrderVal}
              onChange={(e) => setMinOrderVal(e.target.value)}
              className="w-full h-9 px-2.5 rounded-lg border border-surface-border bg-surface font-mono"
            />
          </div>
          <div className="space-y-1 col-span-2">
            <label className="text-[11px] text-gray-500">网格间距 (%)</label>
            <input
              value={gridPctsText}
              onChange={(e) => setGridPctsText(e.target.value)}
              className="w-full h-9 px-2.5 rounded-lg border border-surface-border bg-surface font-mono"
            />
          </div>
          <div className="space-y-1 col-span-2">
            <label className="text-[11px] text-gray-500">资金配比</label>
            <input
              value={allocText}
              onChange={(e) => setAllocText(e.target.value)}
              className="w-full h-9 px-2.5 rounded-lg border border-surface-border bg-surface font-mono"
            />
          </div>
        </div>
        <div className="flex justify-end gap-2 pt-1">
          <button
            type="button"
            onClick={onClose}
            className="px-4 py-2 rounded-xl bg-surface-hover text-gray-700 dark:text-gray-200 font-semibold"
          >
            取消
          </button>
          <button
            type="submit"
            disabled={createMutation.isPending}
            className="px-4 py-2 rounded-xl bg-black dark:bg-white text-white dark:text-black font-bold disabled:opacity-50"
          >
            {createMutation.isPending ? "创建中..." : "创建"}
          </button>
        </div>
      </form>
    </BottomSheet>
  );
}
