import { useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { RotateCcw, SlidersHorizontal } from "lucide-react";
import { api } from "@/lib/api";
import { PluginItem, RiskStatus } from "@/types";
import { BottomSheet } from "@/components/BottomSheet";
import { PluginSchemaForm } from "@/plugins/PluginSchemaForm";
import { MachinedToggle } from "@/components/motion/MachinedToggle";
import { emitIsland } from "@/components/motion/DynamicIsland";

interface CopyRiskSheetProps {
  open: boolean;
  onClose: () => void;
  riskStatus?: RiskStatus;
  onResetCircuit?: () => void;
}

export function CopyRiskSheet({
  open,
  onClose,
  riskStatus,
  onResetCircuit,
}: CopyRiskSheetProps) {
  const queryClient = useQueryClient();
  const [editingId, setEditingId] = useState<string | null>(null);

  const { data: plugins = [], isLoading } = useQuery({
    queryKey: ["myPlugins"],
    queryFn: api.getMyPlugins,
    enabled: open,
  });

  const toggleMutation = useMutation({
    mutationFn: ({ id, enabled }: { id: string; enabled: boolean }) =>
      api.updateMyPlugin(id, { enabled }),
    onSuccess: (updated) => {
      queryClient.setQueryData<PluginItem[]>(["myPlugins"], (prev) =>
        (prev || []).map((p) => (p.id === updated.id ? updated : p))
      );
      queryClient.invalidateQueries({ queryKey: ["copytradeRisk"] });
      emitIsland({ message: `${updated.name} 已更新`, tone: "success", durationMs: 1400 });
    },
    onError: (err: any) => {
      emitIsland({ message: err?.message || "操作失败", tone: "error" });
    },
  });

  const riskPlugins = plugins.filter((p) => p.ui_scope === "copytrade_risk");

  return (
    <BottomSheet open={open} onClose={onClose} title="三维风控">
      <div className="space-y-3 text-xs">
        {riskStatus && (
          <div className="grid grid-cols-2 gap-2">
            <div className="rounded-xl border border-surface-border bg-surface-subtle px-3 py-2">
              <span className="text-[11px] text-gray-400 block">当前敞口</span>
              <span className="font-mono font-bold text-sm text-gray-900 dark:text-white">
                {parseFloat(riskStatus.total_exposure_usd || "0").toFixed(1)} U
              </span>
            </div>
            <div className="rounded-xl border border-surface-border bg-surface-subtle px-3 py-2">
              <span className="text-[11px] text-gray-400 block">今日亏损</span>
              <span className="font-mono font-bold text-sm text-gray-900 dark:text-white">
                {parseFloat(riskStatus.today_realized_loss_usd || "0").toFixed(2)} U
              </span>
            </div>
          </div>
        )}

        {riskStatus?.circuit_broken && onResetCircuit && (
          <div className="flex items-center justify-between gap-2 px-3 py-2 rounded-xl bg-[#fef1f2] border border-[#fed4d8] dark:bg-[#f6465d]/15 dark:border-[#f6465d]/30">
            <span className="text-[#e11d48] dark:text-[#f6465d] font-semibold truncate">
              {riskStatus.circuit_reason || "已触发熔断"}
            </span>
            <button
              type="button"
              onClick={() => {
                onClose();
                onResetCircuit();
              }}
              className="inline-flex items-center gap-1 px-2.5 py-1 rounded-lg bg-[#e11d48] text-white font-semibold shrink-0"
            >
              <RotateCcw className="w-3 h-3" />
              <span>复位</span>
            </button>
          </div>
        )}

        {isLoading ? (
          <div className="py-4 text-center text-gray-400">加载中...</div>
        ) : (
          <div className="space-y-2">
            {riskPlugins.map((p) => {
              const isEditing = editingId === p.id;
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
                      <button
                        type="button"
                        aria-label={`配置 ${p.name}`}
                        onClick={() => setEditingId(isEditing ? null : p.id)}
                        className={`p-1.5 rounded-lg border transition-colors ${
                          isEditing
                            ? "border-black bg-black text-white dark:border-white dark:bg-white dark:text-black"
                            : "border-surface-border bg-surface text-gray-600 dark:text-gray-300"
                        }`}
                      >
                        <SlidersHorizontal className="w-3.5 h-3.5" />
                      </button>
                      <MachinedToggle
                        size="sm"
                        checked={p.enabled}
                        disabled={toggleMutation.isPending}
                        onChange={() =>
                          toggleMutation.mutate({ id: p.id, enabled: !p.enabled })
                        }
                        ariaLabel={p.name}
                      />
                    </div>
                  </div>
                  {isEditing && (
                    <div className="pt-2 border-t border-surface-border">
                      <PluginSchemaForm plugin={p} onSaved={() => setEditingId(null)} />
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
