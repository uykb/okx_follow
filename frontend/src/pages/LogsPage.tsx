import { useMemo, useState } from "react";
import { useMutation, useQuery } from "@tanstack/react-query";
import { api } from "@/lib/api";
import {
  AlertTriangle,
  ArrowDownRight,
  ArrowUpRight,
  Bell,
  Clock,
  Flag,
  RefreshCw,
  Send,
  Zap,
} from "lucide-react";
import { formatGMT8DateTime } from "@/lib/date";
import { emitIsland } from "@/components/motion/DynamicIsland";
import { GlassPopover } from "@/components/motion/GlassPopover";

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

  const { data: logsData, isLoading } = useQuery({
    queryKey: ["notifications"],
    queryFn: () => api.getNotifications({ page: 1, page_size: 50 }),
    refetchInterval: 3000,
  });

  const testMutation = useMutation({
    mutationFn: api.testTelegram,
    onSuccess: (res) => {
      emitIsland({ message: res.message || "测试消息已发送", tone: "success", durationMs: 2600 });
    },
    onError: (err: any) => {
      emitIsland({ message: `测试失败: ${err.message}`, tone: "error", durationMs: 3200 });
    },
  });

  const testAppAlertMutation = useMutation({
    mutationFn: api.testAppAlert,
    onSuccess: (res) => {
      emitIsland({ message: res.message || "已发送本机测试提醒", tone: "success", durationMs: 2600 });
    },
    onError: (err: any) => {
      emitIsland({ message: `本机提醒失败: ${err.message}`, tone: "error", durationMs: 3200 });
    },
  });

  const allEvents = logsData?.items || [];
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

  return (
    <div className="space-y-4 md:space-y-6">
      <div className="flex flex-wrap items-center justify-between gap-2.5">
        <div className="inline-flex items-center gap-1 p-1 rounded-xl bg-surface-subtle border border-surface-border text-xs">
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

        <div className="flex items-center gap-2">
          <button
            onClick={() => testAppAlertMutation.mutate()}
            disabled={testAppAlertMutation.isPending}
            className="inline-flex items-center justify-center space-x-1.5 px-3 py-2 bg-surface hover:bg-surface-hover text-gray-800 dark:text-gray-100 border border-surface-border rounded-xl text-xs font-semibold shadow-sm transition-all active:scale-95 disabled:opacity-50"
          >
            <Bell className={`w-3.5 h-3.5 ${testAppAlertMutation.isPending ? "animate-pulse" : ""}`} />
            <span>{testAppAlertMutation.isPending ? "发送中..." : "测试本机提醒"}</span>
          </button>

          <button
            onClick={() => testMutation.mutate()}
            disabled={testMutation.isPending}
            className="inline-flex items-center justify-center space-x-1.5 px-3 py-2 bg-black hover:bg-neutral-800 dark:bg-white dark:hover:bg-gray-200 text-white dark:text-black rounded-xl text-xs font-semibold shadow-sm transition-all active:scale-95 disabled:opacity-50"
          >
            <Send className={`w-3.5 h-3.5 ${testMutation.isPending ? "animate-pulse" : ""}`} />
            <span>{testMutation.isPending ? "发送中..." : "测试 TG"}</span>
          </button>
        </div>
      </div>

      {/* Mobile Cards */}
      <div className="md:hidden space-y-3">
        {isLoading ? (
          <div className="bg-surface p-6 rounded-xl border border-surface-border text-center text-gray-400 text-sm">
            加载日志中...
          </div>
        ) : events.length === 0 ? (
          <div className="bg-surface p-8 rounded-xl border border-surface-border text-center text-gray-400 text-sm">
            暂无变动推送记录。当检测到持仓变动时将自动记录并推送。
          </div>
        ) : (
          events.map((ev) => (
            <div
              key={ev.id}
              className="bg-surface rounded-xl border border-surface-border p-4 shadow-sm space-y-3"
            >
              <div className="flex items-center justify-between">
                <div className="flex items-center gap-2">
                  <span className="font-mono text-xs font-bold text-gray-400">#{ev.id}</span>
                  {renderEventBadge(ev.event_type, ev.pos_side)}
                </div>
                <span
                  className={`px-2 py-0.5 rounded text-xs font-semibold ${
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

              <div className="grid grid-cols-2 gap-2 text-xs">
                <div>
                  <span className="text-gray-400 block text-[11px]">标的代码</span>
                  <span className="font-mono font-bold text-gray-900 dark:text-white">
                    {ev.inst_id}
                  </span>
                </div>
                <div>
                  <span className="text-gray-400 block text-[11px]">触发价格</span>
                  <span className="font-mono font-bold text-gray-900 dark:text-white">
                    {parseFloat(ev.trigger_price).toLocaleString()}
                  </span>
                </div>
              </div>

              <div className="pt-2 border-t border-surface-border flex items-center justify-between text-[11px]">
                <div className="flex items-center gap-1 font-mono text-gray-500 dark:text-gray-400">
                  <Clock className="w-3 h-3 text-gray-400 shrink-0" />
                  <span>{formatGMT8DateTime(ev.created_at)}</span>
                </div>
                {ev.notify_error && (
                  <GlassPopover
                    align="end"
                    side="top"
                    ariaLabel="查看投递失败详情"
                    trigger={
                      <span className="inline-flex items-center gap-1 px-1.5 py-0.5 rounded bg-[#fef1f2] dark:bg-[#f6465d]/15 text-[#e11d48] dark:text-[#f6465d] font-medium">
                        <AlertTriangle className="w-3 h-3" />
                        <span>查看原因</span>
                      </span>
                    }
                    content={
                      <div className="space-y-1">
                        <div className="font-bold text-[#e11d48] dark:text-[#f6465d]">投递失败原因</div>
                        <p className="font-mono text-[11px] break-all leading-relaxed text-gray-700 dark:text-gray-200">
                          {ev.notify_error}
                        </p>
                      </div>
                    }
                  />
                )}
              </div>
            </div>
          ))
        )}
      </div>

      {/* Desktop Table */}
      <div className="hidden md:block bg-surface rounded-xl border border-surface-border shadow-sm overflow-hidden">
        <div className="overflow-x-auto">
          <table className="w-full text-left text-sm">
            <thead className="bg-surface-subtle text-gray-500 dark:text-gray-400 text-xs font-semibold uppercase tracking-wider border-b border-surface-border">
              <tr>
                <th className="p-4">ID</th>
                <th className="p-4">动作 / 方向</th>
                <th className="p-4">标的代码</th>
                <th className="p-4">触发价位</th>
                <th className="p-4">推送状态</th>
                <th className="p-4">触发时间 (GMT+8)</th>
                <th className="p-4 text-right">投递详情</th>
              </tr>
            </thead>
            <tbody className="divide-y divide-surface-border">
              {isLoading ? (
                <tr>
                  <td colSpan={7} className="p-8 text-center text-gray-500 dark:text-gray-400">
                    加载日志中...
                  </td>
                </tr>
              ) : events.length === 0 ? (
                <tr>
                  <td colSpan={7} className="p-8 text-center text-gray-500 dark:text-gray-400">
                    暂无变动推送记录。当检测到持仓变动时将自动记录并推送。
                  </td>
                </tr>
              ) : (
                events.map((ev) => (
                  <tr key={ev.id} className="hover:bg-surface-hover/70 transition-colors">
                    <td className="p-4 font-mono text-gray-500 dark:text-gray-400 font-semibold">
                      #{ev.id}
                    </td>
                    <td className="p-4">{renderEventBadge(ev.event_type, ev.pos_side)}</td>
                    <td className="p-4 font-mono font-bold text-gray-900 dark:text-white">
                      {ev.inst_id}
                    </td>
                    <td className="p-4 font-mono font-bold text-gray-900 dark:text-white">
                      {parseFloat(ev.trigger_price).toLocaleString()}
                    </td>
                    <td className="p-4">
                      <span
                        className={`px-2 py-0.5 rounded text-xs font-semibold ${
                          ev.notify_status === "SENT"
                            ? "bg-[#eafaf3] text-[#008a52] border border-[#a3e9cb] dark:bg-[#00c076]/15 dark:text-[#00c076] dark:border-[#00c076]/30"
                            : ev.notify_status === "PENDING"
                            ? "bg-[#fef9e8] text-[#b45309] border border-[#fde68a] dark:bg-amber-500/15 dark:text-amber-300 dark:border-amber-500/30"
                            : "bg-[#fef1f2] text-[#e11d48] border border-[#fed4d8] dark:bg-[#f6465d]/15 dark:text-[#f6465d] dark:border-[#f6465d]/30"
                        }`}
                      >
                        {ev.notify_status}
                      </span>
                    </td>
                    <td className="p-4 text-xs font-mono text-gray-500 dark:text-gray-400">
                      {formatGMT8DateTime(ev.created_at)}
                    </td>
                    <td className="p-4 text-right text-xs text-gray-500 dark:text-gray-400">
                      {ev.sent_at ? (
                        <span className="text-[#008a52] dark:text-[#00c076] font-medium">
                          已确认投递
                        </span>
                      ) : ev.notify_error ? (
                        <GlassPopover
                          align="end"
                          ariaLabel="查看投递失败原因"
                          trigger={
                            <span className="inline-flex items-center gap-1 text-[#e11d48] dark:text-[#f6465d] font-medium underline decoration-dotted underline-offset-2 cursor-pointer">
                              <AlertTriangle className="w-3.5 h-3.5" />
                              <span>投递失败</span>
                            </span>
                          }
                          content={
                            <div className="space-y-1">
                              <div className="font-bold text-[#e11d48] dark:text-[#f6465d]">
                                投递失败详情
                              </div>
                              <p className="font-mono text-[11px] break-all leading-relaxed text-gray-700 dark:text-gray-200">
                                {ev.notify_error}
                              </p>
                            </div>
                          }
                        />
                      ) : (
                        <span className="text-gray-400">处理中</span>
                      )}
                    </td>
                  </tr>
                ))
              )}
            </tbody>
          </table>
        </div>
      </div>
    </div>
  );
}
