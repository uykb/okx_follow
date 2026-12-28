import { useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { SlidersHorizontal } from "lucide-react";
import { api } from "@/lib/api";
import { PluginItem } from "@/types";
import { PLUGIN_FIELD_SCHEMAS } from "@/plugins/registry";
import { PluginSchemaForm } from "@/plugins/PluginSchemaForm";
import { BottomSheet } from "@/components/BottomSheet";
import { MachinedToggle } from "@/components/motion/MachinedToggle";
import { emitIsland } from "@/components/motion/DynamicIsland";

interface PluginsSheetProps {
  open: boolean;
  onClose: () => void;
}

const GROUP_ORDER: Array<{ key: string; label: string; match: (p: PluginItem) => boolean }> = [
  { key: "source", label: "外部信号", match: (p) => p.kind === "signal_source" },
  { key: "sentinel", label: "市场哨兵", match: (p) => p.kind === "sentinel" },
  { key: "venue", label: "多通道执行", match: (p) => p.kind === "execution_venue" },
];

export function PluginsSheet({ open, onClose }: PluginsSheetProps) {
  const queryClient = useQueryClient();
  const [editingId, setEditingId] = useState<string | null>(null);

  const { data: plugins = [], isLoading } = useQuery({
    queryKey: ["plugins"],
    queryFn: api.getPlugins,
    enabled: open,
  });

  const toggleMutation = useMutation({
    mutationFn: ({ id, enabled }: { id: string; enabled: boolean }) =>
      api.updatePlugin(id, { enabled }),
    onSuccess: (updated) => {
      queryClient.setQueryData<PluginItem[]>(["plugins"], (prev) =>
        (prev || []).map((p) => (p.id === updated.id ? updated : p))
      );
      queryClient.invalidateQueries({ queryKey: ["executionVenues"] });
      queryClient.invalidateQueries({ queryKey: ["copytradeRisk"] });
      emitIsland({ message: `${updated.name} 已更新`, tone: "success", durationMs: 1400 });
    },
    onError: (err: any) => {
      emitIsland({ message: err?.message || "操作失败", tone: "error" });
    },
  });

  const visiblePlugins = plugins.filter((p) => (p.ui_scope || "extension") === "extension");
  const enabledCount = visiblePlugins.filter((p) => p.enabled).length;

  const grouped = GROUP_ORDER.map((g) => ({
    ...g,
    items: visiblePlugins.filter(g.match),
  })).filter((g) => g.items.length > 0);

  const ungrouped = visiblePlugins.filter((p) => !GROUP_ORDER.some((g) => g.match(p)));
  if (ungrouped.length > 0) {
    grouped.push({ key: "other", label: "其他", match: () => true, items: ungrouped });
  }

  return (
    <BottomSheet
      open={open}
      onClose={onClose}
      title="扩展模块"
      subtitle={
        visiblePlugins.length > 0
          ? `已启用 ${enabledCount} / ${visiblePlugins.length} 个扩展`
          : "管理外部信号、市场哨兵与多通道执行插件"
      }
      maxWidthClass="sm:max-w-lg"
    >
      <div className="space-y-3">
        {isLoading ? (
          <div className="py-6 text-center text-xs text-gray-400">加载中...</div>
        ) : grouped.length === 0 ? (
          <div className="py-6 text-center text-xs text-gray-400">暂无可扩展模块</div>
        ) : (
          grouped.map((g) => (
            <div key={g.key} className="space-y-1.5">
              <div className="text-[11px] font-semibold text-gray-400 px-0.5">{g.label}</div>
              {g.items.map((p) => {
                const hasForm =
                  p.configurable && (PLUGIN_FIELD_SCHEMAS[p.id] || []).length > 0;
                const isEditing = editingId === p.id;
                return (
                  <div
                    key={p.id}
                    className="rounded-xl border border-surface-border bg-surface-subtle/60 px-3 py-2.5 space-y-2.5"
                  >
                    <div className="flex items-center justify-between gap-2">
                      <span className="text-xs font-semibold text-gray-900 dark:text-white truncate">
                        {p.name}
                      </span>
                      <div className="flex items-center gap-2 shrink-0">
                        {hasForm && (
                          <button
                            type="button"
                            onClick={() => setEditingId(isEditing ? null : p.id)}
                            aria-label={`配置 ${p.name}`}
                            className={`p-1.5 rounded-lg border transition-colors ${
                              isEditing
                                ? "border-black bg-black text-white dark:border-white dark:bg-white dark:text-black"
                                : "border-surface-border bg-surface text-gray-600 dark:text-gray-300 hover:bg-surface-hover"
                            }`}
                          >
                            <SlidersHorizontal className="w-3.5 h-3.5" />
                          </button>
                        )}
                        {!p.core && (
                          <MachinedToggle
                            size="sm"
                            checked={p.enabled}
                            disabled={toggleMutation.isPending}
                            onChange={() =>
                              toggleMutation.mutate({ id: p.id, enabled: !p.enabled })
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
                          onSaved={() => setEditingId(null)}
                        />
                      </div>
                    )}
                  </div>
                );
              })}
            </div>
          ))
        )}
      </div>
    </BottomSheet>
  );
}
