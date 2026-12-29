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
  isOwner?: boolean;
}

const GROUP_ORDER: Array<{ key: string; label: string; match: (p: PluginItem) => boolean }> = [
  { key: "source", label: "外部信号", match: (p) => p.kind === "signal_source" },
  { key: "sentinel", label: "市场哨兵", match: (p) => p.kind === "sentinel" },
  { key: "venue", label: "多通道执行", match: (p) => p.kind === "execution_venue" },
];

export function PluginsSheet({ open, onClose, isOwner = false }: PluginsSheetProps) {
  const queryClient = useQueryClient();
  const [editingId, setEditingId] = useState<string | null>(null);

  const { data: myPlugins = [], isLoading: loadingMy } = useQuery({
    queryKey: ["myPlugins"],
    queryFn: api.getMyPlugins,
    enabled: open,
  });

  const { data: platformPlugins = [], isLoading: loadingPlatform } = useQuery({
    queryKey: ["platformPlugins"],
    queryFn: api.getPlatformPlugins,
    enabled: open && isOwner,
  });

  const toggleMutation = useMutation({
    mutationFn: ({
      id,
      enabled,
      scopeMode,
    }: {
      id: string;
      enabled: boolean;
      scopeMode: "user" | "platform";
    }) =>
      scopeMode === "platform"
        ? api.updatePlatformPlugin(id, { enabled })
        : api.updateMyPlugin(id, { enabled }),
    onSuccess: (updated, vars) => {
      const qk = vars.scopeMode === "platform" ? ["platformPlugins"] : ["myPlugins"];
      queryClient.setQueryData<PluginItem[]>(qk, (prev) =>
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

  const isLoading = loadingMy || (isOwner && loadingPlatform);
  const visibleMyPlugins = myPlugins.filter(
    (p) => (p.ui_scope || "extension") === "extension"
  );
  const visiblePlatformPlugins = isOwner
    ? platformPlugins.filter((p) => (p.ui_scope || "extension") === "extension")
    : [];
  const totalCount = visibleMyPlugins.length + visiblePlatformPlugins.length;
  const enabledCount =
    visibleMyPlugins.filter((p) => p.enabled).length +
    visiblePlatformPlugins.filter((p) => p.enabled).length;

  const buildGroups = (items: PluginItem[]) => {
    const grouped = GROUP_ORDER.map((g) => ({
      ...g,
      items: items.filter(g.match),
    })).filter((g) => g.items.length > 0);
    const ungrouped = items.filter((p) => !GROUP_ORDER.some((g) => g.match(p)));
    if (ungrouped.length > 0) {
      grouped.push({ key: "other", label: "其他", match: () => true, items: ungrouped });
    }
    return grouped;
  };

  const renderPluginCard = (p: PluginItem, scopeMode: "user" | "platform") => {
    const hasForm = p.configurable && (PLUGIN_FIELD_SCHEMAS[p.id] || []).length > 0;
    const isEditing = editingId === `${scopeMode}:${p.id}`;
    return (
      <div
        key={`${scopeMode}:${p.id}`}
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
                onClick={() =>
                  setEditingId(isEditing ? null : `${scopeMode}:${p.id}`)
                }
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
                  toggleMutation.mutate({
                    id: p.id,
                    enabled: !p.enabled,
                    scopeMode,
                  })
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
              scopeMode={scopeMode}
              onSaved={() => setEditingId(null)}
            />
          </div>
        )}
      </div>
    );
  };

  return (
    <BottomSheet
      open={open}
      onClose={onClose}
      title="扩展模块"
      subtitle={totalCount > 0 ? `已启用 ${enabledCount} / ${totalCount}` : undefined}
      maxWidthClass="sm:max-w-lg"
    >
      <div className="space-y-4">
        {isLoading ? (
          <div className="py-6 text-center text-xs text-gray-400">加载中...</div>
        ) : totalCount === 0 ? (
          <div className="py-6 text-center text-xs text-gray-400">暂无可扩展模块</div>
        ) : (
          <>
            {visibleMyPlugins.length > 0 && (
              <div className="space-y-2.5">
                {isOwner && (
                  <div className="text-[11px] font-bold text-gray-500 dark:text-gray-400">
                    个人模块
                  </div>
                )}
                {buildGroups(visibleMyPlugins).map((g) => (
                  <div key={`user:${g.key}`} className="space-y-1.5">
                    <div className="text-[11px] font-semibold text-gray-400 px-0.5">
                      {g.label}
                    </div>
                    {g.items.map((p) => renderPluginCard(p, "user"))}
                  </div>
                ))}
              </div>
            )}

            {visiblePlatformPlugins.length > 0 && (
              <div className="space-y-2.5 pt-2 border-t border-surface-border">
                <div className="text-[11px] font-bold text-gray-500 dark:text-gray-400">
                  平台级模块（全局）
                </div>
                {buildGroups(visiblePlatformPlugins).map((g) => (
                  <div key={`platform:${g.key}`} className="space-y-1.5">
                    <div className="text-[11px] font-semibold text-gray-400 px-0.5">
                      {g.label}
                    </div>
                    {g.items.map((p) => renderPluginCard(p, "platform"))}
                  </div>
                ))}
              </div>
            )}
          </>
        )}
      </div>
    </BottomSheet>
  );
}
