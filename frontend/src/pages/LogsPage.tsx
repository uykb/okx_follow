import { useMemo, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { api } from "@/lib/api";
import { useAppActive } from "@/lib/appVisibility";
import {
  AlertTriangle,
  ArrowDownRight,
  ArrowUpRight,
  ChevronDown,
  Clock,
  Flag,
  RefreshCw,
  Zap,
} from "lucide-react";
import { formatGMT8DateTime } from "@/lib/date";
import { SIGNAL_LOGS_ROLLING_LIMIT, toRollingList } from "@/lib/rollingList";
import { GlassAccordion } from "@/components/motion/GlassAccordion";

function renderEventBadge(eventType: string, posSide: string) {
  const isLong = posSide.toLowerCase() === "long";
  const type = eventType.toUpperCase();

  if (type === "OPEN") {
    return (
      <span
        className={`glass-pill inline-flex items-center gap-1 px-2 py-0.5 rounded-md text-xs font-bold border ${
          isLong
            ? "bg-[#eafaf3] text-[#008a52] border-[#a3e9cb] dark:bg-[#00c076]/15 dark:text-[#00c076] dark:border-[#00c076]/30"
            : "bg-[#fef1f2] text-[#f6465d] border-[#fed4d8] dark:bg-[#f6465d]/15 dark:border-[#f6465d]/30"
        }`}
      >
        {isLong ? <ArrowUpRight className="w-3.5 h-3.5" /> : <ArrowDownRight className="w-3.5 h-3.5" />}
        {isLong ? "新开多单" : "新开空单"}
      </span>
    );
  }
  if (type === "ADD") {
    return (
      <span
        className={`glass-pill inline-flex items-center gap-1 px-2 py-0.5 rounded-md text-xs font-bold border ${
          isLong
            ? "bg-[#eafaf3] text-[#008a52] border-[#a3e9cb] dark:bg-[#00c076]/15 dark:text-[#00c076] dark:border-[#00c076]/30"
            : "bg-[#fef1f2] text-[#f6465d] border-[#fed4d8] dark:bg-[#f6465d]/15 dark:border-[#f6465d]/30"
        }`}
      >
        <Zap className="w-3.5 h-3.5" />
        {isLong ? "多单加仓" : "空单加仓"}
      </span>
    );
  }
  if (type === "REDUCE") {
    return (
      <span className="glass-pill inline-flex items-center gap-1 px-2 py-0.5 rounded-md text-xs font-bold border bg-[#fef9e8] dark:bg-amber-500/15 text-[#b45309] dark:text-amber-300 border-[#fde68a] dark:border-amber-500/30">
        <AlertTriangle className="w-3.5 h-3.5" />
        {isLong ? "多单减仓" : "空单减仓"}
      </span>
    );
  }
  if (type === "CLOSE") {
    return (
      <span className="glass-pill inline-flex items-center gap-1 px-2 py-0.5 rounded-md text-xs font-bold border bg-surface-hover text-gray-700 dark:text-gray-300 border-surface-border">
        <Flag className="w-3.5 h-3.5" />
        {isLong ? "平多仓" : "平空仓"}
      </span>
    );
  }
  return (
    <span className="glass-pill inline-flex items-center gap-1 px-2 py-0.5 rounded-md text-xs font-bold border bg-surface-hover text-gray-700 dark:text-gray-300 border-surface-border">
      <RefreshCw className="w-3.5 h-3.5" />
      仓位调仓
    </span>
  );
}

export function LogsPage() {
  const [statusFilter, setStatusFilter] = useState<"ALL" | "SENT" | "FAILED">("ALL");
  const [open, setOpen] = useState(true);
  const [expandedErrorId, setExpandedErrorId] = useState<number | null>(null);
  const appActive = useAppActive();

  const { data: logsData, isLoading } = useQuery({
    queryKey: ["notifications"],
    queryFn: () => api.getNotifications({ page: 1, page_size: SIGNAL_LOGS_ROLLING_LIMIT }),
    refetchInterval: appActive ? 3000 : false,
  });

  const allEvents = useMemo(
    () => (logsData?.items || []).slice(0, SIGNAL_LOGS_ROLLING_LIMIT),
    [logsData?.items]
  );
  const sentCount = useMemo(
    () => allEvents.filter((ev) => ev.notify_status === "SENT").length,
    [allEvents]
  );
  const failedCount = useMemo(
    () => allEvents.filter((ev) => ev.notify_status !== "SENT" && ev.notify_status !== "PENDING").length,
    [allEvents]
  );

  const events = useMemo(() => {
    if (statusFilter === "SENT") {
      return allEvents.filter((ev) => ev.notify_status === "SENT");
    }
    if (statusFilter === "FAILED") {
      return allEvents.filter(
        (ev) => ev.notify_status !== "SENT" && ev.notify_status !== "PENDING"
      );
    }
    return allEvents;
  }, [allEvents, statusFilter]);

  const numberedEvents = useMemo(
    () => toRollingList(events, SIGNAL_LOGS_ROLLING_LIMIT),
    [events]
  );

  return (
    <div className="bg-surface rounded-2xl border border-surface-border shadow-sm overflow-hidden">
      <div
        className={`px-4 py-2.5 bg-surface-subtle flex flex-wrap items-center justify-between gap-2 ${
          open ? "border-b border-surface-border" : ""
        }`}
      >
        <div className="inline-flex items-center gap-1 p-1 rounded-xl bg-surface border border-surface-border text-xs">
          {(
            [
              { key: "ALL", label: `全部 (${allEvents.length})` },
              { key: "SENT", label: `已推送 (${sentCount})` },
              { key: "FAILED", label: `失败 (${failedCount})` },
            ] as const
          ).map((chip) => (
            <button
              key={chip.key}
              type="button"
              onClick={() => setStatusFilter(chip.key)}
              className={`px-2.5 py-1 rounded-lg font-semibold transition-colors ${
                statusFilter === chip.key
                  ? "bg-black text-white dark:bg-white dark:text-black shadow-sm"
                  : "text-gray-500 dark:text-gray-400 hover:text-gray-900 dark:hover:text-white"
              }`}
            >
              {chip.label}
            </button>
          ))}
        </div>

        <div className="flex items-center gap-2 shrink-0">
          <span className="text-[11px] font-mono text-gray-400">
            滚动保留 {SIGNAL_LOGS_ROLLING_LIMIT} 条
          </span>
          <button
            type="button"
            aria-expanded={open}
            onClick={() => setOpen((prev) => !prev)}
            className="inline-flex items-center gap-1 px-2.5 py-1 rounded-lg border border-surface-border bg-surface hover:bg-surface-hover text-[11px] font-semibold text-gray-600 dark:text-gray-300 transition-colors"
          >
            <span>{open ? "折叠" : "展开"}</span>
            <ChevronDown
              className={`w-3.5 h-3.5 transition-transform duration-200 ${
                open ? "rotate-180" : ""
              }`}
            />
          </button>
        </div>
      </div>

      <GlassAccordion open={open}>
        {isLoading ? (
          <div className="p-6 text-center text-xs text-gray-400">加载日志中...</div>
        ) : numberedEvents.length === 0 ? (
          <div className="p-6 text-center text-xs text-gray-500 dark:text-gray-400">
            暂无推送记录
          </div>
        ) : (
          <div
            data-no-ptr="true"
            className="max-h-[420px] sm:max-h-[480px] overflow-y-auto overscroll-contain grid grid-cols-1 md:grid-cols-2 gap-2.5 p-3"
          >
            {numberedEvents.map(({ seq, item: ev }) => {
              const errorExpanded = expandedErrorId === ev.id;
              return (
                <div
                  key={ev.id}
                  className="rounded-xl border border-surface-border bg-surface-subtle/40 p-3 space-y-2 text-xs"
                >
                  <div className="flex items-center justify-between gap-2">
                    <div className="flex items-center gap-2 min-w-0">
                      <span className="font-mono text-xs font-bold text-gray-400 shrink-0">
                        #{seq}
                      </span>
                      {renderEventBadge(ev.event_type, ev.pos_side)}
                    </div>
                    <span
                      className={`px-2 py-0.5 rounded text-[11px] font-semibold shrink-0 ${
                        ev.notify_status === "SENT"
                          ? "bg-[#eafaf3] text-[#008a52] border border-[#a3e9cb] dark:bg-[#00c076]/15 dark:text-[#00c076] dark:border-[#00c076]/30"
                          : ev.notify_status === "PENDING"
                          ? "bg-[#fef9e8] text-[#b45309] border border-[#fde68a] dark:bg-amber-500/15 dark:text-amber-300 dark:border-amber-500/30"
                          : "bg-[#fef1f2] text-[#e11d48] border border-[#fed4d8] dark:bg-[#f6465d]/15 dark:text-[#f6465d] dark:border-[#f6465d]/30"
                      }`}
                    >
                      {ev.notify_status}
                    </span>
                  </div>

                  <div className="flex items-center justify-between gap-2 font-mono text-gray-700 dark:text-gray-300">
                    <span className="font-bold text-gray-900 dark:text-white truncate">
                      {ev.inst_id}
                    </span>
                    <span className="shrink-0">
                      触发价 {parseFloat(ev.trigger_price).toLocaleString()}
                    </span>
                  </div>

                  <div className="pt-1.5 border-t border-surface-border flex items-center justify-between text-[11px] gap-2">
                    <div className="flex items-center gap-1 font-mono text-gray-500 dark:text-gray-400">
                      <Clock className="w-3 h-3 text-gray-400 shrink-0" />
                      <span>{formatGMT8DateTime(ev.created_at)}</span>
                    </div>
                    {ev.sent_at ? (
                      <span className="text-[#008a52] dark:text-[#00c076] font-medium shrink-0">
                        已确认投递
                      </span>
                    ) : ev.notify_error ? (
                      <button
                        type="button"
                        aria-expanded={errorExpanded}
                        onClick={() =>
                          setExpandedErrorId((prev) => (prev === ev.id ? null : ev.id))
                        }
                        className="inline-flex items-center gap-1 px-1.5 py-0.5 rounded bg-[#fef1f2] dark:bg-[#f6465d]/15 text-[#e11d48] dark:text-[#f6465d] font-medium shrink-0"
                      >
                        <AlertTriangle className="w-3 h-3" />
                        <span>{errorExpanded ? "收起详情" : "投递失败"}</span>
                      </button>
                    ) : (
                      <span className="text-gray-400 shrink-0">处理中</span>
                    )}
                  </div>

                  {ev.notify_error && errorExpanded && (
                    <div className="rounded-lg border border-[#fed4d8] dark:border-[#f6465d]/30 bg-[#fef1f2]/70 dark:bg-[#f6465d]/10 p-2 font-mono text-[11px] break-all leading-relaxed text-[#e11d48] dark:text-[#f6465d]">
                      {ev.notify_error}
                    </div>
                  )}
                </div>
              );
            })}
          </div>
        )}
      </GlassAccordion>
    </div>
  );
}
