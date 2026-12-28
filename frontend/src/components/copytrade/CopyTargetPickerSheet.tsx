import { useMutation, useQueryClient } from "@tanstack/react-query";
import { SlidersHorizontal } from "lucide-react";
import { api } from "@/lib/api";
import { Trader } from "@/types";
import { BottomSheet } from "@/components/BottomSheet";
import { MachinedToggle } from "@/components/motion/MachinedToggle";
import { emitIsland } from "@/components/motion/DynamicIsland";

function shortExchange(ex: string): string {
  const low = ex.toLowerCase();
  if (low === "binance_lead" || low === "binance") return "BN";
  if (low === "hyperliquid") return "HL";
  if (low === "webhook") return "WH";
  return "OKX";
}

interface CopyTargetPickerSheetProps {
  open: boolean;
  onClose: () => void;
  traders: Trader[];
  copytradeEnabled?: boolean;
  onOpenRule?: (trader: Trader) => void;
}

export function CopyTargetPickerSheet({
  open,
  onClose,
  traders,
  copytradeEnabled,
  onOpenRule,
}: CopyTargetPickerSheetProps) {
  const queryClient = useQueryClient();

  const toggleMutation = useMutation({
    mutationFn: ({ traderId, enabled }: { traderId: number; enabled: boolean }) =>
      api.setCopyTradeTarget(traderId, enabled, enabled && !copytradeEnabled ? true : undefined),
    onSuccess: (res) => {
      queryClient.invalidateQueries({ queryKey: ["traders"] });
      queryClient.invalidateQueries({ queryKey: ["copytradeStatus"] });
      queryClient.invalidateQueries({ queryKey: ["copytradeRisk"] });
      queryClient.invalidateQueries({ queryKey: ["appSnapshot"] });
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

  return (
    <BottomSheet open={open} onClose={onClose} title="选择跟单信号">
      <div className="space-y-2 max-h-[60vh] overflow-y-auto">
        {traders.length === 0 ? (
          <div className="py-6 text-center text-xs text-gray-400">暂无监控交易员</div>
        ) : (
          traders.map((t) => {
            const isTarget = Boolean(t.is_copy_target);
            const hasRule = Boolean(t.copy_rule?.enabled);
            return (
              <div
                key={t.id}
                className="flex items-center justify-between gap-2.5 px-3 py-2.5 rounded-xl border border-surface-border bg-surface-subtle/60"
              >
                <div className="flex items-center gap-2 min-w-0">
                  <span className="font-mono text-[11px] font-bold text-gray-400 shrink-0">
                    #{t.slot_no ?? t.id}
                  </span>
                  <span className="px-1.5 py-0.5 rounded text-[10px] font-mono font-semibold bg-surface border border-surface-border text-gray-600 dark:text-gray-300 shrink-0">
                    {shortExchange(t.exchange)}
                  </span>
                  <span className="text-xs font-semibold text-gray-900 dark:text-white truncate">
                    {t.nick_name || t.unique_code.slice(-6)}
                  </span>
                </div>
                <div className="flex items-center gap-2 shrink-0">
                  {isTarget && onOpenRule && (
                    <button
                      type="button"
                      aria-label="规则"
                      onClick={() => onOpenRule(t)}
                      className={`relative p-1.5 rounded-lg border transition-colors ${
                        hasRule
                          ? "border-[#a3e9cb] bg-[#eafaf3] text-[#008a52] dark:border-[#00c076]/40 dark:bg-[#00c076]/15 dark:text-[#00c076]"
                          : "border-surface-border bg-surface text-gray-500 dark:text-gray-300 hover:bg-surface-hover"
                      }`}
                    >
                      <SlidersHorizontal className="w-3.5 h-3.5" />
                    </button>
                  )}
                  <MachinedToggle
                    size="sm"
                    tone="emerald"
                    checked={isTarget}
                    disabled={toggleMutation.isPending}
                    onChange={() =>
                      toggleMutation.mutate({ traderId: t.id, enabled: !isTarget })
                    }
                    ariaLabel={t.nick_name || t.unique_code}
                  />
                </div>
              </div>
            );
          })
        )}
      </div>
    </BottomSheet>
  );
}
