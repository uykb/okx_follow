import { Fragment, useEffect, useMemo, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { useSearchParams } from "react-router-dom";
import { api } from "@/lib/api";
import {
  ArrowDownRight,
  ArrowUpRight,
  ChevronDown,
  ChevronRight,
  ChevronUp,
  FileJson,
  Layers,
  List,
  User,
  X,
} from "lucide-react";
import { formatGMT8DateTime, formatGMT8ShortDate } from "@/lib/date";
import { Position } from "@/types";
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
  return instId;
}

function getPosCcy(instId: string, raw?: any): string {
  if (raw?.posCcy) return raw.posCcy;
  if (!instId) return "USDT";
  return instId.split("-")[0] || "标的";
}

function getPositionDetails(pos: Position) {
  const raw = pos.raw_data || {};
  const isLong =
    pos.pos_side.toLowerCase() === "long" ||
    (pos.pos_side.toLowerCase() === "net" && parseFloat(raw.subPos || "0") >= 0);

  const sideText = isLong ? "多" : "空";
  const marginModeText = pos.margin_mode?.toLowerCase() === "cross" ? "全仓" : "逐仓";
  const lever = parseFloat(pos.leverage || raw.lever || "1");
  const leverText = `${lever}x`;
  const instDisplayName = formatContractName(pos.inst_id);
  const posCcy = getPosCcy(pos.inst_id, raw);

  const posSize =
    raw.pos !== undefined
      ? String(raw.pos)
      : raw.subPos !== undefined
      ? String(Math.abs(parseFloat(raw.subPos)))
      : "-";

  const openAvgPxNum = parseFloat(pos.open_avg_px || raw.openAvgPx || raw.avgPx || "0");
  const openAvgPxText =
    openAvgPxNum > 0
      ? openAvgPxNum.toLocaleString(undefined, {
          minimumFractionDigits: 2,
          maximumFractionDigits: 4,
        })
      : "-";

  const markPxNum = raw.markPx
    ? parseFloat(raw.markPx)
    : raw.last
    ? parseFloat(raw.last)
    : null;
  const markPxText =
    markPxNum !== null
      ? markPxNum.toLocaleString(undefined, {
          minimumFractionDigits: 2,
          maximumFractionDigits: 4,
        })
      : "-";

  let marginNum: number | null = null;
  if (raw.margin) {
    marginNum = parseFloat(raw.margin);
  } else if (raw.notionalUsd && lever > 0) {
    marginNum = parseFloat(raw.notionalUsd) / lever;
  }
  const marginText =
    marginNum !== null
      ? marginNum.toLocaleString(undefined, {
          minimumFractionDigits: 2,
          maximumFractionDigits: 2,
        })
      : "-";

  let uplNum: number | null = null;
  if (raw.upl !== undefined && raw.upl !== null && raw.upl !== "") {
    uplNum = parseFloat(raw.upl);
  } else if (raw.pnl !== undefined && raw.pnl !== null && raw.pnl !== "") {
    uplNum = parseFloat(raw.pnl);
  }

  let uplRatioNum: number | null = null;
  if (raw.uplRatio !== undefined && raw.uplRatio !== null && raw.uplRatio !== "") {
    uplRatioNum = parseFloat(raw.uplRatio);
  } else if (uplNum !== null && marginNum && marginNum > 0) {
    uplRatioNum = uplNum / marginNum;
  }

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
    isLong,
    sideText,
    marginModeText,
    leverText,
    instDisplayName,
    posCcy,
    posSize,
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

  useEffect(() => {
    if (!inspectingRaw) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        setInspectingRaw(null);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [inspectingRaw]);

  const toggleExpand = (key: string) => {
    setExpandedKeys((prev) => ({ ...prev, [key]: !prev[key] }));
  };

  const { data: tradersData } = useQuery({
    queryKey: ["traders"],
    queryFn: () => api.getTraders({ page: 1, page_size: 100 }),
    refetchInterval: 3000,
  });

  const traders = tradersData?.items || [];
  const currentTraderId = selectedTraderId || (traders[0] ? traders[0].id : null);
  const currentTrader = traders.find((t) => t.id === currentTraderId);

  const { data: positionsData, isLoading } = useQuery({
    queryKey: ["positions", currentTraderId, filterStatus],
    queryFn: () =>
      currentTraderId ? api.getTraderPositions(currentTraderId, filterStatus) : null,
    enabled: !!currentTraderId,
    refetchInterval: 3000,
  });

  const positions = positionsData?.positions || [];

  const mergedPositions = useMemo<MergedPositionGroup[]>(() => {
    const groups: Record<string, MergedPositionGroup> = {};
    for (const pos of positions) {
      const d = getPositionDetails(pos);
      const sideKey = pos.pos_side?.toLowerCase() || "long";
      const groupKey = `${pos.inst_id}_${sideKey}`;
      const posSizeNum = parseFloat(d.posSize) || 1;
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
        const size = parseFloat(d.posSize) || 1;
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
                  {currentTrader?.exchange || "OKX"}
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

      {/* Mobile View */}
      <div className="md:hidden space-y-3">
        {isLoading ? (
          <div className="bg-surface p-8 rounded-2xl border border-surface-border text-center text-gray-400 text-sm">
            持仓状态加载中...
          </div>
        ) : positions.length === 0 ? (
          <div className="bg-surface p-10 rounded-2xl border border-surface-border text-center text-gray-400 text-sm">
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
                    <div className="flex items-center gap-2">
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
                      <span className="text-gray-400 font-mono text-[11px] ml-1">
                        {formatGMT8ShortDate(g.latestOpenTime)}
                      </span>
                    </div>
                  </div>
                  <span className="px-2 py-0.5 rounded text-[10px] font-mono font-bold uppercase bg-[#eafaf3] text-[#008a52] border border-[#a3e9cb] dark:bg-[#00c076]/15 dark:text-[#00c076] dark:border-[#00c076]/30">
                    汇总
                  </span>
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
                            className="flex items-center justify-between text-xs py-1.5 border-b border-surface-border last:border-0"
                          >
                            <div>
                              <span className="font-mono text-gray-400 text-[10px] mr-1.5">
                                #{idx + 1}
                              </span>
                              <span className="font-mono font-bold text-gray-900 dark:text-white">
                                @{sd.openAvgPxText}
                              </span>
                              <span className="text-gray-400 text-[10px] ml-1">
                                ({sd.posSize} 张)
                              </span>
                            </div>
                            <div className="flex items-center gap-2">
                              <span
                                className={`font-mono font-bold ${
                                  sd.isProfit ? "text-[#008a52] dark:text-[#00c076]" : "text-[#f6465d]"
                                }`}
                              >
                                {sd.uplText} U
                              </span>
                              <button
                                type="button"
                                onClick={() => setInspectingRaw(sub.raw_data)}
                                className="text-gray-400 hover:text-black dark:hover:text-white"
                              >
                                <FileJson className="w-3.5 h-3.5" />
                              </button>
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
                <div className="flex items-start justify-between">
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
                    </div>
                  </div>
                  <button
                    onClick={() => setInspectingRaw(pos.raw_data)}
                    className="p-1.5 rounded-lg bg-surface-hover text-gray-500 dark:text-gray-400 hover:text-black dark:hover:text-white"
                  >
                    <FileJson className="w-4 h-4" />
                  </button>
                </div>
                <div className="grid grid-cols-2 gap-2 pt-2 border-t border-surface-border text-xs">
                  <div>
                    <span className="text-[11px] text-gray-400 block">开仓均价</span>
                    <span className="font-mono font-bold text-gray-900 dark:text-white">
                      {d.openAvgPxText}
                    </span>
                  </div>
                  <div className="text-right">
                    <span className="text-[11px] text-gray-400 block">收益 (USDT)</span>
                    <span
                      className={`font-mono font-bold ${
                        d.isProfit ? "text-[#008a52] dark:text-[#00c076]" : "text-[#f6465d]"
                      }`}
                    >
                      {d.uplText}
                    </span>
                  </div>
                </div>
              </div>
            );
          })
        )}
      </div>

      {/* Desktop Table */}
      <div className="hidden md:block bg-surface rounded-2xl border border-surface-border shadow-sm overflow-hidden">
        <div className="overflow-x-auto">
          <table className="w-full text-left text-sm">
            <thead className="bg-surface-subtle text-gray-500 dark:text-gray-400 text-xs font-semibold uppercase tracking-wider border-b border-surface-border">
              <tr>
                <th className="p-4">标的代码</th>
                <th className="p-4">持仓方向</th>
                <th className="p-4">收益 (USDT)</th>
                <th className="p-4">收益率</th>
                <th className="p-4">持仓量</th>
                <th className="p-4">保证金 (USDT)</th>
                <th className="p-4">开仓均价</th>
                <th className="p-4">标记价格</th>
                <th className="p-4">开仓时间</th>
                <th className="p-4 text-right">OKX 原文</th>
              </tr>
            </thead>
            <tbody className="divide-y divide-surface-border">
              {isLoading ? (
                <tr>
                  <td colSpan={10} className="p-8 text-center text-gray-500 dark:text-gray-400">
                    持仓状态加载中...
                  </td>
                </tr>
              ) : positions.length === 0 ? (
                <tr>
                  <td colSpan={10} className="p-8 text-center text-gray-500 dark:text-gray-400">
                    当前交易员暂无活动持仓。
                  </td>
                </tr>
              ) : displayMode === "summary" && filterStatus === "open" ? (
                mergedPositions.map((g) => {
                  const isExpanded = !!expandedKeys[g.key];
                  return (
                    <Fragment key={g.key}>
                      <tr
                        className="hover:bg-surface-hover/70 transition-colors bg-surface font-medium cursor-pointer"
                        onClick={() => g.subPositionsCount > 1 && toggleExpand(g.key)}
                      >
                        <td className="p-4 font-mono font-bold text-gray-900 dark:text-white">
                          <div className="flex items-center gap-2">
                            {g.subPositionsCount > 1 ? (
                              <button
                                onClick={(e) => {
                                  e.stopPropagation();
                                  toggleExpand(g.key);
                                }}
                                className="p-1 rounded hover:bg-surface-hover text-gray-500 dark:text-gray-400"
                              >
                                {isExpanded ? (
                                  <ChevronDown className="w-4 h-4 text-black dark:text-white" />
                                ) : (
                                  <ChevronRight className="w-4 h-4" />
                                )}
                              </button>
                            ) : (
                              <div className="w-4" />
                            )}
                            <div>
                              <span>{g.instDisplayName}</span>
                              {g.subPositionsCount > 1 && (
                                <span className="ml-2 px-1.5 py-0.5 rounded text-[10px] font-bold bg-amber-50 dark:bg-amber-500/15 text-amber-700 dark:text-amber-300 border border-amber-200 dark:border-amber-500/30">
                                  {g.subPositionsCount} 笔合并
                                </span>
                              )}
                              <span className="block text-[11px] text-gray-400 font-normal">
                                {g.inst_id}
                              </span>
                            </div>
                          </div>
                        </td>
                        <td className="p-4">
                          <div className="flex items-center gap-1.5">
                            <span
                              className={`inline-flex items-center gap-0.5 px-2 py-0.5 rounded text-xs font-bold border ${
                                g.isLong
                                  ? "bg-[#eafaf3] text-[#008a52] border-[#a3e9cb] dark:bg-[#00c076]/15 dark:text-[#00c076] dark:border-[#00c076]/30"
                                  : "bg-[#fef1f2] text-[#f6465d] border-[#fed4d8] dark:bg-[#f6465d]/15 dark:border-[#f6465d]/30"
                              }`}
                            >
                              {g.sideText}
                            </span>
                            <span className="px-1.5 py-0.5 rounded text-[11px] font-mono font-semibold bg-surface-hover text-gray-700 dark:text-gray-200 border border-surface-border">
                              {g.leverText}
                            </span>
                            <span className="px-1.5 py-0.5 rounded text-[10px] font-mono bg-surface-subtle text-gray-500 dark:text-gray-400 border border-surface-border">
                              {g.marginModeText}
                            </span>
                          </div>
                        </td>
                        <td className="p-4 font-mono font-bold">
                          <span
                            className={
                              g.isProfit ? "text-[#008a52] dark:text-[#00c076]" : "text-[#f6465d]"
                            }
                          >
                            {g.uplText}
                          </span>
                        </td>
                        <td className="p-4 font-mono font-bold">
                          <span
                            className={
                              g.isProfit ? "text-[#008a52] dark:text-[#00c076]" : "text-[#f6465d]"
                            }
                          >
                            {g.uplRatioText}
                          </span>
                        </td>
                        <td className="p-4 font-mono font-bold text-gray-900 dark:text-white">
                          {g.totalPosSizeText}{" "}
                          <span className="text-xs text-gray-400 font-normal">{g.posCcy}</span>
                        </td>
                        <td className="p-4 font-mono font-semibold text-gray-800 dark:text-gray-200">
                          {g.marginText}
                        </td>
                        <td className="p-4 font-mono font-extrabold text-gray-900 dark:text-white text-base">
                          {g.openAvgPxText}
                        </td>
                        <td className="p-4 font-mono font-bold text-gray-900 dark:text-white">
                          {g.markPxText}
                        </td>
                        <td
                          className="p-4 text-xs font-mono text-gray-500 dark:text-gray-400"
                          title={formatGMT8DateTime(g.latestOpenTime)}
                        >
                          {formatGMT8ShortDate(g.latestOpenTime)}
                        </td>
                        <td className="p-4 text-right">
                          <span className="px-2 py-0.5 rounded text-[10px] font-mono font-bold uppercase bg-[#eafaf3] text-[#008a52] border border-[#a3e9cb] dark:bg-[#00c076]/15 dark:text-[#00c076] dark:border-[#00c076]/30">
                            汇总
                          </span>
                        </td>
                      </tr>
                      {isExpanded &&
                        g.subPositions.map((sub, idx) => {
                          const sd = getPositionDetails(sub);
                          return (
                            <tr
                              key={sub.id}
                              className="bg-surface-subtle text-xs text-gray-600 dark:text-gray-300 border-l-4 border-l-black/70 dark:border-l-white/60"
                            >
                              <td className="py-2.5 px-4 pl-10 font-mono text-gray-500 dark:text-gray-400">
                                ↳ 分笔 #{idx + 1}
                              </td>
                              <td className="py-2.5 px-4 font-mono text-gray-500 dark:text-gray-400">
                                {sd.sideText} ({sd.leverText})
                              </td>
                              <td
                                className={`py-2.5 px-4 font-mono font-semibold ${
                                  sd.isProfit
                                    ? "text-[#008a52] dark:text-[#00c076]"
                                    : "text-[#f6465d]"
                                }`}
                              >
                                {sd.uplText}
                              </td>
                              <td
                                className={`py-2.5 px-4 font-mono font-semibold ${
                                  sd.isProfit
                                    ? "text-[#008a52] dark:text-[#00c076]"
                                    : "text-[#f6465d]"
                                }`}
                              >
                                {sd.uplRatioText}
                              </td>
                              <td className="py-2.5 px-4 font-mono text-gray-800 dark:text-gray-200">
                                {sd.posSize} {sd.posCcy}
                              </td>
                              <td className="py-2.5 px-4 font-mono text-gray-700 dark:text-gray-300">
                                {sd.marginText}
                              </td>
                              <td className="py-2.5 px-4 font-mono font-bold text-gray-900 dark:text-white">
                                {sd.openAvgPxText}
                              </td>
                              <td className="py-2.5 px-4 font-mono text-gray-700 dark:text-gray-300">
                                {sd.markPxText}
                              </td>
                              <td className="py-2.5 px-4 font-mono text-gray-400">
                                {formatGMT8ShortDate(sub.open_time)}
                              </td>
                              <td className="py-2.5 px-4 text-right">
                                <button
                                  onClick={() => setInspectingRaw(sub.raw_data)}
                                  className="text-gray-400 hover:text-black dark:hover:text-white p-1"
                                >
                                  <FileJson className="w-3.5 h-3.5" />
                                </button>
                              </td>
                            </tr>
                          );
                        })}
                    </Fragment>
                  );
                })
              ) : (
                positions.map((pos) => {
                  const d = getPositionDetails(pos);
                  return (
                    <tr key={pos.id} className="hover:bg-surface-hover/70 transition-colors">
                      <td className="p-4 font-mono font-bold text-gray-900 dark:text-white">
                        {d.instDisplayName}
                        <span className="block text-[11px] text-gray-400 font-normal">
                          {pos.inst_id}
                        </span>
                      </td>
                      <td className="p-4">
                        <div className="flex items-center gap-1.5">
                          <span
                            className={`inline-flex items-center gap-0.5 px-2 py-0.5 rounded text-xs font-bold border ${
                              d.isLong
                                ? "bg-[#eafaf3] text-[#008a52] border-[#a3e9cb] dark:bg-[#00c076]/15 dark:text-[#00c076] dark:border-[#00c076]/30"
                                : "bg-[#fef1f2] text-[#f6465d] border-[#fed4d8] dark:bg-[#f6465d]/15 dark:border-[#f6465d]/30"
                            }`}
                          >
                            {d.sideText}
                          </span>
                          <span className="px-1.5 py-0.5 rounded text-[11px] font-mono font-semibold bg-surface-hover text-gray-700 dark:text-gray-200 border border-surface-border">
                            {d.leverText}
                          </span>
                          <span className="px-1.5 py-0.5 rounded text-[10px] font-mono bg-surface-subtle text-gray-500 dark:text-gray-400 border border-surface-border">
                            {d.marginModeText}
                          </span>
                        </div>
                      </td>
                      <td className="p-4 font-mono font-bold">
                        <span
                          className={
                            d.isProfit ? "text-[#008a52] dark:text-[#00c076]" : "text-[#f6465d]"
                          }
                        >
                          {d.uplText}
                        </span>
                      </td>
                      <td className="p-4 font-mono font-bold">
                        <span
                          className={
                            d.isProfit ? "text-[#008a52] dark:text-[#00c076]" : "text-[#f6465d]"
                          }
                        >
                          {d.uplRatioText}
                        </span>
                      </td>
                      <td className="p-4 font-mono font-bold text-gray-900 dark:text-white">
                        {d.posSize}{" "}
                        <span className="text-xs text-gray-400 font-normal">{d.posCcy}</span>
                      </td>
                      <td className="p-4 font-mono font-semibold text-gray-800 dark:text-gray-200">
                        {d.marginText}
                      </td>
                      <td className="p-4 font-mono font-bold text-gray-900 dark:text-white">
                        {d.openAvgPxText}
                      </td>
                      <td className="p-4 font-mono font-bold text-gray-900 dark:text-white">
                        {d.markPxText}
                      </td>
                      <td
                        className="p-4 text-xs font-mono text-gray-500 dark:text-gray-400"
                        title={formatGMT8DateTime(pos.open_time)}
                      >
                        {formatGMT8ShortDate(pos.open_time)}
                      </td>
                      <td className="p-4 text-right">
                        <button
                          onClick={() => setInspectingRaw(pos.raw_data)}
                          className="inline-flex items-center gap-1 px-2.5 py-1 rounded-lg bg-surface-hover hover:bg-gray-200 dark:hover:bg-[#2a303c] text-xs font-medium text-gray-700 dark:text-gray-200 border border-surface-border"
                        >
                          <FileJson className="w-3.5 h-3.5" />
                          <span>JSON</span>
                        </button>
                      </td>
                    </tr>
                  );
                })
              )}
            </tbody>
          </table>
        </div>
      </div>

      {inspectingRaw && (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center bg-black/60 backdrop-blur-sm p-4"
          onClick={() => setInspectingRaw(null)}
        >
          <div
            className="glass-panel animate-modal-in rounded-2xl max-w-2xl w-full p-5 md:p-6 space-y-4 max-h-[90vh] flex flex-col"
            onClick={(e) => e.stopPropagation()}
          >
            <div className="flex items-center justify-between pb-2 border-b border-surface-border">
              <h2 className="text-base font-bold text-gray-900 dark:text-white flex items-center gap-2">
                <FileJson className="w-4 h-4 text-black dark:text-white" />
                OKX 原始持仓快照报文
              </h2>
              <button
                type="button"
                onClick={() => setInspectingRaw(null)}
                className="text-gray-400 hover:text-gray-700 dark:hover:text-gray-200 p-1"
              >
                <X className="w-5 h-5" />
              </button>
            </div>
            <pre className="p-4 rounded-xl bg-surface-subtle border border-surface-border text-xs font-mono text-gray-800 dark:text-gray-200 overflow-auto flex-1 leading-relaxed">
              {JSON.stringify(inspectingRaw, null, 2)}
            </pre>
            <div className="flex items-center justify-end gap-2 pt-2">
              <CopyActionButton
                text={JSON.stringify(inspectingRaw, null, 2)}
                label="复制 JSON"
                title="复制原始报文"
                successMessage="已复制 OKX 原始报文"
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
        </div>
      )}
    </div>
  );
}
