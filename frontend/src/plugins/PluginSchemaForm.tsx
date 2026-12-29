import { useEffect, useState } from "react";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import { api, buildApiUrl } from "@/lib/api";
import { PluginItem } from "@/types";
import { PLUGIN_FIELD_SCHEMAS } from "@/plugins/registry";
import { MachinedToggle } from "@/components/motion/MachinedToggle";
import { CopyActionButton } from "@/components/motion/CopyActionButton";
import { emitIsland } from "@/components/motion/DynamicIsland";
import { GlassSelect } from "@/components/motion/GlassSelect";

interface PluginSchemaFormProps {
  plugin: PluginItem;
  showToggle?: boolean;
  scopeMode?: "user" | "platform";
  onSaved?: () => void;
}

export function PluginSchemaForm({
  plugin,
  showToggle = false,
  scopeMode = "user",
  onSaved,
}: PluginSchemaFormProps) {
  const queryClient = useQueryClient();
  const fields = PLUGIN_FIELD_SCHEMAS[plugin.id] || [];

  const buildDraft = (p: PluginItem) => {
    const next: Record<string, any> = { ...(p.config || {}) };
    for (const f of PLUGIN_FIELD_SCHEMAS[p.id] || []) {
      if (f.type === "string_list") {
        next[f.key] = Array.isArray(next[f.key]) ? next[f.key].join(", ") : "";
      }
    }
    return next;
  };

  const [draft, setDraft] = useState<Record<string, any>>(() => buildDraft(plugin));

  useEffect(() => {
    setDraft(buildDraft(plugin));
  }, [plugin]);

  const updateMutation = useMutation({
    mutationFn: ({ enabled, config }: { enabled?: boolean; config?: Record<string, any> }) =>
      scopeMode === "platform"
        ? api.updatePlatformPlugin(plugin.id, { enabled, config })
        : api.updateMyPlugin(plugin.id, { enabled, config }),
    onSuccess: (updated) => {
      const qk = scopeMode === "platform" ? ["platformPlugins"] : ["myPlugins"];
      queryClient.setQueryData<PluginItem[]>(qk, (prev) =>
        (prev || []).map((p) => (p.id === updated.id ? updated : p))
      );
      queryClient.invalidateQueries({ queryKey: ["copytradeRisk"] });
      queryClient.invalidateQueries({ queryKey: ["executionVenues"] });
      queryClient.invalidateQueries({ queryKey: ["traders"] });
      emitIsland({ message: `${updated.name} 已保存`, tone: "success", durationMs: 1400 });
      onSaved?.();
    },
    onError: (err: any) => {
      emitIsland({ message: err?.message || "保存失败", tone: "error" });
    },
  });

  const handleSave = () => {
    const payload: Record<string, any> = {};
    for (const f of fields) {
      const raw = draft[f.key];
      if (f.type === "number") {
        const num = Number(raw);
        if (!Number.isFinite(num)) {
          emitIsland({ message: `${f.label} 无效`, tone: "error" });
          return;
        }
        payload[f.key] = num;
      } else if (f.type === "boolean") {
        payload[f.key] = Boolean(raw);
      } else if (f.type === "string") {
        payload[f.key] = String(raw ?? "").trim();
      } else if (f.type === "string_list") {
        payload[f.key] = String(raw || "")
          .split(/[,\s，]+/)
          .map((s) => s.trim().toUpperCase())
          .filter(Boolean);
      } else {
        payload[f.key] = raw;
      }
    }
    updateMutation.mutate({ config: payload });
  };

  const webhookUrl =
    plugin.id === "source.webhook"
      ? (() => {
          const url = buildApiUrl("/api/v1/webhooks/signal");
          return url.startsWith("http") ? url : `${window.location.origin}${url}`;
        })()
      : null;

  return (
    <div className="space-y-2.5 text-xs">
      {showToggle && !plugin.core && (
        <div className="flex items-center justify-between gap-2">
          <span className="font-semibold text-gray-900 dark:text-white">{plugin.name}</span>
          <MachinedToggle
            size="sm"
            checked={plugin.enabled}
            disabled={updateMutation.isPending}
            onChange={() => updateMutation.mutate({ enabled: !plugin.enabled })}
            ariaLabel={plugin.name}
          />
        </div>
      )}

      {webhookUrl && (
        <div className="space-y-1">
          <span className="text-[11px] text-gray-500 dark:text-gray-400 block">接收地址</span>
          <div className="flex items-center gap-1.5 px-2.5 py-1.5 rounded-lg border border-surface-border bg-surface">
            <span className="flex-1 min-w-0 truncate font-mono text-[11px] text-gray-700 dark:text-gray-200 select-all">
              {webhookUrl}
            </span>
            <CopyActionButton
              text={webhookUrl}
              iconOnly
              title="复制地址"
              successMessage="已复制 Webhook 地址"
            />
          </div>
        </div>
      )}

      {plugin.configurable && fields.length > 0 && (
        <>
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
                  <GlassSelect
                    size="sm"
                    value={String(draft[f.key] ?? "")}
                    options={(f.options || []).map((opt) => ({
                      value: opt.value,
                      label: opt.label,
                    }))}
                    onChange={(val) =>
                      setDraft((prev) => ({ ...prev, [f.key]: val }))
                    }
                    ariaLabel={f.label}
                  />
                ) : f.type === "boolean" ? (
                  <div className="h-8 flex items-center">
                    <MachinedToggle
                      size="sm"
                      checked={Boolean(draft[f.key])}
                      onChange={() =>
                        setDraft((prev) => ({ ...prev, [f.key]: !prev[f.key] }))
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
              onClick={handleSave}
              className="px-3 py-1.5 rounded-lg bg-black dark:bg-white text-white dark:text-black text-xs font-semibold disabled:opacity-50"
            >
              {updateMutation.isPending ? "保存中..." : "保存"}
            </button>
          </div>
        </>
      )}
    </div>
  );
}
