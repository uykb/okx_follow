import { useQuery } from "@tanstack/react-query";
import { api } from "@/lib/api";
import {
  ArrowDownRight,
  ArrowUpRight,
  Bot,
  ChevronRight,
  Grid3x3,
  Layers,
  RefreshCw,
  TrendingUp,
} from "lucide-react";
import { Link } from "react-router-dom";
import { formatGMT8DateTime, formatGMT8Time } from "@/lib/date";
import { RollingNumber } from "@/components/motion/RollingNumber";
import { CopyActionButton } from "@/components/motion/CopyActionButton";

export function DashboardPage() {
  const { data: tradersData } = useQuery({
    queryKey: ["traders"],
    queryFn: () => api.getTraders({ page: 1, page_size: 100 }),
    refetchInterval: 3000,
  });

  const { data: eventsData } = useQuery({
    queryKey: ["recentEvents"],
    queryFn: () => api.getNotifications({ page: 1, page_size: 6 }),
    refetchInterval: 3000,
  });

  const { data: ctStatus } = useQuery({
    queryKey: ["copytradeStatus"],
    queryFn: api.getCopyTradeStatus,
    refetchInterval: 5000,
  });

  const { data: metrics } = useQuery({
    queryKey: ["metricsSummary"],
    queryFn: api.getMetricsSummary,
    refetchInterval: 5000,
  });

  const { data: martinState } = useQuery({
    queryKey: ["martinState"],
    queryFn: api.getMartinState,
    refetchInterval: 5000,
    retry: false,
  });

  const traders = tradersData?.items || [];
  const activeTraders = traders.filter((t) => t.is_active);
  const totalPositions = traders.reduce((acc, cur) => acc + (cur.active_position_count || 0), 0);
  const recentEvents = eventsData?.items || [];

  return (
    <div className="space-y-4 md:space-y-6">
      <div className="grid grid-cols-2 lg:grid-cols-4 gap-3 md:gap-4">
        <Link
          to="/traders"
          className="group bg-surface px-4 py-3.5 rounded-2xl border border-surface-border shadow-sm hover:shadow-md hover:border-gray-400 dark:hover:border-gray-600 transition-all flex items-center justify-between gap-3"
        >
          <div className="flex items-center gap-3 min-w-0">
            <span className="w-10 h-10 rounded-xl bg-gray-100 dark:bg-white/10 flex items-center justify-center shrink-0">
              <TrendingUp className="w-4 h-4 text-black dark:text-white" />
            </span>
            <div className="min-w-0">
              <div className="flex items-center gap-1.5 text-xs font-medium text-gray-500 dark:text-gray-400">
                <span className="group-hover:text-gray-900 dark:group-hover:text-white transition-colors truncate">
                  交易员
                </span>
                <span
                  title={`${activeTraders.length} 轮询活跃`}
                  className={`w-1.5 h-1.5 rounded-full shrink-0 ${
                    activeTraders.length > 0
                      ? "bg-crypto-long animate-pulse shadow-[0_0_5px_#00c076]"
                      : "bg-gray-400"
                  }`}
                />
              </div>
              <div className="mt-0.5 text-xl sm:text-2xl font-extrabold font-mono leading-tight tracking-tight text-gray-900 dark:text-white truncate">
                <RollingNumber value={traders.length} format={(v) => String(Math.round(v))} />
              </div>
            </div>
          </div>
          <ChevronRight className="hidden sm:block w-4 h-4 text-gray-300 dark:text-gray-600 group-hover:text-gray-600 dark:group-hover:text-gray-300 group-hover:translate-x-0.5 transition-all shrink-0" />
        </Link>

        <Link
          to="/positions"
          className="group bg-surface px-4 py-3.5 rounded-2xl border border-surface-border shadow-sm hover:shadow-md hover:border-gray-400 dark:hover:border-gray-600 transition-all flex items-center justify-between gap-3"
        >
          <div className="flex items-center gap-3 min-w-0">
            <span className="w-10 h-10 rounded-xl bg-blue-50 dark:bg-blue-500/15 flex items-center justify-center shrink-0">
              <Layers className="w-4 h-4 text-blue-600 dark:text-blue-400" />
            </span>
            <div className="min-w-0">
              <div className="flex items-center gap-1.5 text-xs font-medium text-gray-500 dark:text-gray-400">
                <span className="group-hover:text-gray-900 dark:group-hover:text-white transition-colors truncate">
                  活跃持仓
                </span>
              </div>
              <div className="mt-0.5 text-xl sm:text-2xl font-extrabold font-mono leading-tight tracking-tight text-gray-900 dark:text-white truncate">
                <RollingNumber value={totalPositions} format={(v) => String(Math.round(v))} />
              </div>
            </div>
          </div>
          <ChevronRight className="hidden sm:block w-4 h-4 text-gray-300 dark:text-gray-600 group-hover:text-gray-600 dark:group-hover:text-gray-300 group-hover:translate-x-0.5 transition-all shrink-0" />
        </Link>

        <Link
          to="/copytrade"
          className="group bg-surface px-4 py-3.5 rounded-2xl border border-surface-border shadow-sm hover:shadow-md hover:border-gray-400 dark:hover:border-gray-600 transition-all flex items-center justify-between gap-3"
        >
          <div className="flex items-center gap-3 min-w-0">
            <span className="w-10 h-10 rounded-xl bg-[#eafaf3] dark:bg-[#00c076]/15 flex items-center justify-center shrink-0">
              <Bot className="w-4 h-4 text-[#008a52] dark:text-[#00c076]" />
            </span>
            <div className="min-w-0">
              <div className="flex items-center gap-1.5 text-xs font-medium text-gray-500 dark:text-gray-400">
                <span className="group-hover:text-gray-900 dark:group-hover:text-white transition-colors truncate">
                  自动跟单
                </span>
                <span
                  title={
                    ctStatus?.circuit_broken
                      ? "已熔断"
                      : ctStatus?.manual_paused
                      ? "已暂停"
                      : ctStatus?.enabled
                      ? "跟单开启"
                      : "仅监控"
                  }
                  className={`w-1.5 h-1.5 rounded-full shrink-0 ${
                    ctStatus?.circuit_broken
                      ? "bg-crypto-short animate-pulse shadow-[0_0_5px_#f6465d]"
                      : ctStatus?.manual_paused
                      ? "bg-amber-400 shadow-[0_0_5px_#fbbf24]"
                      : ctStatus?.enabled
                      ? "bg-crypto-long animate-pulse shadow-[0_0_5px_#00c076]"
                      : "bg-gray-400"
                  }`}
                />
              </div>
              <div className="mt-0.5 text-xl sm:text-2xl font-extrabold font-mono leading-tight tracking-tight text-gray-900 dark:text-white truncate">
                <RollingNumber
                  value={ctStatus?.open_positions_count ?? 0}
                  format={(v) => String(Math.round(v))}
                />
              </div>
            </div>
          </div>
          <ChevronRight className="hidden sm:block w-4 h-4 text-gray-300 dark:text-gray-600 group-hover:text-gray-600 dark:group-hover:text-gray-300 group-hover:translate-x-0.5 transition-all shrink-0" />
        </Link>

        <Link
          to="/martin"
          className="group bg-surface px-4 py-3.5 rounded-2xl border border-surface-border shadow-sm hover:shadow-md hover:border-gray-400 dark:hover:border-gray-600 transition-all flex items-center justify-between gap-3"
        >
          <div className="flex items-center gap-3 min-w-0">
            <span className="w-10 h-10 rounded-xl bg-amber-50 dark:bg-amber-500/15 flex items-center justify-center shrink-0">
              <Grid3x3 className="w-4 h-4 text-amber-500 dark:text-amber-400" />
            </span>
            <div className="min-w-0">
              <div className="flex items-center gap-1.5 text-xs font-medium text-gray-500 dark:text-gray-400">
                <span className="group-hover:text-gray-900 dark:group-hover:text-white transition-colors truncate">
                  马丁策略
                </span>
                <span
                  title={martinState?.paused ? "已暂停" : martinState?.running ? "运行中" : "待命"}
                  className={`w-1.5 h-1.5 rounded-full shrink-0 ${
                    martinState?.paused
                      ? "bg-amber-400 shadow-[0_0_5px_#fbbf24]"
                      : martinState?.running
                      ? "bg-crypto-long animate-pulse shadow-[0_0_5px_#00c076]"
                      : "bg-gray-400"
                  }`}
                />
              </div>
              <div
                className={`mt-0.5 text-xl sm:text-2xl font-extrabold font-mono leading-tight tracking-tight truncate ${
                  martinState?.position?.has_position
                    ? martinState.position.unrealized_pnl >= 0
                      ? "text-[#008a52] dark:text-[#00c076]"
                      : "text-[#f6465d]"
                    : "text-gray-900 dark:text-white"
                }`}
              >
                {martinState?.position?.has_position ? (
                  <RollingNumber
                    value={martinState.position.unrealized_pnl}
                    format={(v) => `${v >= 0 ? "+" : ""}${v.toFixed(2)}U`}
                    flashOnChange
                  />
                ) : martinState ? (
                  `#${martinState.cycle_id}`
                ) : (
                  "--"
                )}
              </div>
            </div>
          </div>
          {martinState && (
            <span className="px-2 py-0.5 rounded-md bg-surface-subtle border border-surface-border text-[11px] font-mono font-semibold text-gray-500 dark:text-gray-400 shrink-0">
              {martinState.grid.filled_levels}/{martinState.grid.max_levels}
            </span>
          )}
        </Link>
      </div>

      {metrics && (
        <div className="bg-surface rounded-xl border border-surface-border shadow-sm px-3 py-2 flex flex-wrap items-center justify-between gap-2 text-xs font-mono">
          <div className="flex flex-wrap items-center gap-2">
            <span className="glass-pill inline-flex items-center gap-1.5 px-2.5 py-1 rounded-lg bg-surface-subtle border border-surface-border text-gray-700 dark:text-gray-200">
              <span
                className={`w-2 h-2 rounded-full ${
                  metrics.ws_connected
                    ? "bg-crypto-long animate-pulse shadow-[0_0_6px_#00c076]"
                    : "bg-amber-500"
                }`}
              />
              <span>WS</span>
              {metrics.ws_last_rx_age_sec !== null && (
                <span className="text-gray-400">({metrics.ws_last_rx_age_sec}s)</span>
              )}
            </span>

            <span className="glass-pill inline-flex items-center gap-1 px-2.5 py-1 rounded-lg bg-surface-subtle border border-surface-border text-gray-500 dark:text-gray-400">
              <span>延迟</span>
              <strong className="text-gray-800 dark:text-gray-100">
                {metrics.signal_latency_p50_ms !== null
                  ? `${metrics.signal_latency_p50_ms}/${metrics.signal_latency_p95_ms}ms`
                  : "--"}
              </strong>
            </span>

            <span className="glass-pill inline-flex items-center gap-1 px-2.5 py-1 rounded-lg bg-surface-subtle border border-surface-border text-gray-500 dark:text-gray-400">
              <span>成功率</span>
              <strong className="text-gray-800 dark:text-gray-100">
                {metrics.order_success_rate_pct !== null
                  ? `${metrics.order_success_rate_pct.toFixed(1)}%`
                  : `${metrics.orders_filled}笔`}
              </strong>
            </span>
          </div>

          {(metrics.risk_rejected > 0 ||
            metrics.okx_poll_errors > 0 ||
            metrics.pending_outbox_count > 0 ||
            metrics.dead_outbox_count > 0) && (
            <div className="flex flex-wrap items-center gap-1.5 text-[11px]">
              {metrics.risk_rejected > 0 && (
                <span className="glass-pill px-2 py-0.5 rounded-md border border-[#fde68a] dark:border-amber-500/30 bg-amber-50 dark:bg-amber-500/15 text-amber-700 dark:text-amber-300">
                  拦截 {metrics.risk_rejected}
                </span>
              )}
              {metrics.okx_poll_errors > 0 && (
                <span className="glass-pill px-2 py-0.5 rounded-md border border-[#fde68a] dark:border-amber-500/30 bg-amber-50 dark:bg-amber-500/15 text-amber-700 dark:text-amber-300">
                  轮询异常 {metrics.okx_poll_errors}
                </span>
              )}
              {metrics.pending_outbox_count > 0 && (
                <span className="glass-pill px-2 py-0.5 rounded-md bg-surface-subtle border border-surface-border text-gray-600 dark:text-gray-300">
                  待补 {metrics.pending_outbox_count}
                </span>
              )}
              {metrics.dead_outbox_count > 0 && (
                <span className="glass-pill px-2 py-0.5 rounded-md border border-[#fed4d8] dark:border-[#f6465d]/30 bg-[#fef1f2] dark:bg-[#f6465d]/15 text-[#f6465d]">
                  死信 {metrics.dead_outbox_count}
                </span>
              )}
            </div>
          )}
        </div>
      )}

      <div className="grid grid-cols-1 lg:grid-cols-3 gap-6">
        <div className="lg:col-span-2 bg-surface rounded-2xl border border-surface-border shadow-sm overflow-hidden">
          <div className="p-4 border-b border-surface-border flex items-center justify-between bg-surface-subtle">
            <div className="flex items-center gap-2">
              <h2 className="text-sm font-bold text-gray-900 dark:text-white">交易员</h2>
              <span className="px-2 py-0.5 rounded-full text-[10px] font-mono font-bold bg-surface border border-surface-border text-gray-500 dark:text-gray-400">
                {traders.length}
              </span>
            </div>
            <Link
              to="/traders"
              className="text-xs text-black dark:text-white font-semibold hover:underline"
            >
              管理 &rarr;
            </Link>
          </div>

          <div className="divide-y divide-surface-border">
            {traders.length === 0 ? (
              <div className="p-8 text-center text-gray-500 dark:text-gray-400 text-sm">
                暂未添加监控交易员，请前往「交易员管理」输入 uniqueCode 进行添加。
              </div>
            ) : (
              traders.map((trader) => (
                <div
                  key={trader.id}
                  className="p-3 md:p-4 hover:bg-surface-hover/60 transition-colors flex flex-col sm:flex-row sm:items-center justify-between gap-3"
                >
                  <div className="space-y-1">
                    <div className="flex items-center gap-2">
                      <span className="font-bold text-gray-900 dark:text-white text-sm">
                        {trader.nick_name || trader.unique_code}
                      </span>
                      <span className="px-1.5 py-0.5 rounded text-[10px] font-mono uppercase bg-surface-hover text-gray-700 dark:text-gray-300 border border-surface-border">
                        {trader.exchange}
                      </span>
                      {trader.is_active ? (
                        <span
                          className="inline-block w-2 h-2 rounded-full bg-crypto-long shadow-[0_0_4px_#00c076]"
                          title="轮询中"
                        />
                      ) : (
                        <span
                          className="inline-block w-2 h-2 rounded-full bg-gray-400 dark:bg-gray-600"
                          title="已暂停"
                        />
                      )}
                    </div>
                    <div className="text-xs text-gray-500 dark:text-gray-400 font-mono flex flex-wrap items-center gap-x-3 gap-y-1">
                      <span className="inline-flex items-center gap-1 break-all">
                        <span>Code: {trader.unique_code}</span>
                        <CopyActionButton
                          text={trader.unique_code}
                          iconOnly
                          title="复制交易员代码"
                          successMessage="已复制交易员代码"
                        />
                      </span>
                      <span>周期: {trader.poll_interval}s</span>
                      <span>心跳: {formatGMT8Time(trader.last_polled_at, "等待首轮")}</span>
                    </div>
                  </div>

                  <div className="flex items-center justify-between sm:justify-end gap-3 pt-2 sm:pt-0 border-t sm:border-t-0 border-surface-border">
                    <div className="text-left sm:text-right">
                      <span className="text-[11px] text-gray-400 block sm:inline sm:mr-1">
                        持仓
                      </span>
                      <span className="text-base font-extrabold font-mono text-gray-900 dark:text-white">
                        {trader.active_position_count || 0}
                      </span>
                    </div>
                    <Link
                      to={`/positions?traderId=${trader.id}`}
                      className="px-3 py-1.5 rounded-lg bg-surface-hover hover:bg-gray-200 dark:hover:bg-[#2a303c] text-xs font-semibold text-gray-800 dark:text-gray-200 border border-surface-border transition-colors"
                    >
                      持仓 &rarr;
                    </Link>
                  </div>
                </div>
              ))
            )}
          </div>
        </div>

        <div className="bg-surface rounded-2xl border border-surface-border shadow-sm overflow-hidden flex flex-col">
          <div className="p-4 border-b border-surface-border flex items-center justify-between bg-surface-subtle">
            <div className="flex items-center gap-2">
              <span className="w-2 h-2 rounded-full bg-[#00c076] animate-pulse" />
              <h2 className="text-sm font-bold text-gray-900 dark:text-white">最新事件</h2>
              <span className="px-2 py-0.5 rounded-full text-[10px] font-mono font-bold bg-surface border border-surface-border text-gray-500 dark:text-gray-400">
                {eventsData?.total ?? 0}
              </span>
            </div>
            <Link
              to="/logs"
              className="text-xs text-black dark:text-white font-semibold hover:underline"
            >
              全部 &rarr;
            </Link>
          </div>

          <div className="p-4 space-y-2.5 flex-1 overflow-y-auto">
            {recentEvents.length === 0 ? (
              <div className="p-8 text-center text-gray-500 dark:text-gray-400 text-sm">
                暂无变动事件。当交易员新开仓或平仓时，事件将毫秒级在此呈现。
              </div>
            ) : (
              recentEvents.map((event) => {
                const isLong = event.pos_side.toLowerCase() === "long";
                return (
                  <div
                    key={event.id}
                    className="p-3 rounded-xl bg-surface-subtle border border-surface-border hover:border-gray-300 dark:hover:border-gray-700 transition-colors space-y-1.5"
                  >
                    <div className="flex items-center justify-between">
                      <div className="flex items-center gap-1.5 font-bold text-xs">
                        {event.event_type === "OPEN" ? (
                          isLong ? (
                            <span className="text-[#008a52] dark:text-[#00c076] bg-[#eafaf3] dark:bg-[#00c076]/15 px-1.5 py-0.5 rounded border border-[#a3e9cb] dark:border-[#00c076]/30 flex items-center">
                              <ArrowUpRight className="w-3.5 h-3.5" /> 开多
                            </span>
                          ) : (
                            <span className="text-[#f6465d] bg-[#fef1f2] dark:bg-[#f6465d]/15 px-1.5 py-0.5 rounded border border-[#fed4d8] dark:border-[#f6465d]/30 flex items-center">
                              <ArrowDownRight className="w-3.5 h-3.5" /> 开空
                            </span>
                          )
                        ) : event.event_type === "ADD" ? (
                          <span
                            className={`px-1.5 py-0.5 rounded border flex items-center ${
                              isLong
                                ? "text-[#008a52] dark:text-[#00c076] bg-[#eafaf3] dark:bg-[#00c076]/15 border-[#a3e9cb] dark:border-[#00c076]/30"
                                : "text-[#f6465d] bg-[#fef1f2] dark:bg-[#f6465d]/15 border-[#fed4d8] dark:border-[#f6465d]/30"
                            }`}
                          >
                            ⚡️ {isLong ? "多单加仓" : "空单加仓"}
                          </span>
                        ) : event.event_type === "REDUCE" ? (
                          <span className="text-[#b45309] dark:text-amber-300 bg-[#fef9e8] dark:bg-amber-500/15 px-1.5 py-0.5 rounded border border-[#fde68a] dark:border-amber-500/30 flex items-center">
                            ⚠️ {isLong ? "多单减仓" : "空单减仓"}
                          </span>
                        ) : event.event_type === "CLOSE" ? (
                          <span className="text-gray-700 dark:text-gray-300 bg-surface-hover px-1.5 py-0.5 rounded border border-surface-border">
                            🏁 平仓 ({event.pos_side.toUpperCase()})
                          </span>
                        ) : (
                          <span className="text-gray-700 dark:text-gray-300 bg-surface-hover px-1.5 py-0.5 rounded border border-surface-border">
                            🔄 仓位变动
                          </span>
                        )}
                        <span className="text-gray-900 dark:text-white font-mono ml-1 font-bold">
                          {event.inst_id}
                        </span>
                      </div>
                      <span
                        className={`text-[10px] px-1.5 py-0.5 rounded font-mono font-medium ${
                          event.notify_status === "SENT"
                            ? "bg-[#eafaf3] text-[#008a52] border border-[#a3e9cb] dark:bg-[#00c076]/15 dark:text-[#00c076] dark:border-[#00c076]/30"
                            : event.notify_status === "PENDING"
                            ? "bg-[#fef9e8] text-[#b45309] border border-[#fde68a] dark:bg-amber-500/15 dark:text-amber-300 dark:border-amber-500/30"
                            : "bg-[#fef1f2] text-[#e11d48] border border-[#fed4d8] dark:bg-[#f6465d]/15 dark:text-[#f6465d] dark:border-[#f6465d]/30"
                        }`}
                      >
                        {event.notify_status}
                      </span>
                    </div>

                    <div className="flex items-center justify-between text-xs text-gray-500 dark:text-gray-400 font-mono">
                      <span>价格: {parseFloat(event.trigger_price).toLocaleString()}</span>
                      <span title="北京时间 (GMT+8)">
                        {formatGMT8DateTime(event.created_at)}
                      </span>
                    </div>
                  </div>
                );
              })
            )}
          </div>
        </div>
      </div>

      <div className="bg-surface rounded-2xl border border-surface-border px-4 py-3 flex flex-wrap items-center justify-between gap-2 text-xs text-gray-500 dark:text-gray-400">
        <div className="flex items-center gap-2">
          <RefreshCw className="w-3.5 h-3.5 text-[#00c076] shrink-0" />
          <span>OKX 频控防护: 4rq/2s 滑动窗口 · SQLite WAL 模式</span>
        </div>
        <span className="font-mono">GMT+8 (Asia/Shanghai)</span>
      </div>
    </div>
  );
}
