import { useMemo, useState } from "react";
import { useNavigate } from "react-router-dom";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  AlertTriangle,
  Bell,
  CheckCheck,
  ChevronRight,
  Clock,
  Info,
  RefreshCw,
  ShieldAlert,
  Trash2,
} from "lucide-react";
import { api } from "@/lib/api";
import { useAppActive } from "@/lib/appVisibility";
import { formatGMT8DateTime } from "@/lib/date";
import { AppAlertItem } from "@/types";
import { BottomSheet } from "@/components/BottomSheet";
import { emitIsland } from "@/components/motion/DynamicIsland";

type CategoryKey = "all" | "martin" | "risk" | "copytrade" | "signal" | "system";

const CATEGORY_CHIPS: Array<{ key: CategoryKey; label: string }> = [
  { key: "all", label: "全部" },
  { key: "martin", label: "马丁" },
  { key: "risk", label: "风控" },
  { key: "copytrade", label: "跟单" },
  { key: "signal", label: "信号" },
  { key: "system", label: "系统" },
];

const CATEGORY_LABEL_MAP: Record<string, string> = {
  martin: "马丁",
  risk: "风控",
  copytrade: "跟单",
  signal: "信号",
  signals: "信号",
  system: "系统",
};

function normalizeCategory(raw: string): string {
  const lower = (raw || "").trim().toLowerCase();
  if (lower === "signals") return "signal";
  if (lower === "trade" || lower === "copy") return "copytrade";
  return lower || "system";
}

function getSeverityMeta(severity: string) {
  const s = (severity || "").toLowerCase();
  if (s === "critical" || s === "error") {
    return {
      isCritical: true,
      badgeClass:
        "bg-[#fef1f2] text-[#e11d48] border-[#fed4d8] dark:bg-[#f6465d]/15 dark:text-[#f6465d] dark:border-[#f6465d]/30",
      dotClass: "bg-[#f6465d] shadow-[0_0_6px_#f6465d]",
      label: "紧急",
      Icon: ShieldAlert,
    };
  }
  if (s === "warning" || s === "warn") {
    return {
      isCritical: false,
      badgeClass:
        "bg-[#fef9e8] text-[#b45309] border-[#fde68a] dark:bg-amber-500/15 dark:text-amber-300 dark:border-amber-500/30",
      dotClass: "bg-amber-400 shadow-[0_0_6px_#fbbf24]",
      label: "告警",
      Icon: AlertTriangle,
    };
  }
  return {
    isCritical: false,
    badgeClass:
      "bg-sky-50 text-sky-700 border-sky-200 dark:bg-sky-500/15 dark:text-sky-300 dark:border-sky-500/30",
    dotClass: "bg-sky-400",
    label: "提示",
    Icon: Info,
  };
}

export function AlertsPage() {
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const appActive = useAppActive();
  const [category, setCategory] = useState<CategoryKey>("all");
  const [clearSheetOpen, setClearSheetOpen] = useState(false);

  const { data, isLoading, isFetching, refetch } = useQuery({
    queryKey: ["appAlerts", "list"],
    queryFn: () => api.getAppAlerts({ since_id: 0, limit: 100 }),
    refetchInterval: appActive ? 5000 : false,
  });

  const markAllReadMutation = useMutation({
    mutationFn: (upToId?: number) => api.markAppAlertsRead(upToId),
    onSuccess: async (res) => {
      await queryClient.invalidateQueries({ queryKey: ["appAlerts"] });
      emitIsland({
        message: res.updated > 0 ? `已标记 ${res.updated} 条提醒为已读` : "当前没有未读提醒",
        tone: "success",
        durationMs: 2000,
      });
    },
    onError: (err: Error) => {
      emitIsland({ message: `操作失败: ${err.message}`, tone: "error" });
    },
  });

  const ackMutation = useMutation({
    mutationFn: (id: number) => api.ackAppAlert(id),
    onSuccess: async () => {
      await queryClient.invalidateQueries({ queryKey: ["appAlerts"] });
      emitIsland({ message: "已确认该紧急提醒", tone: "success", durationMs: 1800 });
    },
    onError: (err: Error) => {
      emitIsland({ message: `确认失败: ${err.message}`, tone: "error" });
    },
  });

  const deleteMutation = useMutation({
    mutationFn: (id: number) => api.deleteAppAlert(id),
    onSuccess: async () => {
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["appAlerts"] }),
        queryClient.invalidateQueries({ queryKey: ["appSnapshot"] }),
      ]);
      emitIsland({ message: "已删除该条提醒", tone: "success", durationMs: 1600 });
    },
    onError: (err: Error) => {
      emitIsland({ message: `删除失败: ${err.message}`, tone: "error" });
    },
  });

  const clearMutation = useMutation({
    mutationFn: (readOnly: boolean) => api.clearAppAlerts(readOnly),
    onSuccess: async (res, readOnly) => {
      setClearSheetOpen(false);
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["appAlerts"] }),
        queryClient.invalidateQueries({ queryKey: ["appSnapshot"] }),
      ]);
      emitIsland({
        message:
          res.deleted_count > 0
            ? `已清理 ${res.deleted_count} 条${readOnly ? "已读" : ""}提醒`
            : readOnly
            ? "当前没有已读提醒可清理"
            : "当前没有提醒可清空",
        tone: "success",
        durationMs: 2000,
      });
    },
    onError: (err: Error) => {
      emitIsland({ message: `清理失败: ${err.message}`, tone: "error" });
    },
  });

  const allItems = data?.items || [];
  const unreadCount = data?.unread_count ?? allItems.filter((item) => !item.read_at).length;
  const readCount = allItems.filter((item) => Boolean(item.read_at)).length;

  const filteredItems = useMemo(() => {
    if (category === "all") return allItems;
    return allItems.filter((item) => normalizeCategory(item.category) === category);
  }, [allItems, category]);

  const handleOpenAlert = (item: AppAlertItem) => {
    if (!item.read_at) {
      void api.markAppAlertsRead(item.id).then(() => {
        void queryClient.invalidateQueries({ queryKey: ["appAlerts"] });
      });
    }
    if (item.route && item.route.startsWith("/")) {
      navigate(item.route);
    }
  };

  return (
    <div className="space-y-4 md:space-y-5">
      {/* Header */}
      <div className="bg-surface rounded-2xl border border-surface-border shadow-sm p-4 sm:p-5 flex flex-wrap items-center justify-between gap-3">
        <div className="flex items-center gap-3 min-w-0">
          <div className="w-9 h-9 rounded-xl bg-black dark:bg-white text-white dark:text-black flex items-center justify-center shrink-0">
            <Bell className="w-4 h-4 sm:w-5 sm:h-5" />
          </div>
          <div className="min-w-0">
            <div className="flex items-center gap-2">
              <h1 className="text-base sm:text-lg font-bold text-gray-900 dark:text-white">
                提醒中心
              </h1>
              {unreadCount > 0 && (
                <span className="px-2 py-0.5 rounded-full bg-[#f6465d] text-white text-[11px] font-mono font-bold leading-none">
                  {unreadCount} 未读
                </span>
              )}
            </div>
          </div>
        </div>

        <div className="flex items-center gap-1.5 sm:gap-2">
          <button
            type="button"
            disabled={isFetching}
            onClick={() => void refetch()}
            className="p-2 rounded-xl border border-surface-border bg-surface-subtle hover:bg-surface-hover text-gray-700 dark:text-gray-200 transition-colors disabled:opacity-50"
            aria-label="刷新提醒"
            title="刷新提醒"
          >
            <RefreshCw className={`w-4 h-4 ${isFetching ? "animate-spin" : ""}`} />
          </button>
          <button
            type="button"
            disabled={clearMutation.isPending || allItems.length === 0}
            onClick={() => setClearSheetOpen(true)}
            className="inline-flex items-center gap-1 px-2.5 py-2 rounded-xl border border-surface-border bg-surface-subtle hover:bg-red-50 hover:border-red-200 hover:text-[#e11d48] dark:hover:bg-[#f6465d]/15 dark:hover:border-[#f6465d]/30 dark:hover:text-[#f6465d] text-gray-700 dark:text-gray-200 text-xs font-semibold transition-colors disabled:opacity-40"
          >
            <Trash2 className="w-3.5 h-3.5" />
            <span>清理</span>
          </button>
          <button
            type="button"
            disabled={markAllReadMutation.isPending || unreadCount === 0}
            onClick={() => markAllReadMutation.mutate(data?.latest_id)}
            className="inline-flex items-center gap-1.5 px-3 py-2 rounded-xl bg-black hover:bg-neutral-800 dark:bg-white dark:hover:bg-gray-200 text-white dark:text-black text-xs font-semibold shadow-sm transition-colors disabled:opacity-40"
          >
            <CheckCheck className="w-3.5 h-3.5" />
            <span>全部已读</span>
          </button>
        </div>
      </div>

      {/* Category Filter Chips */}
      <div className="flex items-center gap-1.5 overflow-x-auto pb-1">
        {CATEGORY_CHIPS.map((chip) => {
          const count =
            chip.key === "all"
              ? unreadCount
              : allItems.filter(
                  (item) => normalizeCategory(item.category) === chip.key && !item.read_at
                ).length;
          const active = category === chip.key;
          return (
            <button
              key={chip.key}
              type="button"
              onClick={() => setCategory(chip.key)}
              className={`inline-flex items-center gap-1.5 px-3 py-1.5 rounded-xl text-xs font-semibold border whitespace-nowrap shrink-0 transition-colors ${
                active
                  ? "bg-black text-white border-black dark:bg-white dark:text-black dark:border-white shadow-sm"
                  : "bg-surface text-gray-600 dark:text-gray-300 border-surface-border hover:bg-surface-hover"
              }`}
            >
              <span>{chip.label}</span>
              {count > 0 && (
                <span
                  className={`px-1.5 py-0.5 rounded-full text-[10px] font-mono font-bold leading-none ${
                    active
                      ? "bg-[#f6465d] text-white"
                      : "bg-[#fef1f2] text-[#e11d48] dark:bg-[#f6465d]/20 dark:text-[#f6465d]"
                  }`}
                >
                  {count}
                </span>
              )}
            </button>
          );
        })}
      </div>

      {/* Alert List */}
      <div className="space-y-2.5">
        {isLoading ? (
          <div className="bg-surface rounded-2xl border border-surface-border p-8 text-center text-sm text-gray-400">
            加载提醒中...
          </div>
        ) : filteredItems.length === 0 ? (
          <div className="bg-surface rounded-2xl border border-surface-border p-10 text-center space-y-2">
            <Bell className="w-8 h-8 mx-auto text-gray-300 dark:text-gray-600" />
            <div className="text-sm font-medium text-gray-500 dark:text-gray-400">
              当前分类暂无提醒消息
            </div>
          </div>
        ) : (
          filteredItems.map((item) => {
            const meta = getSeverityMeta(item.severity);
            const SeverityIcon = meta.Icon;
            const normCat = normalizeCategory(item.category);
            const catLabel = CATEGORY_LABEL_MAP[normCat] || item.category || "系统";
            const isUnread = !item.read_at;
            const isAcked = Boolean(item.acked_at);
            const hasRoute = Boolean(item.route && item.route.startsWith("/"));

            return (
              <div
                key={item.id}
                onClick={() => handleOpenAlert(item)}
                role={hasRoute ? "button" : undefined}
                tabIndex={hasRoute ? 0 : undefined}
                onKeyDown={(e) => {
                  if (hasRoute && (e.key === "Enter" || e.key === " ")) {
                    e.preventDefault();
                    handleOpenAlert(item);
                  }
                }}
                className={`bg-surface rounded-2xl border p-4 shadow-sm transition-all space-y-2.5 ${
                  hasRoute
                    ? "cursor-pointer hover:border-gray-400 dark:hover:border-gray-600 active:scale-[0.995]"
                    : ""
                } ${
                  isUnread
                    ? "border-l-4 border-l-[#f6465d] border-surface-border"
                    : "border-surface-border opacity-85"
                }`}
              >
                <div className="flex items-start justify-between gap-2">
                  <div className="flex items-center flex-wrap gap-1.5 min-w-0">
                    <span
                      className={`glass-pill inline-flex items-center gap-1 px-2 py-0.5 rounded-md text-[11px] font-bold border ${meta.badgeClass}`}
                    >
                      <SeverityIcon className="w-3 h-3" />
                      <span>{meta.label}</span>
                    </span>
                    <span className="px-2 py-0.5 rounded-md text-[11px] font-semibold bg-surface-subtle text-gray-600 dark:text-gray-300 border border-surface-border">
                      {catLabel}
                    </span>
                    {isUnread && (
                      <span
                        className="w-2 h-2 rounded-full bg-[#f6465d] shrink-0"
                        title="未读"
                      />
                    )}
                  </div>

                  <div className="flex items-center gap-2 shrink-0">
                    <div className="flex items-center gap-1 text-[11px] font-mono text-gray-400">
                      <Clock className="w-3 h-3" />
                      <span>{formatGMT8DateTime(item.created_at)}</span>
                    </div>
                    <button
                      type="button"
                      disabled={deleteMutation.isPending}
                      onClick={(e) => {
                        e.stopPropagation();
                        deleteMutation.mutate(item.id);
                      }}
                      className="p-1 rounded-lg text-gray-400 hover:text-[#e11d48] dark:hover:text-[#f6465d] hover:bg-red-50 dark:hover:bg-[#f6465d]/12 transition-colors disabled:opacity-40"
                      aria-label="删除该条提醒"
                      title="删除"
                    >
                      <Trash2 className="w-3.5 h-3.5" />
                    </button>
                  </div>
                </div>

                <div className="flex items-start justify-between gap-3">
                  <div className="min-w-0 space-y-1">
                    <h3 className="text-sm font-bold text-gray-900 dark:text-white leading-snug">
                      {item.title}
                    </h3>
                    {item.body && (
                      <p className="text-xs text-gray-600 dark:text-gray-300 leading-relaxed whitespace-pre-wrap break-words">
                        {item.body}
                      </p>
                    )}
                  </div>
                  {hasRoute && (
                    <ChevronRight className="w-4 h-4 text-gray-400 shrink-0 mt-0.5" />
                  )}
                </div>

                {(meta.isCritical || isAcked) && (
                  <div className="pt-2 border-t border-surface-border flex items-center justify-between gap-2">
                    <span className="text-[11px] text-gray-400 font-mono">#{item.id}</span>
                    {isAcked ? (
                      <span className="inline-flex items-center gap-1 px-2.5 py-1 rounded-lg bg-[#eafaf3] text-[#008a52] dark:bg-[#00c076]/15 dark:text-[#00c076] text-xs font-semibold">
                        <CheckCheck className="w-3.5 h-3.5" />
                        <span>已确认</span>
                      </span>
                    ) : (
                      <button
                        type="button"
                        disabled={ackMutation.isPending}
                        onClick={(e) => {
                          e.stopPropagation();
                          ackMutation.mutate(item.id);
                        }}
                        className="inline-flex items-center gap-1 px-3 py-1 rounded-lg bg-[#e11d48] hover:bg-[#be123c] text-white text-xs font-semibold shadow-sm transition-colors disabled:opacity-50"
                      >
                        <ShieldAlert className="w-3.5 h-3.5" />
                        <span>确认</span>
                      </button>
                    )}
                  </div>
                )}
              </div>
            );
          })
        )}
      </div>

      <BottomSheet
        open={clearSheetOpen}
        onClose={() => setClearSheetOpen(false)}
        title="清理提醒消息"
        subtitle={`当前共 ${allItems.length} 条（已读 ${readCount} 条 · 未读 ${unreadCount} 条）`}
        disabled={clearMutation.isPending}
        maxWidthClass="sm:max-w-sm"
      >
        <div className="space-y-2.5 pt-1">
          <button
            type="button"
            disabled={clearMutation.isPending || readCount === 0}
            onClick={() => clearMutation.mutate(true)}
            className="w-full py-2.5 px-4 rounded-xl border border-surface-border bg-surface-subtle hover:bg-surface-hover text-gray-900 dark:text-white text-xs font-bold flex items-center justify-between transition-colors disabled:opacity-40"
          >
            <span>清理已读提醒</span>
            <span className="font-mono text-gray-500 dark:text-gray-400">{readCount} 条</span>
          </button>
          <button
            type="button"
            disabled={clearMutation.isPending || allItems.length === 0}
            onClick={() => clearMutation.mutate(false)}
            className="w-full py-2.5 px-4 rounded-xl bg-[#e11d48] hover:bg-[#be123c] text-white text-xs font-bold flex items-center justify-between transition-colors disabled:opacity-40"
          >
            <span>清空全部提醒</span>
            <span className="font-mono text-white/85">{allItems.length} 条</span>
          </button>
          <button
            type="button"
            disabled={clearMutation.isPending}
            onClick={() => setClearSheetOpen(false)}
            className="w-full py-2.5 rounded-xl bg-surface-hover text-gray-600 dark:text-gray-300 text-xs font-semibold transition-colors disabled:opacity-40"
          >
            取消
          </button>
        </div>
      </BottomSheet>
    </div>
  );
}
