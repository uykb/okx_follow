import { Clock } from "lucide-react";
import { formatGMT8DateTime } from "@/lib/date";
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

  return (
    <div className="grid grid-cols-1 md:grid-cols-2 gap-3">
      {loading ? (
        <div className="md:col-span-2 bg-surface p-6 rounded-xl border border-surface-border text-center text-gray-400 text-sm">
          加载中...
        </div>
      ) : orders.length === 0 ? (
        <div className="md:col-span-2 bg-surface p-8 rounded-xl border border-surface-border text-center text-gray-400 text-sm">
          暂无执行记录
        </div>
      ) : (
        orders.map((o) => (
          <div
            key={o.id}
            className="bg-surface rounded-xl border border-surface-border p-4 shadow-sm space-y-2.5"
          >
            <div className="flex items-center justify-between gap-2">
              <div className="flex items-center gap-2 min-w-0 flex-wrap">
                <span className="font-mono text-xs font-bold text-gray-400">#{o.id}</span>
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

            <div className="grid grid-cols-2 gap-2 pt-2 border-t border-surface-border text-xs">
              <div>
                <span className="text-[11px] text-gray-400 block">买卖 / 数量</span>
                <span className="font-mono font-semibold text-gray-900 dark:text-white">
                  {o.side} · {o.quantity}
                </span>
              </div>
              <div className="text-right">
                <span className="text-[11px] text-gray-400 block">成交均价</span>
                <span className="font-mono font-bold text-gray-900 dark:text-white">
                  {o.price || "-"}
                </span>
              </div>
            </div>

            {o.error_message && (
              <div className="text-xs text-gray-600 dark:text-gray-300 bg-surface-subtle border border-surface-border rounded-lg p-2.5 break-words leading-relaxed">
                {o.error_message}
              </div>
            )}

            <div className="pt-2 border-t border-surface-border flex items-center gap-1 text-[11px] font-mono text-gray-500 dark:text-gray-400">
              <Clock className="w-3 h-3 text-gray-400 shrink-0" />
              <span>{formatGMT8DateTime(o.created_at)}</span>
            </div>
          </div>
        ))
      )}
    </div>
  );
}
