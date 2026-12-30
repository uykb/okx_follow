import { useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { api } from "@/lib/api";
import { DailyPnlPoint, TraderDimensionScores } from "@/types";
import { useSpringIndicator } from "@/components/motion/useSpringIndicator";

const RADAR_LABELS = ["胜率", "盈亏比", "稳健", "滑点", "节奏", "活跃"];

function RadarChart({ dims }: { dims: TraderDimensionScores }) {
  const values = [
    dims.win_rate,
    dims.profit_factor,
    dims.stability,
    dims.slippage_friendliness,
    dims.holding_discipline,
    dims.activity,
  ];
  const cx = 64;
  const cy = 60;
  const r = 40;
  const pt = (idx: number, ratio: number) => {
    const angle = (Math.PI * 2 * idx) / 6 - Math.PI / 2;
    return [cx + Math.cos(angle) * r * ratio, cy + Math.sin(angle) * r * ratio];
  };
  const ring = (ratio: number) =>
    Array.from({ length: 6 }, (_, i) => pt(i, ratio).map((v) => v.toFixed(1)).join(",")).join(" ");
  const poly = values
    .map((v, i) => pt(i, Math.max(0.08, Math.min(1, v / 100))).map((n) => n.toFixed(1)).join(","))
    .join(" ");

  return (
    <svg viewBox="0 0 128 120" className="w-28 h-24 shrink-0">
      {[0.33, 0.66, 1].map((lvl) => (
        <polygon
          key={lvl}
          points={ring(lvl)}
          fill="none"
          stroke="currentColor"
          strokeOpacity={0.14}
          strokeWidth={1}
        />
      ))}
      <polygon
        points={poly}
        fill="#00c076"
        fillOpacity={0.22}
        stroke="#00c076"
        strokeWidth={1.6}
      />
      {RADAR_LABELS.map((label, i) => {
        const [x, y] = pt(i, 1.24);
        return (
          <text
            key={label}
            x={x}
            y={y + 3}
            textAnchor="middle"
            fontSize={8.5}
            fill="currentColor"
            opacity={0.6}
          >
            {label}
          </text>
        );
      })}
    </svg>
  );
}

function DailyPnlBars({ points }: { points: DailyPnlPoint[] }) {
  if (points.length === 0) {
    return <div className="h-20 flex items-center justify-center text-xs text-gray-400">暂无数据</div>;
  }
  const maxAbs = Math.max(...points.map((p) => Math.abs(p.pnl)), 1);
  return (
    <div className="h-24 flex items-end gap-1 pt-2">
      {points.map((p) => {
        const pct = Math.max(8, (Math.abs(p.pnl) / maxAbs) * 100);
        const pos = p.pnl >= 0;
        return (
          <div key={p.date} className="flex-1 flex flex-col items-center justify-end h-full min-w-[6px]" title={`${p.date}: ${p.pnl >= 0 ? "+" : ""}${p.pnl}U`}>
            <div
              style={{ height: `${pct}%` }}
              className={`w-full max-w-[18px] rounded-t ${
                pos ? "bg-[#00c076]" : "bg-[#f6465d]"
              }`}
            />
          </div>
        );
      })}
    </div>
  );
}

export function AnalyticsPage() {
  const [days, setDays] = useState<number>(30);
  const daysSpring = useSpringIndicator<HTMLDivElement>(days);

  const { data: overview } = useQuery({
    queryKey: ["analyticsOverview", days],
    queryFn: () => api.getAnalyticsOverview(days),
  });

  const { data: traders = [] } = useQuery({
    queryKey: ["analyticsTraders", days],
    queryFn: () => api.getTraderScores(days),
  });

  return (
    <div className="space-y-4">
      <div className="flex items-center justify-end">
        <div
          ref={daysSpring.containerRef}
          role="tablist"
          aria-label="归因时间窗口"
          className="relative inline-flex items-center gap-1 p-1 rounded-xl bg-surface border border-surface-border text-xs"
        >
          {daysSpring.ready && (
            <span
              aria-hidden="true"
              style={daysSpring.indicatorStyle}
              className={`pointer-events-none absolute top-0 left-0 rounded-lg bg-black dark:bg-white shadow-sm ${
                daysSpring.animate ? "motion-spring-pill" : ""
              }`}
            />
          )}
          {[7, 30, 90].map((d) => (
            <button
              key={d}
              ref={daysSpring.registerItem(d)}
              type="button"
              role="tab"
              aria-selected={days === d}
              onClick={() => setDays(d)}
              className={`relative z-10 px-3 py-1 rounded-lg font-mono font-semibold transition-colors ${
                days === d
                  ? daysSpring.ready
                    ? "text-white dark:text-black"
                    : "bg-black text-white dark:bg-white dark:text-black shadow-sm"
                  : "text-gray-600 dark:text-gray-300 hover:text-gray-900 dark:hover:text-white"
              }`}
            >
              {d}D
            </button>
          ))}
        </div>
      </div>

      <div className="grid grid-cols-2 sm:grid-cols-4 gap-2.5 text-xs">
        <div className="bg-surface rounded-xl border border-surface-border p-3">
          <span className="text-[11px] text-gray-400 block">已实现盈亏</span>
          <span
            className={`font-mono font-bold text-base ${
              (overview?.total_realized_pnl ?? 0) >= 0
                ? "text-[#008a52] dark:text-[#00c076]"
                : "text-[#f6465d]"
            }`}
          >
            {overview
              ? `${overview.total_realized_pnl >= 0 ? "+" : ""}${overview.total_realized_pnl.toFixed(2)}U`
              : "--"}
          </span>
        </div>
        <div className="bg-surface rounded-xl border border-surface-border p-3">
          <span className="text-[11px] text-gray-400 block">胜率</span>
          <span className="font-mono font-bold text-base text-gray-900 dark:text-white">
            {overview ? `${overview.win_rate_pct.toFixed(1)}%` : "--"}
          </span>
        </div>
        <div className="bg-surface rounded-xl border border-surface-border p-3">
          <span className="text-[11px] text-gray-400 block">平均滑点</span>
          <span className="font-mono font-bold text-base text-gray-900 dark:text-white">
            {overview ? `${overview.avg_slippage_bps.toFixed(1)} bps` : "--"}
          </span>
        </div>
        <div className="bg-surface rounded-xl border border-surface-border p-3">
          <span className="text-[11px] text-gray-400 block">盈亏比</span>
          <span className="font-mono font-bold text-base text-gray-900 dark:text-white">
            {overview ? overview.profit_factor.toFixed(2) : "--"}
          </span>
        </div>
      </div>

      <div className="bg-surface rounded-xl border border-surface-border p-4 space-y-2">
        <div className="flex items-center justify-between text-xs font-semibold text-gray-900 dark:text-white">
          <span>每日盈亏</span>
          <span className="font-mono text-[11px] text-gray-400">
            {overview ? `${overview.win_trades}W / ${overview.loss_trades}L` : ""}
          </span>
        </div>
        <DailyPnlBars points={overview?.daily_pnl || []} />
      </div>

      <div className="grid grid-cols-1 md:grid-cols-2 gap-3">
        {traders.map((t) => (
          <div
            key={t.trader_id}
            className="bg-surface rounded-xl border border-surface-border p-3.5 flex items-center justify-between gap-3"
          >
            <div className="min-w-0 space-y-1.5 flex-1">
              <div className="flex items-center gap-1.5">
                <span className="font-bold text-sm text-gray-900 dark:text-white truncate">
                  {t.nick_name || t.unique_code.slice(-6)}
                </span>
                <span className="px-1.5 py-0.5 rounded text-[10px] font-mono uppercase bg-surface-subtle border border-surface-border text-gray-500">
                  {t.exchange}
                </span>
              </div>
              <div className="font-mono text-xl font-extrabold text-gray-900 dark:text-white">
                {t.overall_score.toFixed(1)}
              </div>
              <div className="text-[11px] font-mono text-gray-500 dark:text-gray-400 space-y-0.5">
                <div
                  className={
                    t.realized_pnl >= 0
                      ? "text-[#008a52] dark:text-[#00c076]"
                      : "text-[#f6465d]"
                  }
                >
                  {t.realized_pnl >= 0 ? "+" : ""}
                  {t.realized_pnl.toFixed(2)}U · {t.win_rate_pct.toFixed(0)}%
                </div>
                <div>滑点 {t.avg_slippage_bps.toFixed(1)} bps</div>
              </div>
            </div>
            <RadarChart dims={t.dimensions} />
          </div>
        ))}
      </div>

      {overview?.symbol_breakdown && overview.symbol_breakdown.length > 0 && (
        <div className="bg-surface rounded-xl border border-surface-border p-4 space-y-2">
          <div className="flex items-center justify-between text-xs font-semibold text-gray-900 dark:text-white">
            <span>标的归因</span>
            {overview.latency_p50_ms != null && overview.latency_p95_ms != null && (
              <span className="font-mono text-[11px] text-gray-400">
                P50 {Math.round(overview.latency_p50_ms)}ms / P95 {Math.round(overview.latency_p95_ms)}ms
              </span>
            )}
          </div>
          <div className="divide-y divide-surface-border">
            {overview.symbol_breakdown.slice(0, 6).map((sb) => (
              <div
                key={sb.symbol}
                className="py-1.5 flex items-center justify-between gap-2 text-xs font-mono"
              >
                <span className="font-semibold text-gray-900 dark:text-white">
                  {sb.symbol}
                </span>
                <div className="flex items-center gap-3">
                  <span className="text-[11px] text-gray-400">
                    {sb.trades}笔 · {sb.win_rate_pct.toFixed(0)}%
                  </span>
                  <span
                    className={
                      sb.realized_pnl >= 0
                        ? "font-bold text-[#008a52] dark:text-[#00c076]"
                        : "font-bold text-[#f6465d]"
                    }
                  >
                    {sb.realized_pnl >= 0 ? "+" : ""}
                    {sb.realized_pnl.toFixed(2)}U
                  </span>
                </div>
              </div>
            ))}
          </div>
        </div>
      )}
    </div>
  );
}
