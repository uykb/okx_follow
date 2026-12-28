import { useEffect, useState } from "react";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import { Trash2 } from "lucide-react";
import { api } from "@/lib/api";
import { BottomSheet } from "@/components/BottomSheet";
import { emitIsland } from "@/components/motion/DynamicIsland";
import { MartinSlotConfig, MartinSlotSummary } from "@/types";

interface MartinSlotSheetProps {
  open: boolean;
  onClose: () => void;
  onCreated: (slotId: string) => void;
  editingSlot?: MartinSlotSummary | null;
  canDelete?: boolean;
  onDeleted?: (slotId: string) => void;
}

const DEFAULT_GRID = "1.0, 1.0, 1.0, 1.1, 2.1, 2.2, 4.5, 4.8, 7.7";
const DEFAULT_ALLOC = "0.03, 0.03, 0.05, 0.05, 0.18, 0.32, 0.567, 0.578, 1.16";

export function MartinSlotSheet({
  open,
  onClose,
  onCreated,
  editingSlot,
  canDelete = false,
  onDeleted,
}: MartinSlotSheetProps) {
  const queryClient = useQueryClient();
  const [symbol, setSymbol] = useState("");
  const [baseRatioPct, setBaseRatioPct] = useState("6");
  const [minOrderVal, setMinOrderVal] = useState("6");
  const [tpPct, setTpPct] = useState("0.8");
  const [gridPctsText, setGridPctsText] = useState(DEFAULT_GRID);
  const [allocText, setAllocText] = useState(DEFAULT_ALLOC);

  useEffect(() => {
    if (!open) return;
    if (editingSlot) {
      const cfg = editingSlot.config;
      setSymbol(cfg.symbol || editingSlot.symbol);
      setBaseRatioPct(String(Number(((cfg.base_ratio ?? 0.06) * 100).toFixed(2))));
      setMinOrderVal(String(cfg.min_order_value ?? 6));
      setTpPct(String(Number((((cfg.tp_multiplier ?? 1.008) - 1) * 100).toFixed(2))));
      setGridPctsText((cfg.grid_pcts || []).join(", ") || DEFAULT_GRID);
      setAllocText((cfg.safety_allocations || []).join(", ") || DEFAULT_ALLOC);
    } else {
      setSymbol("");
      setBaseRatioPct("6");
      setMinOrderVal("6");
      setTpPct("0.8");
      setGridPctsText(DEFAULT_GRID);
      setAllocText(DEFAULT_ALLOC);
    }
  }, [open, editingSlot]);

  const parseNums = (raw: string) =>
    raw
      .split(/[,\s，]+/)
      .map((s) => Number(s.trim()))
      .filter((n) => Number.isFinite(n) && n > 0);

  const saveMutation = useMutation({
    mutationFn: (cfg: MartinSlotConfig) =>
      editingSlot
        ? api.updateMartinSlot(editingSlot.slot_id, cfg)
        : api.createMartinSlot(cfg),
    onSuccess: async (saved) => {
      await queryClient.invalidateQueries({ queryKey: ["martinSlots"] });
      await queryClient.invalidateQueries({ queryKey: ["martinState"] });
      emitIsland({
        message: editingSlot ? `已更新 ${saved.symbol}` : `已创建 ${saved.symbol}`,
        tone: "success",
      });
      if (!editingSlot) {
        onCreated(saved.slot_id);
      }
      onClose();
    },
    onError: (err: any) => {
      emitIsland({ message: err?.message || "保存失败", tone: "error" });
    },
  });

  const deleteMutation = useMutation({
    mutationFn: (slotId: string) => api.deleteMartinSlot(slotId),
    onSuccess: async (res) => {
      await queryClient.invalidateQueries({ queryKey: ["martinSlots"] });
      await queryClient.invalidateQueries({ queryKey: ["martinState"] });
      emitIsland({ message: "已删除槽位", tone: "warning" });
      onDeleted?.(res.slot_id);
      onClose();
    },
    onError: (err: any) => {
      emitIsland({ message: err?.message || "删除失败", tone: "error" });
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
    saveMutation.mutate({
      slot_id: editingSlot ? editingSlot.slot_id : `slot_${sym.toLowerCase()}`,
      symbol: sym,
      base_ratio: (Number(baseRatioPct) || 6) / 100,
      min_order_value: Number(minOrderVal) || 6,
      tp_multiplier: 1 + (Number(tpPct) || 0.8) / 100,
      grid_pcts,
      safety_allocations,
      entry_timeout_secs: editingSlot?.config.entry_timeout_secs ?? 10,
      tp_cooldown_secs: editingSlot?.config.tp_cooldown_secs ?? 30,
    });
  };

  return (
    <BottomSheet
      open={open}
      onClose={onClose}
      title={editingSlot ? `编辑槽位 · ${editingSlot.symbol}` : "新增马丁槽位"}
      maxWidthClass="sm:max-w-md"
    >
      <form onSubmit={handleSubmit} className="space-y-3 text-xs">
        <div className="grid grid-cols-2 gap-2">
          <div className="space-y-1 col-span-2">
            <label className="text-[11px] text-gray-500">合约标的</label>
            <input
              placeholder="SOLUSDT"
              value={symbol}
              disabled={Boolean(editingSlot)}
              onChange={(e) => setSymbol(e.target.value.toUpperCase())}
              className="w-full h-9 px-2.5 rounded-lg border border-surface-border bg-surface font-mono disabled:opacity-60"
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
        <div className="flex items-center justify-between gap-2 pt-1">
          <div>
            {editingSlot && canDelete && editingSlot.slot_id !== "default" && (
              <button
                type="button"
                disabled={deleteMutation.isPending}
                onClick={() => deleteMutation.mutate(editingSlot.slot_id)}
                className="inline-flex items-center gap-1 px-3 py-2 rounded-xl bg-red-50 dark:bg-[#f6465d]/15 text-[#e11d48] dark:text-[#f6465d] font-semibold disabled:opacity-50"
              >
                <Trash2 className="w-3.5 h-3.5" />
                <span>删除</span>
              </button>
            )}
          </div>
          <div className="flex items-center gap-2">
            <button
              type="button"
              onClick={onClose}
              className="px-4 py-2 rounded-xl bg-surface-hover text-gray-700 dark:text-gray-200 font-semibold"
            >
              取消
            </button>
            <button
              type="submit"
              disabled={saveMutation.isPending}
              className="px-4 py-2 rounded-xl bg-black dark:bg-white text-white dark:text-black font-bold disabled:opacity-50"
            >
              {saveMutation.isPending ? "保存中..." : editingSlot ? "保存" : "创建"}
            </button>
          </div>
        </div>
      </form>
    </BottomSheet>
  );
}
