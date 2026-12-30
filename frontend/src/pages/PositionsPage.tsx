import { useEffect, useMemo, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { useSearchParams } from "react-router-dom";
import { api } from "@/lib/api";
import { useSseAwareInterval } from "@/lib/useStateDeltaSync";
import {
  ArrowDownRight,
  ArrowUpRight,
  ChevronDown,
  ChevronUp,
  FileJson,
  Layers,
  List,
  User,
} from "lucide-react";
import { formatGMT8DateTime, formatGMT8ShortDate } from "@/lib/date";
import { Position } from "@/types";
import { BottomSheet } from "@/components/BottomSheet";
import { GlassSelect } from "@/components/motion/GlassSelect";
import { GlassAccordion } from "@/components/motion/GlassAccordion";
import { CopyActionButton } from "@/components/motion/CopyActionButton";
import { useSpringIndicator } from "@/components/motion/useSpringIndicator";

function formatContractName(instId: string): string {
  if (!instId) return "-";
  if (instId.endsWith("-SWAP")) {
    const base = instId.replace("-SWAP", "").replace("-", "");
    return `${base} 永续`;
  }
  if (instId.endsWith("USDT") || instId.endsWith("USDC")) {
    return `${instId} 永续`;
  }
  return instId;
}

function getPosCcy(instId: string, raw?: any): string {
  if (raw?.posCcy) return raw.posCcy;
  if (!instId) return "USDT";
  if (instId.includes("-")) {
    return instId.split("-")[0] || "标的";
  }
  return instId.replace(/(USDT|USDC)$/, "") || instId;
}

function toFiniteNumber(v: unknown): number | null {
  if (v === undefined || v === null) return null;
  const s = String(v).trim();
  if (s === "") return null;
  const n = Number(s);
  return Number.isFinite(n) ? n : null;
}

function getPositionDetails(pos: Position) {
  const raw = pos.raw_data || {};
  const isClosed = pos.sub_pos_status?.toLowerCase() === "closed";
  const isLong =
    pos.pos_side.toLowerCase() === "long" ||
    (pos.pos_side.toLowerCase() === "net" && parseFloat(raw.subPos || "0") >= 0);

  const sideText = isLong ? "多" : "空";
  const marginModeText = pos.margin_mode?.toLowerCase() === "cross" ? "全仓" : "逐仓";
  const lever = parseFloat(pos.leverage || raw.lever || "1");
  const leverText = `${lever}x`;
  const instDisplayName = formatContractName(pos.inst_id);
  const posCcy = getPosCcy(pos.inst_id, raw);

  const rawPosSize =
    raw.pos !== undefined
      ? parseFloat(String(raw.pos))
      : raw.subPos !== undefined
      ? Math.abs(parseFloat(String(raw.subPos)))
      : NaN;
  const posSizeNum = Number.isFinite(rawPosSize) ? rawPosSize : 0;
  const posSize = Number.isFinite(rawPosSize)
    ? rawPosSize.toLocaleString(undefined, {
        minimumFractionDigits: 0,
        maximumFractionDigits: Math.abs(rawPosSize) > 0 && Math.abs(rawPosSize) < 0.01 ? 6 : 4,
      })
    : "-";

  const openAvgPxNum = parseFloat(pos.open_avg_px || raw.openAvgPx || raw.avgPx || "0");
  const openAvgPxText =
    openAvgPxNum > 0
      ? openAvgPxNum.toLocaleString(undefined, {
          minimumFractionDigits: 2,
          maximumFractionDigits: 4,
        })
      : "-";

  const markPxNum = isClosed
    ? toFiniteNumber(raw.closePx ?? raw.avgClosePrice ?? raw.markPx ?? raw.last)
    : toFiniteNumber(raw.markPx ?? raw.last);
  const markPxText =
    markPxNum !== null
      ? markPxNum.toLocaleString(undefined, {
          minimumFractionDigits: 2,
          maximumFractionDigits: 4,
        })
      : "-";

  let marginNum: number | null = toFiniteNumber(raw.margin);
  if (marginNum === null && lever > 0) {
    const notional = toFiniteNumber(raw.notionalUsd);
    if (notional !== null) {
      marginNum = notional / lever;
    }
  }
  const marginText =
    marginNum !== null
      ? marginNum.toLocaleString(undefined, {
          minimumFractionDigits: 2,
          maximumFractionDigits: 2,
        })
      : "-";

  const uplNum = toFiniteNumber(raw.upl ?? raw.pnl ?? raw.closingPnl);

  let uplRatioNum: number | null = toFiniteNumber(raw.uplRatio ?? raw.roi);
  if (uplRatioNum === null && uplNum !== null && marginNum && marginNum > 0) {
    uplRatioNum = uplNum / marginNum;
  }

  const closedTimeRaw = toFiniteNumber(raw.closedTime);
  const closedTime = closedTimeRaw !== null && closedTimeRaw > 0 ? closedTimeRaw : null;

  const uplText =
    uplNum !== null
      ? `${uplNum >= 0 ? "+" : ""}${uplNum.toLocaleString(undefined, {
          minimumFractionDigits: 2,
          maximumFractionDigits: 2,
        })}`
      : "-";

  const uplRatioText =
    uplRatioNum !== null
      ? `${uplRatioNum >= 0 ? "+" : ""}${(uplRatioNum * 100).toFixed(2)}%`
      : "-";

  const isProfit = uplNum !== null ? uplNum >= 0 : uplRatioNum !== null ? uplRatioNum >= 0 : true;

  return {
    raw,
    isClosed,
    closedTime,
    isLong,
    sideText,
    marginModeText,
    leverText,
    instDisplayName,
    posCcy,
    posSize,
    posSizeNum,
    openAvgPxText,
    markPxText,
    marginText,
    uplNum,
    uplText,
    uplRatioText,
    isProfit,
  };
}

interface MergedPositionGroup {
  key: string;
  inst_id: string;
  pos_side: string;
  instDisplayName: string;
  isLong: boolean;
  sideText: string;
  marginModeText: string;
  leverText: string;
  posCcy: string;
  totalPosSize: number;
  totalPosSizeText: string;
  openAvgPxText: string;
  markPxText: string;
  totalMargin: number;
  marginText: string;
  totalUpl: number;
  uplText: string;
  uplRatioText: string;
  isProfit: boolean;
  subPositionsCount: number;
  latestOpenTime: number;
  subPositions: Position[];
}

export function PositionsPage() {
  const [searchParams] = useSearchParams();
  const tradersInterval = useSseAwareInterval({
    fallbackMs: 5_000,
    connectedMs: 60_000,
  });
  const initialTraderId = searchParams.get("traderId");

  const [selectedTraderId, setSelectedTraderId] = useState<number | null>(
    initialTraderId ? parseInt(initialTraderId) : null
  );
  const [filterStatus, setFilterStatus] = useState<string>("open");
  const [displayMode, setDisplayMode] = useState<"summary" | "detail">("summary");
  const [expandedKeys, setExpandedKeys] = useState<Record<string, boolean>>({});
  const [inspectingRaw, setInspectingRaw] = useState<Record<string, any> | null>(null);

  const statusSpring = useSpringIndicator<HTMLDivElement>(filterStatus);
  const modeSpring = useSpringIndicator<HTMLDivElement>(displayMode);

  const toggleExpand = (key: string) => {
    setExpandedKeys((prev) => ({ ...prev, [key]: !prev[key] }));
  };

  const { data: tradersData } = useQuery({
    queryKey: ["traders"],
    queryFn: () => api.getTraders({ page: 1, page_size: 100 }),
    refetchInterval: tradersInterval,
  });

  const traders = tradersData?.items || [];
  const currentTraderId = selectedTraderId || (traders[0] ? traders[0].id : null);
  const currentTrader = traders.find((t) => t.id === currentTraderId);
  const positionsInterval = useSseAwareInterval({
    enabled: !!currentTraderId,
    fallbackMs: 3_000,
    connectedMs: 30_000,
  });

  const { data: positionsData, isLoading } = useQuery({
    queryKey: ["positions", currentTraderId, filterStatus],
    queryFn: () =>
      currentTraderId ? api.getTraderPositions(currentTraderId, filterStatus) : null,
    enabled: !!currentTraderId,
    refetchInterval: positionsInterval,
  });

  const positions = positionsData?.positions || [];

  const mergedPositions = useMemo<MergedPositionGroup[]>(() => {
    const groups: Record<string, MergedPositionGroup> = {};
    for (const pos of positions) {
      const d = getPositionDetails(pos);
      const sideKey = pos.pos_side?.toLowerCase() || "long";
      const groupKey = `${pos.inst_id}_${sideKey}`;
      const posSizeNum = d.posSizeNum || 1;
      const marginNum = parseFloat(d.marginText.replace(/,/g, "")) || 0;
      const uplNum = d.uplNum || 0;

      if (!groups[groupKey]) {
        groups[groupKey] = {
          key: groupKey,
          inst_id: pos.inst_id,
          pos_side: pos.pos_side,
          instDisplayName: d.instDisplayName,
          isLong: d.isLong,
          sideText: d.sideText,
          marginModeText: d.marginModeText,
          leverText: d.leverText,
          posCcy: d.posCcy,
          totalPosSize: 0,
          totalPosSizeText: "",
          openAvgPxText: "",
          markPxText: d.markPxText,
          totalMargin: 0,
          marginText: "",
          totalUpl: 0,
          uplText: "",
          uplRatioText: "",
          isProfit: true,
          subPositionsCount: 0,
          latestOpenTime: pos.open_time,
          subPositions: [],
        };
      }

      const g = groups[groupKey];
      g.subPositions.push(pos);
      g.subPositionsCount += 1;
      g.totalPosSize += posSizeNum;
      g.totalMargin += marginNum;
      g.totalUpl += uplNum;
      if (pos.open_time > g.latestOpenTime) g.latestOpenTime = pos.open_time;
    }

    return Object.values(groups).map((g) => {
      let weightedPxSum = 0;
      for (const p of g.subPositions) {
        const d = getPositionDetails(p);
        const size = d.posSizeNum || 1;
        const px = parseFloat(p.open_avg_px) || 0;
        weightedPxSum += size * px;
      }
      const weightedAvgPx = g.totalPosSize > 0 ? weightedPxSum / g.totalPosSize : 0;
      const uplRatio = g.totalMargin > 0 ? g.totalUpl / g.totalMargin : 0;
      const isProfit = g.totalUpl >= 0;

      return {
        ...g,
        totalPosSizeText: g.totalPosSize.toLocaleString(undefined, {
          minimumFractionDigits: 0,
          maximumFractionDigits: 4,
        }),
        openAvgPxText:
          weightedAvgPx > 0
            ? weightedAvgPx.toLocaleString(undefined, {
                minimumFractionDigits: 2,
                maximumFractionDigits: 4,
              })
            : "-",
        marginText: g.totalMargin.toLocaleString(undefined, {
          minimumFractionDigits: 2,
          maximumFractionDigits: 2,
        }),
        uplText: `${isProfit ? "+" : ""}${g.totalUpl.toLocaleString(undefined, {
          minimumFractionDigits: 2,
          maximumFractionDigits: 2,
        })}`,
        uplRatioText: `${isProfit ? "+" : ""}${(uplRatio * 100).toFixed(2)}%`,
        isProfit,
      };
    });
  }, [positions]);

  return (
    <div className="space-y-4 md:space-y-6">
      <div className="bg-surface rounded-2xl border border-surface-border p-4 md:p-5 shadow-sm space-y-4">
        <div className="flex flex-col sm:flex-row sm:items-center justify-between gap-3">
          <div className="flex items-center space-x-3">
            <div className="w-12 h-12 rounded-full bg-gradient-to-tr from-neutral-900 to-neutral-700 dark:from-neutral-700 dark:to-neutral-500 flex items-center justify-center text-white shadow shrink-0">
              <User className="w-6 h-6 text-white" />
            </div>
            <div>
              <div className="flex items-center gap-2">
                <h1 className="text-lg md:text-xl font-extrabold text-gray-900 dark:text-white">
                  {currentTrader?.nick_name || currentTrader?.unique_code || "交易员"}
                </h1>
                <span className="px-1.5 py-0.5 rounded text-[10px] font-mono uppercase bg-surface-hover text-gray-600 dark:text-gray-300 border border-surface-border">
                  {currentTrader?.exchange === "binance_lead"
                    ? "BINANCE"
                    : currentTrader?.exchange || "OKX"}
                </span>
                {currentTrader?.is_active && (
                  <span
                    className="w-2 h-2 rounded-full bg-crypto-long animate-pulse shadow-[0_0_6px_#00c076]"
                    title="轮询监控中"
                  />
                )}
              </div>
            </div>
          </div>

          {traders.length > 1 && (
            <GlassSelect
              value={currentTraderId || ""}
              ariaLabel="切换交易员"
              className="w-full sm:w-56"
              options={traders.map((t) => ({
                value: t.id,
                label: t.nick_name || t.unique_code,
                meta: `${t.active_position_count || 0} 仓`,
              }))}
              onChange={(val) => setSelectedTraderId(parseInt(val, 10))}
            />
          )}
        </div>

        <div className="flex items-center justify-between gap-2 border-t border-surface-border pt-3">
          <div
            ref={statusSpring.containerRef}
            className="relative inline-flex items-center gap-1 bg-surface-subtle p-1 rounded-xl border border-surface-border shrink-0"
          >
            <span
              aria-hidden="true"
              className={`pointer-events-none absolute top-0 left-0 rounded-lg bg-black dark:bg-white shadow-sm ${
                statusSpring.animate ? "motion-spring-pill" : ""
              }`}
              style={statusSpring.indicatorStyle}
            />
            <button
              ref={statusSpring.registerItem("open")}
              type="button"
              onClick={() => setFilterStatus("open")}
              className={`relative z-10 px-2.5 sm:px-3.5 py-1.5 rounded-lg text-xs md:text-sm font-bold whitespace-nowrap transition-colors flex items-center gap-1.5 ${
                filterStatus === "open"
                  ? "text-white dark:text-black"
                  : "text-gray-500 dark:text-gray-400 hover:text-black dark:hover:text-white"
              }`}
            >
              <span>当前</span>
              <span
                className={`text-[11px] px-1.5 py-0.2 rounded-full font-mono ${
                  filterStatus === "open"
                    ? "bg-neutral-800 text-white dark:bg-gray-200 dark:text-black"
                    : "bg-surface-hover text-gray-600 dark:text-gray-300"
                }`}
              >
                {currentTrader?.active_position_count || positions.length || 0}
              </span>
            </button>
            <button
              ref={statusSpring.registerItem("all")}
              type="button"
              onClick={() => setFilterStatus("all")}
              className={`relative z-10 px-2.5 sm:px-3.5 py-1.5 rounded-lg text-xs md:text-sm font-bold whitespace-nowrap transition-colors ${
                filterStatus === "all"
                  ? "text-white dark:text-black"
                  : "text-gray-500 dark:text-gray-400 hover:text-black dark:hover:text-white"
              }`}
            >
              历史
            </button>
          </div>

          {filterStatus === "open" && positions.length > 0 && (
            <div
              ref={modeSpring.containerRef}
              className="relative flex items-center bg-surface-subtle p-0.5 sm:p-1 rounded-xl border border-surface-border shrink-0"
            >
              <span
                aria-hidden="true"
                className={`pointer-events-none absolute top-0 left-0 rounded-lg bg-surface shadow-sm border border-surface-border/70 ${
                  modeSpring.animate ? "motion-spring-pill" : ""
                }`}
                style={modeSpring.indicatorStyle}
              />
              <button
                ref={modeSpring.registerItem("summary")}
                type="button"
                onClick={() => setDisplayMode("summary")}
                className={`relative z-10 px-2 sm:px-3 py-1 rounded-lg text-xs font-bold whitespace-nowrap transition-colors flex items-center gap-1 ${
                  displayMode === "summary"
                    ? "text-black dark:text-white"
                    : "text-gray-500 dark:text-gray-400 hover:text-black dark:hover:text-white"
                }`}
              >
                <Layers className="w-3 h-3 sm:w-3.5 sm:h-3.5 shrink-0" />
                <span>汇总</span>
                <span className="text-[10px] font-mono bg-surface-hover text-gray-700 dark:text-gray-300 px-1.5 rounded-full">
                  {mergedPositions.length}
                </span>
              </button>
              <button
                ref={modeSpring.registerItem("detail")}
                type="button"
                onClick={() => setDisplayMode("detail")}
                className={`relative z-10 px-2 sm:px-3 py-1 rounded-lg text-xs font-bold whitespace-nowrap transition-colors flex items-center gap-1 ${
                  displayMode === "detail"
                    ? "text-black dark:text-white"
                    : "text-gray-500 dark:text-gray-400 hover:text-black dark:hover:text-white"
                }`}
              >
                <List className="w-3 h-3 sm:w-3.5 sm:h-3.5 shrink-0" />
                <span>明细</span>
                <span className="text-[10px] font-mono bg-surface-hover text-gray-700 dark:text-gray-300 px-1.5 rounded-full">
                  {positions.length}
                </span>
              </button>
            </div>
          )}
        </div>
      </div>

      {/* Unified Responsive Cards */}
      <div className="grid grid-cols-1 md:grid-cols-2 gap-3">
        {isLoading ? (
          <div className="md:col-span-2 bg-surface p-8 rounded-2xl border border-surface-border text-center text-gray-400 text-sm">
            持仓状态加载中...
          </div>
        ) : positions.length === 0 ? (
          <div className="md:col-span-2 bg-surface p-10 rounded-2xl border border-surface-border text-center text-gray-400 text-sm">
            当前交易员暂无活动持仓。
          </div>
        ) : displayMode === "summary" && filterStatus === "open" ? (
          mergedPositions.map((g) => {
            const isExpanded = !!expandedKeys[g.key];
            return (
              <div
                key={g.key}
                className="bg-surface rounded-2xl border border-surface-border p-4 shadow-sm space-y-3"
              >
                <div className="flex items-start justify-between">
                  <div>
                    <div className="flex items-center gap-2 flex-wrap">
                      <h2 className="font-extrabold text-base text-gray-900 dark:text-white tracking-tight">
                        {g.instDisplayName}
                      </h2>
                      {g.subPositionsCount > 1 && (
                        <span className="px-1.5 py-0.5 rounded text-[10px] font-bold bg-amber-50 dark:bg-amber-500/15 text-amber-700 dark:text-amber-300 border border-amber-200 dark:border-amber-500/30">
                          {g.subPositionsCount} 笔合并
                        </span>
                      )}
                    </div>
                    <div className="flex items-center gap-1.5 mt-1.5 flex-wrap">
                      <span
                        className={`inline-flex items-center gap-0.5 px-1.5 py-0.5 rounded text-[11px] font-bold ${
                          g.isLong
                            ? "bg-[#eafaf3] text-[#008a52] border border-[#a3e9cb] dark:bg-[#00c076]/15 dark:text-[#00c076] dark:border-[#00c076]/30"
                            : "bg-[#fef1f2] text-[#f6465d] border border-[#fed4d8] dark:bg-[#f6465d]/15 dark:border-[#f6465d]/30"
                        }`}
                      >
                        {g.isLong ? (
                          <ArrowUpRight className="w-3 h-3" />
                        ) : (
                          <ArrowDownRight className="w-3 h-3" />
                        )}
                        {g.sideText}
                      </span>
                      <span className="px-1.5 py-0.5 rounded text-[11px] bg-surface-hover text-gray-600 dark:text-gray-300 border border-surface-border font-medium">
                        {g.marginModeText}
                      </span>
                      <span className="px-1.5 py-0.5 rounded text-[11px] font-mono bg-surface-hover text-gray-700 dark:text-gray-200 border border-surface-border font-bold">
                        {g.leverText}
                      </span>
                      <span
                        className="text-gray-400 font-mono text-[11px] ml-1"
                        title={formatGMT8DateTime(g.latestOpenTime)}
                      >
                        {formatGMT8ShortDate(g.latestOpenTime)}
                      </span>
                    </div>
                  </div>
                </div>

                <div className="grid grid-cols-2 gap-2 pt-2 border-t border-surface-border">
                  <div>
                    <span className="text-[11px] text-gray-400 block">收益 (USDT)</span>
                    <span
                      className={`text-xl font-extrabold font-mono ${
                        g.isProfit ? "text-[#008a52] dark:text-[#00c076]" : "text-[#f6465d]"
                      }`}
                    >
                      {g.uplText}
                    </span>
                  </div>
                  <div className="text-right">
                    <span className="text-[11px] text-gray-400 block">收益率</span>
                    <span
                      className={`text-xl font-extrabold font-mono ${
                        g.isProfit ? "text-[#008a52] dark:text-[#00c076]" : "text-[#f6465d]"
                      }`}
                    >
                      {g.uplRatioText}
                    </span>
                  </div>
                </div>

                <div className="grid grid-cols-3 gap-2 pt-2 border-t border-surface-border text-xs">
                  <div>
                    <span className="text-[11px] text-gray-400 block">持仓量 ({g.posCcy})</span>
                    <span className="font-mono font-bold text-gray-900 dark:text-white text-sm mt-0.5 block">
                      {g.totalPosSizeText}
                    </span>
                  </div>
                  <div>
                    <span className="text-[11px] text-gray-400 block">保证金 (USDT)</span>
                    <span className="font-mono font-bold text-gray-900 dark:text-white text-sm mt-0.5 block">
                      {g.marginText}
                    </span>
                  </div>
                  <div className="text-right">
                    <span className="text-[11px] text-gray-400 block">标记价格</span>
                    <span className="font-mono font-bold text-gray-900 dark:text-white text-sm mt-0.5 block">
                      {g.markPxText}
                    </span>
                  </div>
                </div>

                <div className="grid grid-cols-2 gap-2 pt-2 border-t border-surface-border text-xs items-center">
                  <div>
                    <span className="text-[11px] text-gray-400 block">开仓均价 (加权合并)</span>
                    <span className="font-mono font-extrabold text-gray-900 dark:text-white text-base mt-0.5 block">
                      {g.openAvgPxText}
                    </span>
                  </div>
                  {g.subPositionsCount > 1 && (
                    <div className="text-right">
                      <button
                        onClick={() => toggleExpand(g.key)}
                        className="inline-flex items-center gap-1 text-xs font-semibold text-gray-700 dark:text-gray-200 bg-surface-hover hover:bg-gray-200 dark:hover:bg-[#2a303c] px-2.5 py-1.5 rounded-lg border border-surface-border"
                      >
                        <span>
                          {isExpanded ? "收起明细" : `查看 ${g.subPositionsCount} 笔分笔`}
                        </span>
                        {isExpanded ? (
                          <ChevronUp className="w-3.5 h-3.5" />
                        ) : (
                          <ChevronDown className="w-3.5 h-3.5" />
                        )}
                      </button>
                    </div>
                  )}
                </div>

                {g.subPositionsCount > 1 && (
                  <GlassAccordion open={isExpanded}>
                    <div className="mt-3 pt-3 border-t border-surface-border space-y-2 bg-surface-subtle p-3 rounded-xl border">
                      {g.subPositions.map((sub, idx) => {
                        const sd = getPositionDetails(sub);
                        return (
                          <div
                            key={sub.id}
                            className="space-y-1 text-xs py-2 border-b border-surface-border last:border-0"
                          >
                            <div className="flex items-center justify-between gap-2">
                              <div className="min-w-0">
                                <span className="font-mono text-gray-400 text-[10px] mr-1.5">
                                  #{idx + 1}
                                </span>
                                <span className="font-mono font-bold text-gray-900 dark:text-white">
                                  @{sd.openAvgPxText}
                                </span>
                                <span className="text-gray-400 text-[10px] ml-1.5 font-mono">
                                  {sd.posSize} {sd.posCcy}
                                </span>
                              </div>
                              <div className="flex items-center gap-2 shrink-0">
                                <span
                                  className={`font-mono font-bold ${
                                    sd.isProfit ? "text-[#008a52] dark:text-[#00c076]" : "text-[#f6465d]"
                                  }`}
                                >
                                  {sd.uplText} U ({sd.uplRatioText})
                                </span>
                                <button
                                  type="button"
                                  onClick={() => setInspectingRaw(sub.raw_data)}
                                  title="查看原始报文"
                                  aria-label="查看原始报文"
                                  className="text-gray-400 hover:text-black dark:hover:text-white p-0.5"
                                >
                                  <FileJson className="w-3.5 h-3.5" />
                                </button>
                              </div>
                            </div>
                            <div className="flex items-center justify-between text-[10px] font-mono text-gray-400">
                              <span>
                                保证金 {sd.marginText} · 标记 {sd.markPxText}
                              </span>
                              <span title={formatGMT8DateTime(sub.open_time)}>
                                {formatGMT8ShortDate(sub.open_time)}
                              </span>
                            </div>
                          </div>
                        );
                      })}
                    </div>
                  </GlassAccordion>
                )}
              </div>
            );
          })
        ) : (
          positions.map((pos) => {
            const d = getPositionDetails(pos);
            return (
              <div
                key={pos.id}
                className="bg-surface rounded-2xl border border-surface-border p-4 shadow-sm space-y-3"
              >
                <div className="flex items-start justify-between gap-2">
                  <div>
                    <h2 className="font-extrabold text-base text-gray-900 dark:text-white">
                      {d.instDisplayName}
                    </h2>
                    <div className="flex items-center gap-1.5 mt-1.5 flex-wrap">
                      <span
                        className={`inline-flex items-center gap-0.5 px-1.5 py-0.5 rounded text-[11px] font-bold ${
                          d.isLong
                            ? "bg-[#eafaf3] text-[#008a52] border border-[#a3e9cb] dark:bg-[#00c076]/15 dark:text-[#00c076] dark:border-[#00c076]/30"
                            : "bg-[#fef1f2] text-[#f6465d] border border-[#fed4d8] dark:bg-[#f6465d]/15 dark:border-[#f6465d]/30"
                        }`}
                      >
                        {d.sideText}
                      </span>
                      <span className="px-1.5 py-0.5 rounded text-[11px] bg-surface-hover text-gray-600 dark:text-gray-300 border border-surface-border">
                        {d.marginModeText}
                      </span>
                      <span className="px-1.5 py-0.5 rounded text-[11px] font-mono bg-surface-hover text-gray-700 dark:text-gray-200 border border-surface-border font-bold">
                        {d.leverText}
                      </span>
                      {d.isClosed && (
                        <span className="px-1.5 py-0.5 rounded text-[11px] bg-surface-hover text-gray-500 dark:text-gray-400 border border-surface-border font-medium">
                          已平仓
                        </span>
                      )}
                      <span
                        className="text-gray-400 font-mono text-[11px] ml-1"
                        title={
                          d.closedTime
                            ? `开仓 ${formatGMT8DateTime(pos.open_time)} · 平仓 ${formatGMT8DateTime(d.closedTime)}`
                            : formatGMT8DateTime(pos.open_time)
                        }
                      >
                        {formatGMT8ShortDate(pos.open_time)}
                      </span>
                    </div>
                  </div>
                  <button
                    type="button"
                    onClick={() => setInspectingRaw(pos.raw_data)}
                    title="查看原始报文"
                    aria-label="查看原始报文"
                    className="inline-flex items-center gap-1 px-2 py-1.5 rounded-lg bg-surface-hover text-gray-500 dark:text-gray-400 hover:text-black dark:hover:text-white border border-surface-border text-[11px] font-medium shrink-0"
                  >
                    <FileJson className="w-3.5 h-3.5" />
                    <span>JSON</span>
                  </button>
                </div>
                <div className="grid grid-cols-2 gap-2 pt-2 border-t border-surface-border">
                  <div>
                    <span className="text-[11px] text-gray-400 block">
                      {d.isClosed ? "平仓盈亏 (USDT)" : "收益 (USDT)"}
                    </span>
                    <span
                      className={`text-lg font-extrabold font-mono ${
                        d.isProfit ? "text-[#008a52] dark:text-[#00c076]" : "text-[#f6465d]"
                      }`}
                    >
                      {d.uplText}
                    </span>
                  </div>
                  <div className="text-right">
                    <span className="text-[11px] text-gray-400 block">收益率</span>
                    <span
                      className={`text-lg font-extrabold font-mono ${
                        d.isProfit ? "text-[#008a52] dark:text-[#00c076]" : "text-[#f6465d]"
                      }`}
                    >
                      {d.uplRatioText}
                    </span>
                  </div>
                </div>
                <div className="grid grid-cols-2 sm:grid-cols-4 gap-2 pt-2 border-t border-surface-border text-xs">
                  <div className="min-w-0">
                    <span className="text-[11px] text-gray-400 block">
                      {d.isClosed ? `已平仓量 (${d.posCcy})` : `持仓量 (${d.posCcy})`}
                    </span>
                    <span className="font-mono font-bold text-gray-900 dark:text-white truncate block">
                      {d.posSize}
                    </span>
                  </div>
                  <div className="min-w-0">
                    <span className="text-[11px] text-gray-400 block">保证金 (USDT)</span>
                    <span className="font-mono font-semibold text-gray-800 dark:text-gray-200 truncate block">
                      {d.marginText}
                    </span>
                  </div>
                  <div className="min-w-0">
                    <span className="text-[11px] text-gray-400 block">开仓均价</span>
                    <span className="font-mono font-bold text-gray-900 dark:text-white truncate block">
                      {d.openAvgPxText}
                    </span>
                  </div>
                  <div className="min-w-0">
                    <span className="text-[11px] text-gray-400 block">
                      {d.isClosed ? "平仓均价" : "标记价格"}
                    </span>
                    <span className="font-mono font-bold text-gray-900 dark:text-white truncate block">
                      {d.markPxText}
                    </span>
                  </div>
                </div>
              </div>
            );
          })
        )}
      </div>

      <BottomSheet
        open={!!inspectingRaw}
        onClose={() => setInspectingRaw(null)}
        title="原始持仓报文"
        maxWidthClass="sm:max-w-2xl"
      >
        {inspectingRaw && (
          <div className="space-y-4">
            <pre className="p-4 rounded-xl bg-surface-subtle border border-surface-border text-xs font-mono text-gray-800 dark:text-gray-200 overflow-auto max-h-[55dvh] leading-relaxed">
              {JSON.stringify(inspectingRaw, null, 2)}
            </pre>
            <div className="flex items-center justify-end gap-2">
              <CopyActionButton
                text={JSON.stringify(inspectingRaw, null, 2)}
                label="复制 JSON"
                title="复制原始报文"
                successMessage="已复制原始报文"
                className="px-3 py-2 text-xs"
              />
              <button
                type="button"
                onClick={() => setInspectingRaw(null)}
                className="px-4 py-2 bg-black hover:bg-neutral-800 dark:bg-white dark:hover:bg-gray-200 text-white dark:text-black rounded-lg text-xs font-semibold shadow-sm"
              >
                关闭
              </button>
            </div>
          </div>
        )}
      </BottomSheet>
    </div>
  );
}
