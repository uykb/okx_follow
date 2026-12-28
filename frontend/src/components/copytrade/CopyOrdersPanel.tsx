import { useState } from "react";
import { ChevronDown, Clock } from "lucide-react";
import { formatGMT8DateTime } from "@/lib/date";
import { COPY_ORDERS_ROLLING_LIMIT, toRollingList } from "@/lib/rollingList";
import { GlassAccordion } from "@/components/motion/GlassAccordion";
import { CopyTradeOrder, CopyTradePendingOrder } from "@/types";

interface CopyOrdersPanelProps {
  mode: "pending" | "orders";
  pendingOrders: CopyTradePendingOrder[];
  orders: CopyTradeOrder[];
  loading: boolean;
  getSideBadgeClass: (isLongOrBuy: boolean) => string;
  getPendingStatusClass: (status: string) => string;
  getOrderStatusClass: (status: string) => string;
}

export function CopyOrdersPanel({
  mode,
  pendingOrders,
  orders,
  loading,
  getSideBadgeClass,
  getPendingStatusClass,
  getOrderStatusClass,
}: CopyOrdersPanelProps) {
  const [ordersOpen, setOrdersOpen] = useState(true);

  if (mode === "pending") {
    return (
      <div className="grid grid-cols-1 md:grid-cols-2 gap-3">
        {loading ? (
          <div className="md:col-span-2 bg-surface p-6 rounded-xl border border-surface-border text-center text-gray-400 text-sm">
            加载中...
          </div>
        ) : pendingOrders.length === 0 ? (
          <div className="md:col-span-2 bg-surface p-8 rounded-xl border border-surface-border text-center text-gray-400 text-sm">
            暂无挂单
          </div>
        ) : (
          pendingOrders.map((po) => (
            <div
              key={po.id}
              className="bg-surface rounded-xl border border-surface-border p-4 shadow-sm space-y-3"
            >
              <div className="flex items-start justify-between gap-2">
                <div className="min-w-0">
                  <div className="flex items-center gap-2 flex-wrap">
                    <span className="font-mono font-extrabold text-base text-gray-900 dark:text-white">
                      {po.binance_symbol}
                    </span>
                    <span
                      className={`px-2 py-0.5 rounded text-[11px] font-mono font-bold border ${getSideBadgeClass(
                        po.side === "BUY"
                      )}`}
                    >
                      {po.side} · {po.time_in_force}
                    </span>
                  </div>
                  {po.inst_id && (
                    <div className="text-[11px] font-mono text-gray-400 mt-0.5">{po.inst_id}</div>
                  )}
                </div>
                <span
                  className={`px-2 py-0.5 rounded text-[11px] font-mono font-semibold shrink-0 ${getPendingStatusClass(
                    po.status
                  )}`}
                >
                  {po.status}
                </span>
              </div>

              <div className="grid grid-cols-2 gap-2.5 pt-2.5 border-t border-surface-border text-xs">
                <div>
                  <span className="text-[11px] text-gray-400 block">触发参考价</span>
                  <span className="font-mono text-gray-700 dark:text-gray-300">
                    {po.trigger_price}
                  </span>
                </div>
                <div className="text-right">
                  <span className="text-[11px] text-gray-400 block">限价挂单价</span>
                  <span className="font-mono font-bold text-gray-900 dark:text-white">
                    {po.limit_price}
                  </span>
                </div>
                <div>
                  <span className="text-[11px] text-gray-400 block">目标 / 市价已成</span>
                  <span className="font-mono text-gray-800 dark:text-gray-200">
                    {po.total_target_qty} / {po.filled_market_qty}
                  </span>
                </div>
                <div className="text-right">
                  <span className="text-[11px] text-gray-400 block">待补挂单 / 已补齐</span>
                  <span className="font-mono text-gray-800 dark:text-gray-200">
                    {po.pending_qty} /{" "}
                    <span className="text-[#008a52] dark:text-[#00c076] font-semibold">
                      {po.filled_limit_qty}
                    </span>
                  </span>
                </div>
              </div>

              {po.error_message && (
                <div className="text-xs text-gray-600 dark:text-gray-300 bg-surface-subtle border border-surface-border rounded-lg p-2 break-words">
                  {po.error_message}
                </div>
              )}

              <div className="pt-2 border-t border-surface-border flex items-center justify-between text-[11px] font-mono text-gray-500 dark:text-gray-400">
                <span className="inline-flex items-center gap-1">
                  <Clock className="w-3 h-3 text-gray-400 shrink-0" />
                  过期 {formatGMT8DateTime(po.expire_at)}
                </span>
              </div>
            </div>
          ))
        )}
      </div>
    );
  }

  const numberedOrders = toRollingList(orders, COPY_ORDERS_ROLLING_LIMIT);

  return (
    <div className="bg-surface rounded-2xl border border-surface-border shadow-sm overflow-hidden">
      <div
        className={`px-4 py-2.5 bg-surface-subtle flex items-center justify-between gap-2 ${
          ordersOpen ? "border-b border-surface-border" : ""
        }`}
      >
        <div className="flex items-center gap-2 min-w-0">
          <span className="text-xs font-bold text-gray-900 dark:text-white">
            执行流水 ({numberedOrders.length})
          </span>
          <span className="text-[11px] font-mono text-gray-400">
            滚动保留 {COPY_ORDERS_ROLLING_LIMIT} 条
          </span>
        </div>
        <button
          type="button"
          aria-expanded={ordersOpen}
          onClick={() => setOrdersOpen((prev) => !prev)}
          className="inline-flex items-center gap-1 px-2.5 py-1 rounded-lg border border-surface-border bg-surface hover:bg-surface-hover text-[11px] font-semibold text-gray-600 dark:text-gray-300 transition-colors shrink-0"
        >
          <span>{ordersOpen ? "折叠" : "展开"}</span>
          <ChevronDown
            className={`w-3.5 h-3.5 transition-transform duration-200 ${
              ordersOpen ? "rotate-180" : ""
            }`}
          />
        </button>
      </div>

      <GlassAccordion open={ordersOpen}>
        {loading ? (
          <div className="p-6 text-center text-xs text-gray-400">加载中...</div>
        ) : numberedOrders.length === 0 ? (
          <div className="p-6 text-center text-xs text-gray-500 dark:text-gray-400">
            暂无执行记录
          </div>
        ) : (
          <div
            data-no-ptr="true"
            className="max-h-[360px] sm:max-h-[420px] overflow-y-auto overscroll-contain grid grid-cols-1 md:grid-cols-2 gap-2.5 p-3"
          >
            {numberedOrders.map(({ seq, item: o }) => (
              <div
                key={o.id}
                className="rounded-xl border border-surface-border bg-surface-subtle/40 p-3 space-y-2 text-xs"
              >
                <div className="flex items-center justify-between gap-2">
                  <div className="flex items-center gap-2 min-w-0 flex-wrap">
                    <span className="font-mono text-xs font-bold text-gray-400 shrink-0">
                      #{seq}
                    </span>
                    <span className="px-1.5 py-0.5 rounded text-[11px] font-mono font-bold bg-surface-hover text-gray-800 dark:text-gray-200 border border-surface-border">
                      {o.action}
                    </span>
                    <span className="font-mono font-extrabold text-sm text-gray-900 dark:text-white">
                      {o.binance_symbol}
                    </span>
                    {o.trader_nick_name && (
                      <span className="px-1.5 py-0.5 rounded text-[10px] font-mono bg-surface-subtle border border-surface-border text-gray-500 dark:text-gray-300 truncate max-w-[110px]">
                        #{o.trader_slot_no ?? o.trader_id} {o.trader_nick_name}
                      </span>
                    )}
                  </div>
                  <span
                    className={`px-2 py-0.5 rounded text-[11px] font-mono font-semibold shrink-0 ${getOrderStatusClass(
                      o.status
                    )}`}
                  >
                    {o.status}
                  </span>
                </div>

                <div className="flex items-center justify-between font-mono text-gray-700 dark:text-gray-300">
                  <span>
                    {o.side} · 数量 {o.quantity}
                  </span>
                  <span className="font-bold text-gray-900 dark:text-white">
                    均价 {o.price || "-"}
                  </span>
                </div>

                {o.error_message && (
                  <div className="text-[11px] text-gray-600 dark:text-gray-300 bg-surface border border-surface-border rounded-lg p-2 break-words leading-relaxed">
                    {o.error_message}
                  </div>
                )}

                <div className="pt-1.5 border-t border-surface-border flex items-center gap-1 text-[11px] font-mono text-gray-500 dark:text-gray-400">
                  <Clock className="w-3 h-3 text-gray-400 shrink-0" />
                  <span>{formatGMT8DateTime(o.created_at)}</span>
                </div>
              </div>
            ))}
          </div>
        )}
      </GlassAccordion>
    </div>
  );
}
