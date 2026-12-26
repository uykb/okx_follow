import { useEffect, useRef, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  ActionType,
  CandleType,
  Chart,
  DeepPartial,
  KLineData,
  LineType,
  PolygonType,
  Styles,
  TooltipShowRule,
  dispose,
  init,
  registerOverlay,
} from "klinecharts";
import { api, openAuthorizedSseStream } from "@/lib/api";
import { useAppActive } from "@/lib/appVisibility";
import { registerBackHandler } from "@/lib/backStack";
import { setScreenOrientation } from "@/lib/native";
import { useTheme } from "@/lib/theme";
import { emitIsland } from "@/components/motion/DynamicIsland";
import { RollingNumber } from "@/components/motion/RollingNumber";
import { useSpringIndicator } from "@/components/motion/useSpringIndicator";
import { GlassPopover } from "@/components/motion/GlassPopover";
import { SlideToConfirm } from "@/components/motion/SlideToConfirm";
import {
  AlertTriangle,
  CandlestickChart,
  Crosshair,
  Grid3x3,
  Lock,
  Maximize2,
  Minimize2,
  PauseCircle,
  PlayCircle,
  PowerOff,
  RefreshCw,
  ShieldCheck,
  Unlock,
  ZoomIn,
  ZoomOut,
} from "lucide-react";

type MartinConfirmAction = "pause" | "resume" | "emergency_close";

function fmtPrice(v: number | undefined | null): string {
  if (v === undefined || v === null || !Number.isFinite(v) || v <= 0) return "--";
  if (v >= 100) return v.toFixed(2);
  if (v >= 1) return v.toFixed(4);
  return v.toPrecision(4);
}

function fmtSize(v: number | undefined | null): string {
  if (v === undefined || v === null || !Number.isFinite(v) || v === 0) return "--";
  if (Math.abs(v) >= 1000) return v.toLocaleString("en-US", { maximumFractionDigits: 2 });
  if (Math.abs(v) >= 1) return v.toFixed(2);
  return v.toPrecision(4);
}

function getStateDotStyle(state: string, paused: boolean): string {
  if (paused) {
    return "bg-amber-400 shadow-[0_0_6px_#fbbf24]";
  }
  if (state === "CLOSING") {
    return "bg-crypto-short animate-pulse shadow-[0_0_6px_#f6465d]";
  }
  return "bg-crypto-long animate-pulse shadow-[0_0_6px_#00c076]";
}

interface MartinLevelExtendData {
  price: number;
  color: string;
  dashed?: boolean;
  lineWidth?: number;
  label: string;
  tagRight?: boolean;
}

let martinOverlayRegistered = false;
function ensureMartinOverlayRegistered() {
  if (martinOverlayRegistered) return;
  martinOverlayRegistered = true;
  registerOverlay({
    name: "martinLevelLine",
    totalStep: 1,
    lock: true,
    needDefaultPointFigure: false,
    needDefaultXAxisFigure: false,
    needDefaultYAxisFigure: false,
    createPointFigures: ({ bounding, yAxis, overlay, coordinates }) => {
      const ext = (overlay.extendData || {}) as Partial<MartinLevelExtendData>;
      const y =
        yAxis && typeof ext.price === "number"
          ? yAxis.convertToPixel(ext.price)
          : coordinates[0]?.y;
      if (y === undefined || !Number.isFinite(y) || y < 0 || y > bounding.height) {
        return [];
      }
      const color = ext.color || "#3b82f6";
      const lineWidth = ext.lineWidth ?? 1;
      const dashed = Boolean(ext.dashed);
      const figures: Array<{
        type: string;
        attrs: any;
        styles?: any;
        ignoreEvent?: boolean;
      }> = [
        {
          type: "line",
          ignoreEvent: true,
          attrs: {
            coordinates: [
              { x: 0, y },
              { x: bounding.width, y },
            ],
          },
          styles: {
            style: dashed ? LineType.Dashed : LineType.Solid,
            color,
            size: lineWidth,
            dashedValue: [3, 4],
          },
        },
      ];
      if (ext.label) {
        figures.push({
          type: "text",
          ignoreEvent: true,
          attrs: {
            x: bounding.width - 8,
            y: y - 3,
            text: ext.label,
            align: "right",
            baseline: "bottom",
          },
          styles: {
            style: PolygonType.Fill,
            color: "#ffffff",
            size: 10,
            weight: 600,
            backgroundColor: color,
            borderRadius: 4,
            paddingLeft: 5,
            paddingRight: 5,
            paddingTop: 2,
            paddingBottom: 2,
          },
        });
      }
      return figures;
    },
  });
}

function buildChartStyles(theme: string): DeepPartial<Styles> {
  const isDark = theme === "dark";
  const textColor = isDark ? "#9ca3af" : "#6b7280";
  const strongText = isDark ? "#e5e7eb" : "#111827";
  const borderColor = isDark ? "#262c36" : "#e6e8eb";
  const crosshairBg = isDark ? "#1e232b" : "#111827";

  return {
    grid: { show: false },
    candle: {
      type: CandleType.CandleSolid,
      bar: {
        upColor: "#00c076",
        downColor: "#f6465d",
        noChangeColor: "#9ca3af",
        upBorderColor: "#00c076",
        downBorderColor: "#f6465d",
        noChangeBorderColor: "#9ca3af",
        upWickColor: "#00c076",
        downWickColor: "#f6465d",
        noChangeWickColor: "#9ca3af",
      },
      priceMark: {
        show: true,
        high: { show: true, color: textColor, textSize: 10 },
        low: { show: true, color: textColor, textSize: 10 },
        last: {
          show: true,
          upColor: "#00c076",
          downColor: "#f6465d",
          noChangeColor: "#9ca3af",
          line: {
            show: true,
            style: LineType.Dashed,
            size: 1,
            dashedValue: [3, 3],
          },
          text: {
            show: true,
            size: 11,
            weight: 700,
            color: "#ffffff",
            paddingLeft: 6,
            paddingRight: 6,
            paddingTop: 3,
            paddingBottom: 3,
            borderRadius: 3,
          },
        },
      },
      tooltip: {
        showRule: TooltipShowRule.None,
        text: { color: strongText, size: 10 },
      },
    },
    indicator: {
      bars: [
        {
          style: PolygonType.Fill,
          upColor: "rgba(0, 192, 118, 0.35)",
          downColor: "rgba(246, 70, 93, 0.35)",
          noChangeColor: "rgba(156, 163, 175, 0.35)",
          borderStyle: LineType.Solid,
          borderSize: 0,
          borderDashedValue: [2, 2],
        },
      ],
      tooltip: {
        showRule: TooltipShowRule.None,
        showName: false,
        showParams: false,
        text: { color: textColor, size: 10 },
      },
    },
    xAxis: {
      axisLine: { show: true, color: borderColor, size: 1 },
      tickLine: { show: true, color: borderColor, size: 1, length: 3 },
      tickText: { show: true, color: textColor, size: 10 },
    },
    yAxis: {
      axisLine: { show: true, color: borderColor, size: 1 },
      tickLine: { show: true, color: borderColor, size: 1, length: 3 },
      tickText: { show: true, color: textColor, size: 10 },
    },
    separator: {
      size: 1,
      color: borderColor,
      fill: false,
    },
    crosshair: {
      show: true,
      horizontal: {
        show: true,
        line: {
          show: true,
          style: LineType.Dashed,
          color: isDark ? "rgba(255,255,255,0.28)" : "rgba(17,24,39,0.28)",
          size: 1,
          dashedValue: [4, 4],
        },
        text: {
          show: true,
          style: PolygonType.Fill,
          color: "#ffffff",
          size: 11,
          backgroundColor: crosshairBg,
          borderRadius: 3,
        },
      },
      vertical: {
        show: true,
        line: {
          show: true,
          style: LineType.Dashed,
          color: isDark ? "rgba(255,255,255,0.28)" : "rgba(17,24,39,0.28)",
          size: 1,
          dashedValue: [4, 4],
        },
        text: {
          show: true,
          style: PolygonType.Fill,
          color: "#ffffff",
          size: 11,
          backgroundColor: crosshairBg,
          borderRadius: 3,
        },
      },
    },
  };
}

export function MartinPage() {
  const queryClient = useQueryClient();
  const { theme } = useTheme();
  const appActive = useAppActive();
  const [interval, setInterval] = useState("1h");
  const [pendingConfirm, setPendingConfirm] = useState<MartinConfirmAction | null>(null);
  const [confirmAckChecked, setConfirmAckChecked] = useState(false);
  const [activityTab, setActivityTab] = useState<"fills" | "alerts">("fills");
  const [livePrice, setLivePrice] = useState<number | null>(null);
  const [ohlcBar, setOhlcBar] = useState<{
    open: number;
    high: number;
    low: number;
    close: number;
    volume: number;
    timestamp?: number;
    isCrosshair?: boolean;
  } | null>(null);
  const [isFullscreen, setIsFullscreen] = useState(false);
  const [streamLive, setStreamLive] = useState(false);
  const [showMa, setShowMa] = useState(false);
  const [showVol, setShowVol] = useState(true);
  const [chartGestureLock, setChartGestureLock] = useState(false);
  const latestBarRef = useRef<{
    open: number;
    high: number;
    low: number;
    close: number;
    volume: number;
    timestamp?: number;
  } | null>(null);
  const tabSpring = useSpringIndicator<HTMLDivElement>(activityTab);
  const intervalSpring = useSpringIndicator<HTMLDivElement>(interval);

  const chartContainerRef = useRef<HTMLDivElement | null>(null);
  const chartRef = useRef<Chart | null>(null);

  const { data: state } = useQuery({
    queryKey: ["martinState"],
    queryFn: api.getMartinState,
    refetchInterval: appActive ? 2000 : false,
  });

  const {
    data: klines,
    isFetching: fetchingKlines,
    refetch: refetchKlines,
  } = useQuery({
    queryKey: ["martinKlines", interval],
    queryFn: () => api.getMartinKlines(interval, 200),
    refetchOnWindowFocus: false,
  });

  const invalidateAll = async () => {
    await queryClient.invalidateQueries({ queryKey: ["martinState"] });
  };

  const pauseMutation = useMutation({
    mutationFn: (pause: boolean) => (pause ? api.pauseMartin() : api.resumeMartin()),
    onSuccess: async (_, pause) => {
      emitIsland({
        message: pause ? "马丁策略已暂停（保留已有持仓与挂单）" : "马丁策略已恢复自动运行",
        tone: pause ? "warning" : "success",
      });
      setPendingConfirm(null);
      await invalidateAll();
    },
    onError: (err: Error) => {
      emitIsland({ message: `操作失败: ${err.message}`, tone: "error", durationMs: 3200 });
      setPendingConfirm(null);
    },
  });

  const emergencyCloseMutation = useMutation({
    mutationFn: api.emergencyCloseMartin,
    onSuccess: async (res) => {
      emitIsland({
        message: `马丁全平完成：撤单 ${res.cancelled_orders} 笔，平仓 ${res.closed_qty} ${res.symbol}`,
        tone: "warning",
        durationMs: 3200,
      });
      setPendingConfirm(null);
      setConfirmAckChecked(false);
      await invalidateAll();
    },
    onError: (err: Error) => {
      emitIsland({ message: `紧急平仓失败: ${err.message}`, tone: "error", durationMs: 3200 });
      setPendingConfirm(null);
      setConfirmAckChecked(false);
    },
  });

  const openConfirmModal = (action: MartinConfirmAction) => {
    setConfirmAckChecked(false);
    setPendingConfirm(action);
  };

  const isAnyPending = pauseMutation.isPending || emergencyCloseMutation.isPending;

  useEffect(() => {
    if (!pendingConfirm) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape" && !isAnyPending) {
        setPendingConfirm(null);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [pendingConfirm, isAnyPending]);

  // Initialize KLineChart once & attach ResizeObserver (no watermark/logo)
  useEffect(() => {
    const container = chartContainerRef.current;
    if (!container) return;

    ensureMartinOverlayRegistered();
    const chart = init(container, {
      locale: "zh-CN",
      timezone: "Asia/Shanghai",
      styles: buildChartStyles(theme),
    });
    if (!chart) return;

    chart.setPriceVolumePrecision(3, 2);
    chart.setOffsetRightDistance(36);
    chart.setBarSpace(9);
    chart.createIndicator("VOL", false, { id: "vol_pane", height: 48 });
    chartRef.current = chart;

    chart.subscribeAction(ActionType.OnCrosshairChange, (data: any) => {
      const kData = data?.kLineData;
      if (kData && typeof kData.close === "number") {
        setOhlcBar({
          open: Number(kData.open ?? kData.close),
          high: Number(kData.high ?? kData.close),
          low: Number(kData.low ?? kData.close),
          close: Number(kData.close),
          volume: Number(kData.volume ?? 0),
          timestamp: typeof kData.timestamp === "number" ? kData.timestamp : undefined,
          isCrosshair: true,
        });
      } else if (latestBarRef.current) {
        setOhlcBar({ ...latestBarRef.current, isCrosshair: false });
      }
    });

    const handleResize = () => chartRef.current?.resize();
    const ro = new ResizeObserver(handleResize);
    ro.observe(container);
    window.addEventListener("orientationchange", handleResize);

    return () => {
      window.removeEventListener("orientationchange", handleResize);
      ro.disconnect();
      chart.unsubscribeAction(ActionType.OnCrosshairChange);
      chartRef.current = null;
      dispose(container);
    };
  }, []);

  // Sync MA / VOL indicators dynamically on mobile toggles
  useEffect(() => {
    const chart = chartRef.current;
    if (!chart) return;
    if (showMa) {
      chart.createIndicator("MA", true, { id: "candle_pane" });
    } else {
      chart.removeIndicator("candle_pane", "MA");
    }
  }, [showMa]);

  useEffect(() => {
    const chart = chartRef.current;
    if (!chart) return;
    if (showVol) {
      chart.createIndicator("VOL", false, { id: "vol_pane", height: 48 });
    } else {
      chart.removeIndicator("vol_pane", "VOL");
    }
  }, [showVol]);

  // Theme sync without recreating chart or losing scroll/zoom
  useEffect(() => {
    chartRef.current?.setStyles(buildChartStyles(theme));
  }, [theme]);

  // Fullscreen landscape orientation + Android back handler
  useEffect(() => {
    if (!isFullscreen) return;
    void setScreenOrientation("landscape");
    const prevOverflow = document.body.style.overflow;
    document.body.style.overflow = "hidden";

    const unregisterBack = registerBackHandler(() => {
      setIsFullscreen(false);
      return true;
    });

    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        setIsFullscreen(false);
      }
    };
    window.addEventListener("keydown", onKeyDown);

    const resizeTimer = window.setTimeout(() => chartRef.current?.resize(), 180);

    return () => {
      window.clearTimeout(resizeTimer);
      window.removeEventListener("keydown", onKeyDown);
      unregisterBack();
      document.body.style.overflow = prevOverflow;
      void setScreenOrientation("unspecified");
      window.setTimeout(() => chartRef.current?.resize(), 180);
    };
  }, [isFullscreen]);

  // Load 200 historical bars when interval changes or user manually refreshes
  useEffect(() => {
    if (!chartRef.current || !klines?.length) return;
    const bars: KLineData[] = klines.map((b) => ({
      timestamp: b.time * 1000,
      open: b.open,
      high: b.high,
      low: b.low,
      close: b.close,
      volume: b.volume,
    }));
    chartRef.current.applyNewData(bars);
    const last = bars[bars.length - 1];
    if (last && Number.isFinite(last.close)) {
      const barInfo = {
        open: last.open,
        high: last.high,
        low: last.low,
        close: last.close,
        volume: last.volume ?? 0,
        timestamp: last.timestamp,
      };
      latestBarRef.current = barInfo;
      setLivePrice(last.close);
      setOhlcBar({ ...barInfo, isCrosshair: false });
    }
  }, [klines]);

  // Real-time Binance kline SSE stream (fetch streaming with Bearer auth + appActive pause)
  useEffect(() => {
    if (!appActive) {
      setStreamLive(false);
      return;
    }
    let disposed = false;
    let activeController: AbortController | null = null;
    let reconnectTimer: number | null = null;
    let retryDelayIdx = 0;
    const retryDelaysMs = [1000, 2000, 5000, 10000];

    const clearTimer = () => {
      if (reconnectTimer !== null) {
        window.clearTimeout(reconnectTimer);
        reconnectTimer = null;
      }
    };

    const disconnect = () => {
      clearTimer();
      if (activeController) {
        activeController.abort();
        activeController = null;
      }
      setStreamLive(false);
    };

    const connect = () => {
      if (disposed || document.hidden) return;
      disconnect();
      const controller = new AbortController();
      activeController = controller;

      void openAuthorizedSseStream(
        `/api/v1/martin/kline-stream?interval=${encodeURIComponent(interval)}`,
        {
          signal: controller.signal,
          onOpen: () => {
            if (!disposed) {
              retryDelayIdx = 0;
              setStreamLive(true);
            }
          },
          onEvent: (event, data) => {
            if (event !== "kline") return;
            try {
              const d = JSON.parse(data);
              if (typeof d.timestamp === "number" && typeof d.close === "number") {
                const liveBar = {
                  open: Number(d.open ?? d.close),
                  high: Number(d.high ?? d.close),
                  low: Number(d.low ?? d.close),
                  close: Number(d.close),
                  volume: Number(d.volume ?? 0),
                  timestamp: d.timestamp,
                };
                latestBarRef.current = liveBar;
                setStreamLive(true);
                setLivePrice(d.close);
                setOhlcBar((prev) => (prev?.isCrosshair ? prev : { ...liveBar, isCrosshair: false }));
                chartRef.current?.updateData({
                  timestamp: d.timestamp,
                  open: d.open,
                  high: d.high,
                  low: d.low,
                  close: d.close,
                  volume: d.volume ?? 0,
                });
              }
            } catch {
              // ignore malformed tick
            }
          },
        }
      )
        .catch(() => {
          // reconnect handled in finally unless aborted/disposed
        })
        .finally(() => {
          if (disposed || controller.signal.aborted) return;
          setStreamLive(false);
          const delay = retryDelaysMs[Math.min(retryDelayIdx, retryDelaysMs.length - 1)];
          retryDelayIdx += 1;
          reconnectTimer = window.setTimeout(connect, delay);
        });
    };

    connect();

    return () => {
      disposed = true;
      disconnect();
    };
  }, [interval, appActive]);

  // Strategy Overlays (Entry Avg, TP Target, Safety Grid Orders)
  useEffect(() => {
    const chart = chartRef.current;
    if (!chart) return;

    chart.removeOverlay({ groupId: "martin-levels" });
    if (!state) return;

    const anchorTs = klines?.length
      ? klines[klines.length - 1].time * 1000
      : Date.now();

    const addLevelLine = (ext: MartinLevelExtendData) => {
      chart.createOverlay({
        name: "martinLevelLine",
        groupId: "martin-levels",
        lock: true,
        points: [{ timestamp: anchorTs, value: ext.price }],
        extendData: ext,
      });
    };

    if (state.position.has_position && state.position.entry_price > 0) {
      addLevelLine({
        price: state.position.entry_price,
        color: "#3b82f6",
        lineWidth: 2,
        label: `均价 ${fmtPrice(state.position.entry_price)}`,
      });
    }

    if (state.tp_order && state.tp_order.price > 0) {
      let profitNote = "";
      if (state.position.has_position && state.position.entry_price > 0 && state.tp_order.quantity > 0) {
        const estProfit =
          (state.tp_order.price - state.position.entry_price) * state.tp_order.quantity;
        profitNote = ` +$${estProfit.toFixed(2)}`;
      }
      addLevelLine({
        price: state.tp_order.price,
        color: "#00c076",
        lineWidth: 2,
        label: `止盈${profitNote}`,
      });
    }

    for (const o of state.open_orders || []) {
      if (o.side === "BUY" && o.price > 0) {
        addLevelLine({
          price: o.price,
          color: "rgba(245, 158, 11, 0.85)",
          dashed: true,
          lineWidth: 1,
          label: `${fmtSize(o.quantity)}`,
        });
      }
    }
  }, [state, klines]);

  const confirmMeta: Record<
    MartinConfirmAction,
    {
      title: string;
      description: string;
      confirmLabel: string;
      requireCheckbox?: string;
      danger?: boolean;
      isPending: boolean;
      onConfirm: () => void;
    }
  > = {
    pause: {
      title: "确认暂停马丁策略？",
      description:
        "暂停后不再开启新一轮首仓，现有持仓、安全网格买单及止盈单全部保留并继续守护。",
      confirmLabel: "确认暂停",
      isPending: pauseMutation.isPending,
      onConfirm: () => pauseMutation.mutate(true),
    },
    resume: {
      title: "确认恢复马丁策略？",
      description: "恢复后若当前处于空闲状态且不在冷却期，系统将按行情自动开启新一轮马丁网格。",
      confirmLabel: "确认恢复",
      isPending: pauseMutation.isPending,
      onConfirm: () => pauseMutation.mutate(false),
    },
    emergency_close: {
      title: "高危操作确认：一键平仓并撤单",
      description:
        "将立即撤销所有 HYPEUSDT 马丁挂单，并以市价全平当前 HYPEUSDT 持仓，同时自动暂停马丁策略（不影响 OKX 跟单标的）。",
      confirmLabel: "确认立即平仓撤单",
      requireCheckbox: "我已知晓风险，确认立即撤销 HYPEUSDT 挂单并市价全平",
      danger: true,
      isPending: emergencyCloseMutation.isPending,
      onConfirm: () => emergencyCloseMutation.mutate(),
    },
  };

  const pos = state?.position;
  const maxLevels = state?.grid.max_levels ?? 9;
  const filledLevels = state?.grid.filled_levels ?? 0;
  const placedLevels = state?.grid.placed_levels ?? 0;
  const gridPlaced = state?.grid.placed ?? false;

  const isLong = (pos?.side || "LONG").toUpperCase() !== "SHORT";
  const sideText = isLong ? "做多" : "做空";
  const sideBadgeCls = isLong
    ? "bg-[#eafaf3] text-[#008a52] border-[#a3e9cb] dark:bg-[#00c076]/15 dark:text-[#00c076] dark:border-[#00c076]/30"
    : "bg-[#fef1f2] text-[#f6465d] border-[#fed4d8] dark:bg-[#f6465d]/15 dark:text-[#f6465d] dark:border-[#f6465d]/30";
  const notional = pos ? pos.size * (pos.mark_price || pos.entry_price || 0) : 0;

  const fillPct = maxLevels > 0 ? Math.min(100, (filledLevels / maxLevels) * 100) : 0;
  const armedPct =
    maxLevels > 0 && gridPlaced ? Math.min(100, (placedLevels / maxLevels) * 100) : 0;
  const showFlameHead = filledLevels > 0 || Boolean(pos?.has_position) || gridPlaced;
  const flameHeadLeftPct = filledLevels > 0 ? fillPct : 1.5;

  return (
    <div className="space-y-4 md:space-y-5">
      {/* Header & Controls */}
      <div className="bg-surface p-3.5 sm:p-4 md:p-5 rounded-2xl border border-surface-border shadow-sm space-y-3">
        <div className="flex items-center justify-between gap-2">
          <div className="flex items-center gap-2 sm:gap-3 min-w-0">
            <div className="w-8 h-8 sm:w-9 sm:h-9 rounded-xl bg-black dark:bg-white text-white dark:text-black flex items-center justify-center shrink-0 shadow-sm">
              <Grid3x3 className="w-4 h-4 sm:w-5 sm:h-5" />
            </div>
            <div className="flex items-center gap-2 min-w-0">
              <h1 className="text-base sm:text-lg md:text-xl font-bold text-gray-900 dark:text-white tracking-tight whitespace-nowrap">
                马丁策略
              </h1>
              <span
                title={state?.paused ? "已暂停" : state?.state_label || "空闲"}
                aria-label={state?.paused ? "已暂停" : state?.state_label || "空闲"}
                className={`w-2 h-2 rounded-full shrink-0 ${getStateDotStyle(
                  state?.state || "IDLE",
                  Boolean(state?.paused)
                )}`}
              />
              <span
                className={`px-2 py-0.5 rounded-full text-[11px] font-mono font-semibold border text-gray-500 dark:text-gray-400 shrink-0 ${
                  !state?.paused && state?.running
                    ? "motion-shimmer-pill-neutral"
                    : "bg-surface-subtle border-surface-border"
                }`}
              >
                #{state?.cycle_id ?? 0}
              </span>
            </div>
          </div>

          <div className="flex items-center gap-1.5 sm:gap-2 shrink-0 text-xs">
            <GlassPopover
              align="end"
              ariaLabel="查看双向隔离说明"
              trigger={
                <span
                  title="HYPEUSDT 跟单隔离中（互不干扰）"
                  className="inline-flex items-center justify-center min-w-10 min-h-10 sm:min-w-8 sm:min-h-8 w-10 h-10 sm:w-8 sm:h-8 rounded-xl sm:rounded-lg bg-[#eafaf3] dark:bg-[#00c076]/15 border border-[#a3e9cb] dark:border-[#00c076]/30 text-[#008a52] dark:text-[#00c076] cursor-pointer transition-transform active:scale-95"
                >
                  <ShieldCheck className="w-4 h-4" />
                </span>
              }
              content={
                <div className="space-y-1.5">
                  <div className="font-bold text-[#008a52] dark:text-[#00c076] flex items-center gap-1.5">
                    <ShieldCheck className="w-3.5 h-3.5 shrink-0" />
                    <span>HYPEUSDT 双向隔离运行中</span>
                  </div>
                  <p className="text-[11px] leading-relaxed text-gray-600 dark:text-gray-300">
                    马丁挂单统一使用 <code className="font-mono font-semibold">martin_</code> 前缀，OKX 跟单引擎自动跳过 HYPEUSDT，撤单与风控互不干扰。
                  </p>
                </div>
              }
            />

            <button
              type="button"
              disabled={pauseMutation.isPending}
              onClick={() => openConfirmModal(state?.paused ? "resume" : "pause")}
              title={state?.paused ? "恢复运行" : "暂停开仓"}
              aria-label={state?.paused ? "恢复运行" : "暂停开仓"}
              className={`inline-flex items-center justify-center min-w-10 min-h-10 sm:min-w-8 sm:min-h-8 w-10 h-10 sm:w-8 sm:h-8 rounded-xl sm:rounded-lg border transition-colors ${
                state?.paused
                  ? "bg-[#eafaf3] text-[#008a52] border-[#a3e9cb] hover:bg-[#d7f5e8] dark:bg-[#00c076]/15 dark:text-[#00c076] dark:border-[#00c076]/30"
                  : "bg-[#fef9e8] text-[#b45309] border-[#fde68a] hover:bg-amber-100 dark:bg-amber-500/15 dark:text-amber-300 dark:border-amber-500/30"
              }`}
            >
              {state?.paused ? (
                <PlayCircle className="w-4 h-4" />
              ) : (
                <PauseCircle className="w-4 h-4" />
              )}
            </button>

            <button
              type="button"
              disabled={emergencyCloseMutation.isPending}
              onClick={() => openConfirmModal("emergency_close")}
              title={emergencyCloseMutation.isPending ? "一键全平执行中..." : "一键全平"}
              aria-label="一键全平"
              className="inline-flex items-center justify-center min-w-10 min-h-10 sm:min-w-8 sm:min-h-8 w-10 h-10 sm:w-8 sm:h-8 rounded-xl sm:rounded-lg bg-[#f6465d] hover:bg-[#e11d48] text-white shadow-sm transition-colors disabled:opacity-50"
            >
              <PowerOff
                className={`w-4 h-4 ${
                  emergencyCloseMutation.isPending ? "animate-pulse" : ""
                }`}
              />
            </button>
          </div>
        </div>
      </div>

      {/* Position Detail (Unified Responsive Card) */}
      <div className="bg-surface rounded-2xl border border-surface-border shadow-sm overflow-hidden">
        {pos?.has_position ? (
          <div className="p-4 md:p-5 space-y-3">
            <div className="flex items-start justify-between gap-2">
              <div className="min-w-0">
                <div className="flex items-center gap-2 flex-wrap">
                  <span className="font-mono font-extrabold text-base text-gray-900 dark:text-white">
                    {state?.symbol || "HYPEUSDT"}
                  </span>
                  <span className={`px-2 py-0.5 rounded text-[11px] font-bold border ${sideBadgeCls}`}>
                    {sideText} {pos.leverage}x
                  </span>
                  <span className="text-[11px] font-mono text-gray-400">
                    马丁周期 #{state?.cycle_id ?? 0}
                  </span>
                </div>
              </div>

              <div className="text-right shrink-0">
                <span className="block text-[10px] text-gray-400">未实现盈亏</span>
                <span
                  className={`font-mono font-extrabold text-sm ${
                    pos.unrealized_pnl >= 0
                      ? "text-[#008a52] dark:text-[#00c076]"
                      : "text-[#f6465d]"
                  }`}
                >
                  {pos.unrealized_pnl >= 0 ? "+" : ""}
                  <RollingNumber
                    value={pos.unrealized_pnl}
                    format={(v) => `${Math.abs(v).toFixed(2)} U`}
                    flashOnChange
                  />
                  <span className="ml-1 text-[11px] font-semibold">
                    ({pos.unrealized_pct >= 0 ? "+" : ""}
                    {pos.unrealized_pct.toFixed(2)}%)
                  </span>
                </span>
              </div>
            </div>

            <div className="grid grid-cols-2 md:grid-cols-3 gap-2.5 pt-2.5 border-t border-surface-border text-xs">
              <div>
                <span className="text-[11px] text-gray-400 block">持仓数量</span>
                <span className="font-mono font-bold text-gray-900 dark:text-white">
                  {fmtSize(pos.size)}
                </span>
              </div>
              <div className="text-right md:text-left">
                <span className="text-[11px] text-gray-400 block">持仓均价</span>
                <span className="font-mono font-bold text-gray-900 dark:text-white">
                  ${fmtPrice(pos.entry_price)}
                </span>
              </div>
              <div>
                <span className="text-[11px] text-gray-400 block">当前标记价</span>
                <span className="font-mono font-semibold text-gray-800 dark:text-gray-200">
                  <RollingNumber value={pos.mark_price} format={(v) => `$${fmtPrice(v)}`} flashOnChange />
                </span>
              </div>
              <div className="text-right md:text-left">
                <span className="text-[11px] text-gray-400 block">名义价值</span>
                <span className="font-mono font-semibold text-gray-800 dark:text-gray-200">
                  ${notional.toFixed(2)}
                </span>
              </div>
              <div>
                <span className="text-[11px] text-gray-400 block">首仓入场价</span>
                <span className="font-mono font-semibold text-gray-700 dark:text-gray-300">
                  ${fmtPrice(pos.initial_entry_price)}
                </span>
              </div>
              <div className="text-right md:text-left">
                <span className="text-[11px] text-gray-400 block">止盈挂单</span>
                <span className="font-mono font-bold text-[#008a52] dark:text-[#00c076]">
                  {state?.tp_order
                    ? `${fmtSize(state.tp_order.quantity)} @ $${fmtPrice(state.tp_order.price)}`
                    : "待补齐"}
                </span>
              </div>
            </div>
          </div>
        ) : (
          <div className="p-6 text-center text-xs text-gray-500 dark:text-gray-400">
            当前暂无 HYPEUSDT 持仓，系统将在空闲且非冷却状态下自动发起首仓。
          </div>
        )}
      </div>

      {/* Minimal High-Tech Burning Grid Progress Bar */}
      <div
        aria-label={`安全网格进度 ${filledLevels}/${maxLevels}`}
        className="bg-surface rounded-2xl border border-surface-border shadow-sm px-4 py-3 space-y-1.5"
      >
        <div className="flex items-center justify-between gap-2 text-xs">
          <div className="flex items-center gap-2">
            <span className="font-semibold text-gray-700 dark:text-gray-200">安全网格进度</span>
            <span className="px-2 py-0.5 rounded-full bg-surface-subtle border border-surface-border font-mono font-bold text-[11px] text-gray-800 dark:text-gray-100">
              {filledLevels}/{maxLevels} 层已成交
            </span>
          </div>
          <span className="font-mono text-[11px] text-gray-500 dark:text-gray-400">
            挂单 {placedLevels}/{maxLevels}
          </span>
        </div>
        <div className="relative py-2">
          {/* Track */}
          <div className="relative h-3.5 rounded-full bg-gray-100 dark:bg-[#0b0f17] border border-surface-border dark:border-white/10 overflow-hidden shadow-inner">
            {/* Armed grid cyan cyber band + sweep */}
            {armedPct > 0 && (
              <div
                className="absolute inset-y-0 left-0 bg-gradient-to-r from-cyan-500/20 via-blue-500/20 to-indigo-500/15 transition-all duration-500 overflow-hidden"
                style={{ width: `${armedPct}%` }}
              >
                <div className="w-1/3 h-full bg-gradient-to-r from-transparent via-cyan-300/35 to-transparent martin-cyber-scan" />
              </div>
            )}

            {/* Burning filled bar */}
            {filledLevels > 0 && (
              <div
                className="relative h-full rounded-full martin-burn-fill shadow-[0_0_16px_rgba(249,115,22,0.8)] transition-all duration-700 ease-out"
                style={{ width: `${fillPct}%` }}
              />
            )}

            {/* 9-cell crisp hairline grid overlay */}
            <div className="pointer-events-none absolute inset-0 grid grid-cols-9 divide-x divide-surface/70 dark:divide-[#0b0f17]/80">
              {Array.from({ length: maxLevels }, (_, i) => (
                <div key={i} />
              ))}
            </div>
          </div>

          {/* Glowing flame head + rising ember sparks */}
          {showFlameHead && (
            <div
              className="pointer-events-none absolute top-1/2 transition-all duration-700 ease-out"
              style={{ left: `${flameHeadLeftPct}%` }}
            >
              <div
                className={`martin-flame-tip rounded-full ${
                  filledLevels > 0
                    ? "w-4 h-4 bg-gradient-to-tr from-orange-600 via-amber-400 to-yellow-100 shadow-[0_0_14px_4px_rgba(249,115,22,0.85)]"
                    : "w-2.5 h-2.5 bg-gradient-to-tr from-orange-500 via-amber-300 to-white shadow-[0_0_10px_2px_rgba(249,115,22,0.65)]"
                }`}
              />
              {filledLevels > 0 && (
                <>
                  <span
                    className="martin-spark absolute -top-2 -left-1 w-1 h-1 rounded-full bg-amber-300 shadow-[0_0_4px_#fbbf24]"
                    style={{ "--sx": "-4px", animationDelay: "0s" } as React.CSSProperties}
                  />
                  <span
                    className="martin-spark absolute -top-2.5 left-0 w-1 h-1 rounded-full bg-orange-400 shadow-[0_0_4px_#fb923c]"
                    style={{ "--sx": "4px", animationDelay: "0.45s" } as React.CSSProperties}
                  />
                  <span
                    className="martin-spark absolute -top-1.5 left-0.5 w-0.5 h-0.5 rounded-full bg-yellow-100"
                    style={{ "--sx": "1px", animationDelay: "0.9s" } as React.CSSProperties}
                  />
                </>
              )}
            </div>
          )}
        </div>
      </div>

      {/* Candlestick Chart */}
      <div
        data-no-ptr="true"
        className={
          isFullscreen
            ? "fixed inset-0 z-[70] bg-surface flex flex-col pt-[env(safe-area-inset-top)] pb-[env(safe-area-inset-bottom)] pl-[env(safe-area-inset-left)] pr-[env(safe-area-inset-right)]"
            : "bg-surface rounded-2xl border border-surface-border shadow-sm overflow-hidden"
        }
      >
        <div className="border-b border-surface-border bg-surface-subtle shrink-0">
          {/* Row 1: Price + mobile chart controls */}
          <div className="px-3 sm:px-4 pt-2.5 pb-1.5 flex items-center justify-between gap-2 flex-nowrap">
            <div className="flex items-center gap-1.5 min-w-0 shrink-0">
              <CandlestickChart
                className="w-4 h-4 shrink-0 text-gray-700 dark:text-gray-200"
                aria-label="实时 K 线"
              />
              {livePrice !== null && (
                <span className="inline-flex items-center gap-1 text-xs sm:text-sm font-mono font-bold text-gray-900 dark:text-white whitespace-nowrap">
                  <span
                    title={streamLive ? "实时行情流已连接" : "重连中"}
                    className={`w-1.5 h-1.5 shrink-0 rounded-full ${
                      streamLive
                        ? "bg-crypto-long animate-pulse shadow-[0_0_5px_#00c076]"
                        : "bg-amber-400"
                    }`}
                  />
                  <RollingNumber
                    value={livePrice}
                    format={(v) => `$${fmtPrice(v)}`}
                    flashOnChange
                  />
                </span>
              )}
              {ohlcBar && !ohlcBar.isCrosshair && ohlcBar.open > 0 && (
                <span
                  className={`text-[10px] font-mono font-bold px-1.5 py-0.5 rounded whitespace-nowrap ${
                    ohlcBar.close >= ohlcBar.open
                      ? "bg-[#eafaf3] text-[#008a52] dark:bg-[#00c076]/15 dark:text-[#00c076]"
                      : "bg-[#fef1f2] text-[#e11d48] dark:bg-[#f6465d]/15 dark:text-[#f6465d]"
                  }`}
                >
                  {ohlcBar.close >= ohlcBar.open ? "+" : ""}
                  {(((ohlcBar.close - ohlcBar.open) / ohlcBar.open) * 100).toFixed(2)}%
                </span>
              )}
            </div>

            <div className="flex items-center gap-1 shrink-0">
              <button
                type="button"
                onClick={() => setShowMa((v) => !v)}
                className={`px-1.5 py-1 rounded-md text-[10px] font-mono font-bold border transition-colors ${
                  showMa
                    ? "bg-black text-white border-black dark:bg-white dark:text-black dark:border-white"
                    : "bg-surface text-gray-500 dark:text-gray-400 border-surface-border"
                }`}
              >
                MA
              </button>
              <button
                type="button"
                onClick={() => setShowVol((v) => !v)}
                className={`px-1.5 py-1 rounded-md text-[10px] font-mono font-bold border transition-colors ${
                  showVol
                    ? "bg-black text-white border-black dark:bg-white dark:text-black dark:border-white"
                    : "bg-surface text-gray-500 dark:text-gray-400 border-surface-border"
                }`}
              >
                VOL
              </button>
              <button
                type="button"
                onClick={() => chartRef.current?.zoomAtCoordinate(-0.25, undefined, 160)}
                aria-label="缩小 K 线"
                title="缩小"
                className="inline-flex items-center justify-center w-7 h-7 rounded-md border border-surface-border bg-surface text-gray-600 dark:text-gray-300 active:bg-surface-hover"
              >
                <ZoomOut className="w-3.5 h-3.5" />
              </button>
              <button
                type="button"
                onClick={() => chartRef.current?.zoomAtCoordinate(0.25, undefined, 160)}
                aria-label="放大 K 线"
                title="放大"
                className="inline-flex items-center justify-center w-7 h-7 rounded-md border border-surface-border bg-surface text-gray-600 dark:text-gray-300 active:bg-surface-hover"
              >
                <ZoomIn className="w-3.5 h-3.5" />
              </button>
              <button
                type="button"
                onClick={() => chartRef.current?.scrollToRealTime(200)}
                aria-label="回到最新"
                title="回到最新"
                className="inline-flex items-center justify-center w-7 h-7 rounded-md border border-surface-border bg-surface text-gray-600 dark:text-gray-300 active:bg-surface-hover"
              >
                <Crosshair className="w-3.5 h-3.5" />
              </button>
              {!isFullscreen && (
                <button
                  type="button"
                  onClick={() => setChartGestureLock((v) => !v)}
                  aria-label={chartGestureLock ? "解锁页面滚动" : "锁定自由看图"}
                  title={chartGestureLock ? "已锁定自由缩放（点此恢复上下滑页）" : "点此锁定自由缩放/十字查价"}
                  className={`inline-flex items-center justify-center w-7 h-7 rounded-md border transition-colors ${
                    chartGestureLock
                      ? "bg-amber-50 text-amber-700 border-amber-200 dark:bg-amber-500/20 dark:text-amber-300 dark:border-amber-500/40"
                      : "bg-surface text-gray-500 dark:text-gray-400 border-surface-border"
                  }`}
                >
                  {chartGestureLock ? (
                    <Lock className="w-3.5 h-3.5" />
                  ) : (
                    <Unlock className="w-3.5 h-3.5" />
                  )}
                </button>
              )}
              <button
                type="button"
                onClick={() => setIsFullscreen((v) => !v)}
                title={isFullscreen ? "退出横屏全屏" : "横屏全屏 K 线"}
                aria-label={isFullscreen ? "退出横屏全屏" : "横屏全屏 K 线"}
                className="inline-flex items-center justify-center w-7 h-7 rounded-md border border-surface-border bg-surface text-gray-700 dark:text-gray-200 active:bg-surface-hover"
              >
                {isFullscreen ? (
                  <Minimize2 className="w-3.5 h-3.5" />
                ) : (
                  <Maximize2 className="w-3.5 h-3.5" />
                )}
              </button>
            </div>
          </div>

          {/* Row 2: Interval selector + refresh */}
          <div className="px-3 sm:px-4 pb-2 flex items-center justify-between gap-2">
            <div
              ref={intervalSpring.containerRef}
              className="relative inline-flex items-center gap-0.5 p-0.5 rounded-lg bg-surface border border-surface-border overflow-x-auto"
            >
              <span
                aria-hidden="true"
                className={`pointer-events-none absolute top-0 left-0 rounded-md bg-black dark:bg-white shadow-xs ${
                  intervalSpring.animate ? "motion-spring-pill" : ""
                }`}
                style={intervalSpring.indicatorStyle}
              />
              {["15m", "1h", "4h", "1d", "1w", "1M"].map((iv) => (
                <button
                  key={iv}
                  ref={intervalSpring.registerItem(iv)}
                  type="button"
                  onClick={() => setInterval(iv)}
                  className={`relative z-10 px-2.5 sm:px-3 py-1 rounded-md font-mono text-[11px] font-semibold transition-colors whitespace-nowrap ${
                    interval === iv
                      ? "text-white dark:text-black"
                      : "text-gray-500 dark:text-gray-400 hover:text-gray-900 dark:hover:text-white"
                  }`}
                >
                  {iv}
                </button>
              ))}
            </div>
            <button
              type="button"
              onClick={async () => {
                await refetchKlines();
                emitIsland({ message: `已刷新 ${interval} K 线`, tone: "info", durationMs: 1500 });
              }}
              disabled={fetchingKlines}
              title="刷新 K 线"
              aria-label="刷新 K 线"
              className="inline-flex items-center justify-center w-8 h-8 shrink-0 rounded-lg border border-surface-border bg-surface hover:bg-surface-hover text-gray-700 dark:text-gray-200 transition-colors"
            >
              <RefreshCw className={`w-3.5 h-3.5 ${fetchingKlines ? "animate-spin" : ""}`} />
            </button>
          </div>
        </div>
        {ohlcBar && (
          <div className="px-3 sm:px-4 py-1.5 border-b border-surface-border/70 bg-surface/95 flex flex-wrap items-center gap-x-2.5 gap-y-0.5 text-[10px] sm:text-[11px] font-mono text-gray-500 dark:text-gray-400 shrink-0">
            {ohlcBar.isCrosshair && ohlcBar.timestamp && (
              <span className="px-1.5 py-0.2 rounded bg-black/5 dark:bg-white/10 text-gray-700 dark:text-gray-200 font-semibold">
                {new Date(ohlcBar.timestamp).toLocaleString("zh-CN", {
                  timeZone: "Asia/Shanghai",
                  month: "2-digit",
                  day: "2-digit",
                  hour: "2-digit",
                  minute: "2-digit",
                  hour12: false,
                })}
              </span>
            )}
            <span>
              O <strong className="text-gray-800 dark:text-gray-100">{fmtPrice(ohlcBar.open)}</strong>
            </span>
            <span>
              H <strong className="text-[#008a52] dark:text-[#00c076]">{fmtPrice(ohlcBar.high)}</strong>
            </span>
            <span>
              L <strong className="text-[#f6465d]">{fmtPrice(ohlcBar.low)}</strong>
            </span>
            <span>
              C{" "}
              <strong
                className={
                  ohlcBar.close >= ohlcBar.open
                    ? "text-[#008a52] dark:text-[#00c076]"
                    : "text-[#f6465d]"
                }
              >
                {fmtPrice(ohlcBar.close)}
              </strong>
            </span>
            {ohlcBar.open > 0 && (
              <span
                className={
                  ohlcBar.close >= ohlcBar.open
                    ? "text-[#008a52] dark:text-[#00c076]"
                    : "text-[#f6465d]"
                }
              >
                {ohlcBar.close >= ohlcBar.open ? "+" : ""}
                {(((ohlcBar.close - ohlcBar.open) / ohlcBar.open) * 100).toFixed(2)}%
              </span>
            )}
            <span>
              V <strong className="text-gray-700 dark:text-gray-200">{fmtSize(ohlcBar.volume)}</strong>
            </span>
          </div>
        )}
        <div
          data-no-ptr="true"
          className={`relative w-full overscroll-contain ${
            isFullscreen ? "flex-1 min-h-0" : "h-[310px] sm:h-[380px]"
          }`}
          style={{ touchAction: isFullscreen || chartGestureLock ? "none" : "pan-y" }}
        >
          <div ref={chartContainerRef} className="w-full h-full" />
          {fetchingKlines && (!klines || klines.length === 0) && (
            <div className="absolute inset-0 flex items-center justify-center bg-surface/65 backdrop-blur-xs pointer-events-none">
              <div className="glass-pill px-3.5 py-2 rounded-full bg-surface border border-surface-border text-xs font-mono text-gray-500 dark:text-gray-300 flex items-center gap-2">
                <RefreshCw className="w-3.5 h-3.5 animate-spin" />
                <span>加载 {interval} K 线数据...</span>
              </div>
            </div>
          )}
        </div>
      </div>

      {/* Fills & Alerts (Unified Tabbed Card) */}
      <div className="bg-surface rounded-2xl border border-surface-border shadow-sm overflow-hidden">
        <div className="px-4 py-2.5 border-b border-surface-border bg-surface-subtle flex items-center justify-between">
          <div
            ref={tabSpring.containerRef}
            className="relative inline-flex items-center p-1 rounded-xl bg-surface border border-surface-border gap-1"
          >
            {tabSpring.ready && (
              <span
                aria-hidden="true"
                style={tabSpring.indicatorStyle}
                className={`pointer-events-none absolute top-0 left-0 rounded-lg bg-black dark:bg-white shadow-sm ${
                  tabSpring.animate ? "motion-spring-pill" : ""
                }`}
              />
            )}
            <button
              ref={tabSpring.registerItem("fills")}
              type="button"
              onClick={() => setActivityTab("fills")}
              className={`relative z-10 px-3 py-1 rounded-lg text-xs font-bold transition-colors ${
                activityTab === "fills"
                  ? "text-white dark:text-black"
                  : "text-gray-500 dark:text-gray-400 hover:text-gray-900 dark:hover:text-white"
              }`}
            >
              成交 ({state?.fills.length ?? 0})
            </button>
            <button
              ref={tabSpring.registerItem("alerts")}
              type="button"
              onClick={() => setActivityTab("alerts")}
              className={`relative z-10 px-3 py-1 rounded-lg text-xs font-bold transition-colors ${
                activityTab === "alerts"
                  ? "text-white dark:text-black"
                  : "text-gray-500 dark:text-gray-400 hover:text-gray-900 dark:hover:text-white"
              }`}
            >
              日志 ({state?.alerts.length ?? 0})
            </button>
          </div>
        </div>

        {activityTab === "fills" ? (
          !state?.fills.length ? (
            <div className="p-6 text-center text-xs text-gray-500 dark:text-gray-400">
              暂无成交记录
            </div>
          ) : (
            <div
              data-no-ptr="true"
              className="max-h-[260px] overflow-y-auto overscroll-contain grid grid-cols-1 md:grid-cols-2 gap-2.5 p-3"
            >
              {state.fills
                .slice()
                .reverse()
                .map((f, idx) => (
                  <div
                    key={idx}
                    className="rounded-xl border border-surface-border bg-surface-subtle/40 p-3 space-y-1.5 text-xs"
                  >
                    <div className="flex items-center justify-between gap-2">
                      <div className="flex items-center gap-2">
                        <span
                          className={`px-1.5 py-0.5 rounded text-[10px] font-bold ${
                            f.side === "BUY"
                              ? "bg-[#eafaf3] text-[#008a52] dark:bg-[#00c076]/15 dark:text-[#00c076]"
                              : "bg-[#fef1f2] text-[#f6465d] dark:bg-[#f6465d]/15"
                          }`}
                        >
                          {f.side}
                        </span>
                        <span className="font-semibold text-gray-800 dark:text-gray-200">
                          {f.type}
                        </span>
                      </div>
                      <span className="font-mono text-[11px] text-gray-400">{f.time}</span>
                    </div>
                    <div className="flex items-center justify-between font-mono text-gray-700 dark:text-gray-300">
                      <span>成交价 ${fmtPrice(f.price)}</span>
                      <span>数量 {fmtSize(f.quantity)}</span>
                    </div>
                  </div>
                ))}
            </div>
          )
        ) : (
          <div
            data-no-ptr="true"
            className="max-h-[260px] overflow-y-auto overscroll-contain divide-y divide-surface-border px-4 text-xs"
          >
            {!state?.alerts.length ? (
              <div className="py-6 text-center text-gray-500 dark:text-gray-400">暂无运行日志</div>
            ) : (
              state.alerts
                .slice()
                .reverse()
                .map((a, idx) => {
                  const color =
                    a.level === "ERROR"
                      ? "text-[#f6465d]"
                      : a.level === "SUCCESS"
                      ? "text-[#008a52] dark:text-[#00c076]"
                      : a.level === "WARN"
                      ? "text-amber-600 dark:text-amber-400"
                      : "text-gray-600 dark:text-gray-300";
                  return (
                    <div key={idx} className={`py-2 flex items-start gap-2 ${color}`}>
                      <span className="font-mono text-[11px] text-gray-400 shrink-0">{a.time}</span>
                      <span className="leading-relaxed">{a.message}</span>
                    </div>
                  );
                })
            )}
          </div>
        )}
      </div>

      {/* Confirmation Modal */}
      {pendingConfirm && (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center bg-black/55 backdrop-blur-xs p-4"
          onClick={() => {
            if (!confirmMeta[pendingConfirm].isPending) {
              setPendingConfirm(null);
            }
          }}
        >
          <div
            className="glass-panel animate-modal-in w-full max-w-md rounded-2xl p-5 sm:p-6 space-y-4"
            onClick={(e) => e.stopPropagation()}
          >
            <div className="flex items-start gap-3.5">
              <div
                className={`w-10 h-10 rounded-full flex items-center justify-center shrink-0 ${
                  confirmMeta[pendingConfirm].danger
                    ? "bg-[#fef1f2] text-[#f6465d] dark:bg-[#f6465d]/15"
                    : "bg-amber-50 text-amber-500 dark:bg-amber-500/15"
                }`}
              >
                <AlertTriangle className="w-5 h-5" />
              </div>
              <div className="space-y-1.5 pt-0.5">
                <h3 className="text-base font-bold text-gray-900 dark:text-white">
                  {confirmMeta[pendingConfirm].title}
                </h3>
                <p className="text-xs leading-relaxed text-gray-600 dark:text-gray-300">
                  {confirmMeta[pendingConfirm].description}
                </p>
              </div>
            </div>

            {confirmMeta[pendingConfirm].requireCheckbox && (
              <label className="flex items-start gap-2 rounded-lg border border-[#fed4d8] bg-[#fef1f2] dark:bg-[#f6465d]/10 dark:border-[#f6465d]/30 p-3 text-xs text-[#e11d48] dark:text-[#f6465d] cursor-pointer">
                <input
                  type="checkbox"
                  checked={confirmAckChecked}
                  onChange={(e) => setConfirmAckChecked(e.target.checked)}
                  className="mt-0.5 rounded border-[#f6465d]"
                />
                <span className="font-medium select-none">
                  {confirmMeta[pendingConfirm].requireCheckbox}
                </span>
              </label>
            )}

            {confirmMeta[pendingConfirm].danger ? (
              <div className="space-y-2.5 pt-1">
                <SlideToConfirm
                  danger
                  label="向右滑动确认平仓撤单"
                  confirmedLabel="正在平仓撤单..."
                  disabled={
                    confirmMeta[pendingConfirm].isPending ||
                    (Boolean(confirmMeta[pendingConfirm].requireCheckbox) && !confirmAckChecked)
                  }
                  isPending={confirmMeta[pendingConfirm].isPending}
                  resetKey={pendingConfirm}
                  onConfirm={() => confirmMeta[pendingConfirm].onConfirm()}
                />
                <div className="flex justify-end">
                  <button
                    type="button"
                    disabled={confirmMeta[pendingConfirm].isPending}
                    onClick={() => setPendingConfirm(null)}
                    className="px-3.5 py-1.5 rounded-lg border border-surface-border bg-surface-subtle hover:bg-surface-hover text-xs font-semibold text-gray-700 dark:text-gray-200 disabled:opacity-50"
                  >
                    取消
                  </button>
                </div>
              </div>
            ) : (
              <div className="flex items-center justify-end gap-2 pt-1">
                <button
                  type="button"
                  disabled={confirmMeta[pendingConfirm].isPending}
                  onClick={() => setPendingConfirm(null)}
                  className="px-3.5 py-1.5 rounded-lg border border-surface-border bg-surface-subtle hover:bg-surface-hover text-xs font-semibold text-gray-700 dark:text-gray-200 disabled:opacity-50"
                >
                  取消
                </button>
                <button
                  type="button"
                  disabled={
                    confirmMeta[pendingConfirm].isPending ||
                    (Boolean(confirmMeta[pendingConfirm].requireCheckbox) && !confirmAckChecked)
                  }
                  onClick={() => confirmMeta[pendingConfirm].onConfirm()}
                  className="px-4 py-1.5 rounded-lg text-xs font-bold text-white transition-colors disabled:opacity-50 bg-black hover:bg-gray-800 dark:bg-white dark:text-black dark:hover:bg-gray-200"
                >
                  {confirmMeta[pendingConfirm].isPending
                    ? "执行中..."
                    : confirmMeta[pendingConfirm].confirmLabel}
                </button>
              </div>
            )}
          </div>
        </div>
      )}
    </div>
  );
}
