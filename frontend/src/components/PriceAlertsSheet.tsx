import { useEffect, useState } from "react";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import { Trash2 } from "lucide-react";
import { api } from "@/lib/api";
import { PriceAlertItem } from "@/types";
import { BottomSheet } from "@/components/BottomSheet";
import { emitIsland } from "@/components/motion/DynamicIsland";

interface PriceAlertsSheetProps {
  open: boolean;
  onClose: () => void;
  symbol: string;
  currentPrice?: number | null;
  alerts: PriceAlertItem[];
}

export function PriceAlertsSheet({
  open,
  onClose,
  symbol,
  currentPrice,
  alerts,
}: PriceAlertsSheetProps) {
  const qc = useQueryClient();
  const [condition, setCondition] = useState<"ABOVE" | "BELOW">("ABOVE");
  const [targetPrice, setTargetPrice] = useState("");
  const [note, setNote] = useState("");

  useEffect(() => {
    if (open && currentPrice && currentPrice > 0) {
      setTargetPrice(String(Number(currentPrice.toPrecision(6))));
    } else if (open) {
      setTargetPrice("");
    }
  }, [open, symbol, currentPrice]);

  const createMutation = useMutation({
    mutationFn: () =>
      api.createPriceAlert({
        symbol,
        condition,
        target_price: targetPrice.trim(),
        note: note.trim(),
      }),
    onSuccess: () => {
      setNote("");
      void qc.invalidateQueries({ queryKey: ["priceAlerts"] });
      emitIsland({ message: "已添加价格警报", tone: "success", durationMs: 1600 });
    },
    onError: (err: Error) => {
      emitIsland({ message: err.message || "添加失败", tone: "error" });
    },
  });

  const deleteMutation = useMutation({
    mutationFn: (id: number) => api.deletePriceAlert(id),
    onSuccess: () => {
      void qc.invalidateQueries({ queryKey: ["priceAlerts"] });
    },
  });

  const handleAdd = () => {
    const num = Number(targetPrice);
    if (!Number.isFinite(num) || num <= 0) {
      emitIsland({ message: "价格无效", tone: "error" });
      return;
    }
    createMutation.mutate();
  };

  return (
    <BottomSheet open={open} onClose={onClose} title={`价格警报 · ${symbol}`}>
      <div className="space-y-3">
        <div className="grid grid-cols-2 gap-2">
          {(["ABOVE", "BELOW"] as const).map((c) => (
            <button
              key={c}
              type="button"
              onClick={() => setCondition(c)}
              className={`py-2 rounded-xl text-xs font-bold border transition-colors ${
                condition === c
                  ? c === "ABOVE"
                    ? "bg-[#eafaf3] text-[#008a52] border-[#a3e9cb] dark:bg-[#00c076]/15 dark:text-[#00c076] dark:border-[#00c076]/30"
                    : "bg-[#fef1f2] text-[#f6465d] border-[#fed4d8] dark:bg-[#f6465d]/15 dark:text-[#f6465d] dark:border-[#f6465d]/30"
                  : "bg-surface-subtle text-gray-600 dark:text-gray-300 border-surface-border"
              }`}
            >
              {c === "ABOVE" ? "上穿 ↑" : "下破 ↓"}
            </button>
          ))}
        </div>

        <div className="flex items-center gap-2">
          <input
            type="number"
            inputMode="decimal"
            step="any"
            value={targetPrice}
            onChange={(e) => setTargetPrice(e.target.value)}
            placeholder="目标价格"
            className="flex-1 px-3 py-2 rounded-xl border border-surface-border bg-surface-subtle text-xs font-mono text-gray-900 dark:text-white focus:outline-none"
          />
          <input
            type="text"
            value={note}
            onChange={(e) => setNote(e.target.value)}
            placeholder="备注"
            className="w-28 px-3 py-2 rounded-xl border border-surface-border bg-surface-subtle text-xs text-gray-900 dark:text-white focus:outline-none"
          />
          <button
            type="button"
            disabled={createMutation.isPending}
            onClick={handleAdd}
            className="px-4 py-2 rounded-xl bg-black hover:bg-neutral-800 dark:bg-white dark:hover:bg-gray-200 text-white dark:text-black text-xs font-bold shrink-0 disabled:opacity-50"
          >
            添加
          </button>
        </div>

        {alerts.length > 0 && (
          <div className="divide-y divide-surface-border rounded-xl border border-surface-border overflow-hidden">
            {alerts.map((a) => {
              const isAbove = a.condition === "ABOVE";
              return (
                <div
                  key={a.id}
                  className="px-3 py-2 flex items-center justify-between gap-2 bg-surface text-xs"
                >
                  <div className="flex items-center gap-2 min-w-0">
                    <span
                      className={`font-mono font-bold ${
                        isAbove
                          ? "text-[#008a52] dark:text-[#00c076]"
                          : "text-[#f6465d]"
                      }`}
                    >
                      {isAbove ? "↑" : "↓"} {a.target_price}
                    </span>
                    {a.note && (
                      <span className="text-[11px] text-gray-400 truncate">
                        {a.note}
                      </span>
                    )}
                  </div>
                  <button
                    type="button"
                    disabled={deleteMutation.isPending}
                    onClick={() => deleteMutation.mutate(a.id)}
                    aria-label="删除警报"
                    className="p-1.5 rounded-lg text-gray-400 hover:text-[#f6465d] hover:bg-surface-hover transition-colors"
                  >
                    <Trash2 className="w-3.5 h-3.5" />
                  </button>
                </div>
              );
            })}
          </div>
        )}
      </div>
    </BottomSheet>
  );
}
