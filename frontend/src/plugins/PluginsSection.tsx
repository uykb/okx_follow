import { useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { ChevronDown, Puzzle, SlidersHorizontal } from "lucide-react";
import { api } from "@/lib/api";
import { PluginItem } from "@/types";
import { PLUGIN_FIELD_SCHEMAS } from "@/plugins/registry";
import { MachinedToggle } from "@/components/motion/MachinedToggle";
import { emitIsland } from "@/components/motion/DynamicIsland";

interface PluginsSectionProps {
  open: boolean;
  onToggle: () => void;
}

export function PluginsSection({ open, onToggle }: PluginsSectionProps) {
  const queryClient = useQueryClient();
  const [editingId, setEditingId] = useState<string | null>(null);
  const [draft, setDraft] = useState<Record<string, any>>({});

  const { data: plugins = [], isLoading } = useQuery({
    queryKey: ["plugins"],
    queryFn: api.getPlugins,
    enabled: open,
  });

  const updateMutation = useMutation({
    mutationFn: ({
      id,
      enabled,
      config,
    }: {
      id: string;
      enabled?: boolean;
      config?: Record<string, any>;
    }) => api.updatePlugin(id, { enabled, config }),
    onSuccess: (updated) => {
      queryClient.setQueryData<PluginItem[]>(["plugins"], (prev) =>
        (prev || []).map((p) => (p.id === updated.id ? updated : p))
      );
      queryClient.invalidateQueries({ queryKey: ["riskStatus"] });
      queryClient.invalidateQueries({ queryKey: ["traders"] });
      setEditingId(null);
      emitIsland({ message: `${updated.name} 已更新`, tone: "success", durationMs: 1600 });
    },
    onError: (err: any) => {
      emitIsland({ message: err?.message || "保存失败", tone: "error" });
    },
  });

  const enabledCount = plugins.filter((p) => p.enabled).length;

  const openEditor = (p: PluginItem) => {
    if (editingId === p.id) {
      setEditingId(null);
      return;
    }
    const next: Record<string, any> = { ...(p.config || {}) };
    const fields = PLUGIN_FIELD_SCHEMAS[p.id] || [];
    for (const f of fields) {
      if (f.type === "string_list") {
        next[f.key] = Array.isArray(next[f.key]) ? next[f.key].join(", ") : "";
      }
    }
    setDraft(next);
    setEditingId(p.id);
  };

  const handleSave = (p: PluginItem) => {
    const fields = PLUGIN_FIELD_SCHEMAS[p.id] || [];
    const payload: Record<string, any> = {};
    for (const f of fields) {
      const raw = draft[f.key];
      if (f.type === "number") {
        const num = Number(raw);
        if (!Number.isFinite(num)) {
          emitIsland({ message: `${f.label} 数值无效`, tone: "error" });
          return;
        }
        payload[f.key] = num;
      } else if (f.type === "boolean") {
        payload[f.key] = Boolean(raw);
      } else if (f.type === "string") {
        payload[f.key] = String(raw ?? "").trim();
      } else if (f.type === "string_list") {
        payload[f.key] = String(raw || "")
          .split(/[,\s]+/)
          .map((s) => s.trim().toUpperCase())
          .filter(Boolean);
      } else {
        payload[f.key] = raw;
      }
    }
    updateMutation.mutate({ id: p.id, config: payload });
  };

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
          {plugins.length > 0 && (
            <span className="px-2 py-0.5 rounded-full text-[11px] font-mono bg-surface-subtle border border-surface-border text-gray-600 dark:text-gray-300">
              {enabledCount}/{plugins.length}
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
        <div className="px-4 pb-4 pt-3 border-t border-surface-border space-y-2">
          {isLoading ? (
            <div className="py-4 text-center text-xs text-gray-400">加载中...</div>
          ) : (
            plugins.map((p) => {
              const fields = PLUGIN_FIELD_SCHEMAS[p.id] || [];
              const hasForm = p.configurable && fields.length > 0;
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
                          onClick={() => openEditor(p)}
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
                      <MachinedToggle
                        size="sm"
                        checked={p.enabled}
                        disabled={updateMutation.isPending}
                        onChange={() =>
                          updateMutation.mutate({ id: p.id, enabled: !p.enabled })
                        }
                        ariaLabel={p.name}
                      />
                    </div>
                  </div>

                  {isEditing && (
                    <div className="pt-2 border-t border-surface-border space-y-2">
                      <div className="grid grid-cols-2 gap-2">
                        {fields.map((f) => (
                          <div
                            key={f.key}
                            className={
                              f.type === "string_list" || f.type === "string"
                                ? "col-span-2 space-y-1"
                                : "space-y-1"
                            }
                          >
                            <label className="text-[11px] text-gray-500 dark:text-gray-400 block">
                              {f.label}
                            </label>
                            {f.type === "select" ? (
                              <select
                                value={String(draft[f.key] ?? "")}
                                onChange={(e) =>
                                  setDraft((prev) => ({ ...prev, [f.key]: e.target.value }))
                                }
                                className="w-full h-8 px-2 rounded-lg border border-surface-border bg-surface text-xs text-gray-900 dark:text-white"
                              >
                                {(f.options || []).map((opt) => (
                                  <option key={opt.value} value={opt.value}>
                                    {opt.label}
                                  </option>
                                ))}
                              </select>
                            ) : f.type === "boolean" ? (
                              <div className="h-8 flex items-center">
                                <MachinedToggle
                                  size="sm"
                                  checked={Boolean(draft[f.key])}
                                  onChange={() =>
                                    setDraft((prev) => ({
                                      ...prev,
                                      [f.key]: !prev[f.key],
                                    }))
                                  }
                                  ariaLabel={f.label}
                                />
                              </div>
                            ) : (
                              <input
                                type={f.type === "number" ? "number" : "text"}
                                step={f.step}
                                min={f.min}
                                max={f.max}
                                value={String(draft[f.key] ?? "")}
                                onChange={(e) =>
                                  setDraft((prev) => ({ ...prev, [f.key]: e.target.value }))
                                }
                                className="w-full h-8 px-2 rounded-lg border border-surface-border bg-surface text-xs font-mono text-gray-900 dark:text-white"
                              />
                            )}
                          </div>
                        ))}
                      </div>
                      <div className="flex justify-end">
                        <button
                          type="button"
                          disabled={updateMutation.isPending}
                          onClick={() => handleSave(p)}
                          className="px-3 py-1.5 rounded-lg bg-black dark:bg-white text-white dark:text-black text-xs font-semibold disabled:opacity-50"
                        >
                          {updateMutation.isPending ? "保存中..." : "保存"}
                        </button>
                      </div>
                    </div>
                  )}
                </div>
              );
            })
          )}
        </div>
      )}
    </section>
  );
}
