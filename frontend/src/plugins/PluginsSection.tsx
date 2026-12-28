import { useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { ChevronDown, Puzzle, SlidersHorizontal } from "lucide-react";
import { api } from "@/lib/api";
import { PluginItem } from "@/types";
import { PLUGIN_FIELD_SCHEMAS } from "@/plugins/registry";
import { PluginSchemaForm } from "@/plugins/PluginSchemaForm";
import { MachinedToggle } from "@/components/motion/MachinedToggle";
import { emitIsland } from "@/components/motion/DynamicIsland";

interface PluginsSectionProps {
  open: boolean;
  onToggle: () => void;
}

const GROUP_ORDER: Array<{ key: string; label: string; match: (p: PluginItem) => boolean }> = [
  { key: "source", label: "外部信号", match: (p) => p.kind === "signal_source" },
  { key: "sentinel", label: "市场哨兵", match: (p) => p.kind === "sentinel" },
  { key: "venue", label: "多通道执行", match: (p) => p.kind === "execution_venue" },
];

export function PluginsSection({ open, onToggle }: PluginsSectionProps) {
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

  const ungrouped = visiblePlugins.filter(
    (p) => !GROUP_ORDER.some((g) => g.match(p))
  );
  if (ungrouped.length > 0) {
    grouped.push({ key: "other", label: "其他", match: () => true, items: ungrouped });
  }

  return (
    <section className="bg-surface rounded-2xl border border-surface-border shadow-sm overflow-hidden">
      <button
        type="button"
        aria-expanded={open}
        onClick={onToggle}
        className="w-full min-h-[52px] px-4 py-3 flex items-center justify-between gap-2.5 text-left hover:bg-surface-hover/50 active:bg-surface-hover transition-colors"
      >
        <div className="flex items-center gap-2.5 min-w-0">
          <span className="text-gray-700 dark:text-gray-300 shrink-0">
            <Puzzle className="w-4 h-4" />
          </span>
          <h2 className="text-sm font-bold text-gray-900 dark:text-white truncate">扩展模块</h2>
        </div>
        <div className="flex items-center gap-2 shrink-0">
          {visiblePlugins.length > 0 && (
            <span className="px-2 py-0.5 rounded-full text-[11px] font-mono bg-surface-subtle border border-surface-border text-gray-600 dark:text-gray-300">
              {enabledCount}/{visiblePlugins.length}
            </span>
          )}
          <ChevronDown
            className={`w-4 h-4 text-gray-400 transition-transform duration-200 ${
              open ? "rotate-180" : ""
            }`}
          />
        </div>
      </button>

      {open && (
        <div className="px-4 pb-4 pt-3 border-t border-surface-border space-y-3">
          {isLoading ? (
            <div className="py-4 text-center text-xs text-gray-400">加载中...</div>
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
      )}
    </section>
  );
}
