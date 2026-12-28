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
import { useSseAwareInterval } from "@/lib/useStateDeltaSync";
import { confirmBiometricIfEnabled } from "@/lib/native";
import {
  MARTIN_ALERTS_ROLLING_LIMIT,
  MARTIN_FILLS_ROLLING_LIMIT,
  toRollingList,
} from "@/lib/rollingList";
import { useTheme } from "@/lib/theme";
import { BottomSheet } from "@/components/BottomSheet";
import { MartinBacktestSheet } from "@/components/MartinBacktestSheet";
import { MartinSlotSheet } from "@/components/MartinSlotSheet";
import { PriceAlertsSheet } from "@/components/PriceAlertsSheet";
import { emitIsland } from "@/components/motion/DynamicIsland";
import { GlassAccordion } from "@/components/motion/GlassAccordion";
import { RollingNumber } from "@/components/motion/RollingNumber";
import { useSpringIndicator } from "@/components/motion/useSpringIndicator";
import { SlideToConfirm } from "@/components/motion/SlideToConfirm";
import {
  AlertTriangle,
  Bell,
  CandlestickChart,
  ChevronDown,
  FlaskConical,
  Grid3x3,
  PauseCircle,
  PlayCircle,
  Plus,
  PowerOff,
  RefreshCw,
  SlidersHorizontal,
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
  const [activeSlot, setActiveSlot] = useState("default");
  const [showBacktest, setShowBacktest] = useState(false);
  const [showNewSlot, setShowNewSlot] = useState(false);
  const [editingSlotId, setEditingSlotId] = useState<string | null>(null);
  const [showPriceAlerts, setShowPriceAlerts] = useState(false);
  const [pendingConfirm, setPendingConfirm] = useState<MartinConfirmAction | null>(null);
  const [confirmAckChecked, setConfirmAckChecked] = useState(false);
  const [activityTab, setActivityTab] = useState<"fills" | "alerts">("fills");
  const [activityOpen, setActivityOpen] = useState(true);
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
  const [streamLive, setStreamLive] = useState(false);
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

  const martinSlotsInterval = useSseAwareInterval({
    fallbackMs: 5_000,
    connectedMs: 45_000,
  });
  const martinStateInterval = useSseAwareInterval({
    fallbackMs: 2_000,
    connectedMs: 15_000,
  });

  const { data: slots = [] } = useQuery({
    queryKey: ["martinSlots"],
    queryFn: api.getMartinSlots,
    refetchInterval: martinSlotsInterval,
  });

  const { data: state } = useQuery({
    queryKey: ["martinState", activeSlot],
    queryFn: () => api.getMartinState(activeSlot),
    refetchInterval: martinStateInterval,
  });

  const activeSymbol = state?.symbol || "HYPEUSDT";
  const { data: priceAlerts = [] } = useQuery({
    queryKey: ["priceAlerts", activeSymbol],
    queryFn: () => api.getPriceAlerts(activeSymbol, false),
  });

  const {
    data: klines,
    isFetching: fetchingKlines,
    refetch: refetchKlines,
  } = useQuery({
    queryKey: ["martinKlines", activeSlot, interval],
    queryFn: () => api.getMartinKlines(interval, 200, activeSlot),
    refetchOnWindowFocus: false,
  });

  const invalidateAll = async () => {
    await queryClient.invalidateQueries({ queryKey: ["martinState", activeSlot] });
    await queryClient.invalidateQueries({ queryKey: ["martinSlots"] });
  };

  const pauseMutation = useMutation({
    mutationFn: (pause: boolean) =>
      pause ? api.pauseMartin(activeSlot) : api.resumeMartin(activeSlot),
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
    mutationFn: async () => {
      const auth = await confirmBiometricIfEnabled(
        "紧急平仓马丁策略",
        `高危操作：请验证身份以撤单并市价全平 ${activeSymbol}`
      );
      if (!auth.authenticated) {
        throw new Error(auth.reason || "身份验证未通过");
      }
      return api.emergencyCloseMartin(activeSlot);
    },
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

  // Theme sync without recreating chart or losing scroll/zoom
  useEffect(() => {
    chartRef.current?.setStyles(buildChartStyles(theme));
  }, [theme]);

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
        `/api/v1/martin/kline-stream?interval=${encodeURIComponent(interval)}&slot=${encodeURIComponent(activeSlot)}`,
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
  }, [interval, activeSlot, appActive]);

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

    for (const pa of priceAlerts) {
      if (pa.triggered) continue;
      const numPx = Number(pa.target_price);
      if (!Number.isFinite(numPx) || numPx <= 0) continue;
      const isAbove = pa.condition === "ABOVE";
      addLevelLine({
        price: numPx,
        color: isAbove ? "#10b981" : "#f43f5e",
        dashed: true,
        lineWidth: 1.5,
        label: `${isAbove ? "↑" : "↓"} ${pa.target_price}`,
      });
    }
  }, [state, klines, priceAlerts]);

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
      description: `将立即撤销所有 ${activeSymbol} 马丁挂单，并以市价全平当前 ${activeSymbol} 持仓，同时自动暂停马丁策略。`,
      confirmLabel: "确认立即平仓撤单",
      requireCheckbox: `我已知晓风险，确认立即撤销 ${activeSymbol} 挂单并市价全平`,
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
            <button
              type="button"
              onClick={() => setShowBacktest(true)}
              title="回测"
              aria-label="回测"
              className="inline-flex items-center justify-center min-w-10 min-h-10 sm:min-w-8 sm:min-h-8 w-10 h-10 sm:w-8 sm:h-8 rounded-xl sm:rounded-lg border border-surface-border bg-surface-subtle hover:bg-surface-hover text-gray-700 dark:text-gray-200 transition-colors"
            >
              <FlaskConical className="w-4 h-4" />
            </button>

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

        {/* Slot switcher pills */}
        <div className="flex items-center gap-1.5 overflow-x-auto pb-0.5">
          {(slots.length > 0
            ? slots
            : [
                {
                  slot_id: activeSlot,
                  symbol: state?.symbol || "HYPEUSDT",
                  paused: Boolean(state?.paused),
                },
              ]
          ).map((s) => {
            const selected = s.slot_id === activeSlot;
            return (
              <button
                key={s.slot_id}
                type="button"
                onClick={() => setActiveSlot(s.slot_id)}
                className={`inline-flex items-center gap-1.5 px-2.5 py-1 rounded-full text-[11px] font-mono font-semibold border shrink-0 transition-colors ${
                  selected
                    ? "bg-black text-white border-black dark:bg-white dark:text-black dark:border-white"
                    : "bg-surface-subtle text-gray-600 dark:text-gray-300 border-surface-border hover:bg-surface-hover"
                }`}
              >
                <span
                  className={`w-1.5 h-1.5 rounded-full ${
                    s.paused ? "bg-amber-400" : "bg-[#00c076]"
                  }`}
                />
                <span>{s.symbol}</span>
              </button>
            );
          })}
          <button
            type="button"
            onClick={() => {
              setEditingSlotId(null);
              setShowNewSlot(true);
            }}
            aria-label="新增槽位"
            className="inline-flex items-center justify-center w-6 h-6 rounded-full border border-surface-border bg-surface-subtle hover:bg-surface-hover text-gray-600 dark:text-gray-300 shrink-0"
          >
            <Plus className="w-3.5 h-3.5" />
          </button>
          {slots.some((s) => s.slot_id === activeSlot) && (
            <button
              type="button"
              onClick={() => setEditingSlotId(activeSlot)}
              aria-label="编辑当前槽位"
              title="编辑槽位"
              className="inline-flex items-center justify-center w-6 h-6 rounded-full border border-surface-border bg-surface-subtle hover:bg-surface-hover text-gray-600 dark:text-gray-300 shrink-0"
            >
              <SlidersHorizontal className="w-3 h-3" />
            </button>
          )}
        </div>
      </div>

      <MartinBacktestSheet
        open={showBacktest}
        onClose={() => setShowBacktest(false)}
        defaultSymbol={activeSymbol}
        defaultConfig={state?.config}
      />
      <MartinSlotSheet
        open={showNewSlot || Boolean(editingSlotId)}
        onClose={() => {
          setShowNewSlot(false);
          setEditingSlotId(null);
        }}
        onCreated={(id) => setActiveSlot(id)}
        editingSlot={editingSlotId ? slots.find((s) => s.slot_id === editingSlotId) ?? null : null}
        canDelete={slots.length > 1}
        onDeleted={(deletedId) => {
          if (activeSlot === deletedId) {
            setActiveSlot("default");
          }
        }}
      />
      <PriceAlertsSheet
        open={showPriceAlerts}
        onClose={() => setShowPriceAlerts(false)}
        symbol={activeSymbol}
        currentPrice={livePrice ?? state?.position?.mark_price ?? null}
        alerts={priceAlerts}
      />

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
            暂无 {activeSymbol} 持仓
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

            {/* Dynamic cell crisp hairline grid overlay */}
            <div
              className="pointer-events-none absolute inset-0 grid divide-x divide-surface/70 dark:divide-[#0b0f17]/80"
              style={{ gridTemplateColumns: `repeat(${Math.max(1, maxLevels)}, minmax(0, 1fr))` }}
            >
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
        className="bg-surface rounded-2xl border border-surface-border shadow-sm overflow-hidden"
      >
        <div className="border-b border-surface-border bg-surface-subtle shrink-0">
          {/* Row 1: Price + refresh */}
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

            <div className="flex items-center gap-1.5 shrink-0">
              <button
                type="button"
                onClick={() => setShowPriceAlerts(true)}
                title="价格警报"
                aria-label="价格警报"
                className="relative inline-flex items-center justify-center w-8 h-8 rounded-lg border border-surface-border bg-surface hover:bg-surface-hover text-gray-700 dark:text-gray-200 transition-colors"
              >
                <Bell className="w-3.5 h-3.5" />
                {priceAlerts.length > 0 && (
                  <span className="absolute -top-1 -right-1 min-w-[14px] h-[14px] px-0.5 rounded-full bg-amber-500 text-white text-[9px] font-mono font-bold flex items-center justify-center">
                    {priceAlerts.length}
                  </span>
                )}
              </button>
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

          {/* Row 2: Interval selector */}
          <div className="px-3 sm:px-4 pb-2 flex items-center">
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
          className="relative w-full overscroll-contain h-[310px] sm:h-[380px]"
          style={{ touchAction: "pan-y" }}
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
        <div
          className={`px-4 py-2.5 bg-surface-subtle flex items-center justify-between gap-2 ${
            activityOpen ? "border-b border-surface-border" : ""
          }`}
        >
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
              成交 ({Math.min(state?.fills.length ?? 0, MARTIN_FILLS_ROLLING_LIMIT)})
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
              日志 ({Math.min(state?.alerts.length ?? 0, MARTIN_ALERTS_ROLLING_LIMIT)})
            </button>
          </div>

          <button
            type="button"
            aria-expanded={activityOpen}
            onClick={() => setActivityOpen((prev) => !prev)}
            className="inline-flex items-center gap-1 px-2.5 py-1 rounded-lg border border-surface-border bg-surface hover:bg-surface-hover text-[11px] font-semibold text-gray-600 dark:text-gray-300 transition-colors shrink-0"
          >
            <span>{activityOpen ? "折叠" : "展开"}</span>
            <ChevronDown
              className={`w-3.5 h-3.5 transition-transform duration-200 ${
                activityOpen ? "rotate-180" : ""
              }`}
            />
          </button>
        </div>

        <GlassAccordion open={activityOpen}>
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
                {toRollingList(state.fills.slice().reverse(), MARTIN_FILLS_ROLLING_LIMIT).map(
                  ({ seq, item: f }, idx) => (
                    <div
                      key={`${f.time}-${f.type}-${f.price}-${f.quantity}-${idx}`}
                      className="rounded-xl border border-surface-border bg-surface-subtle/40 p-3 space-y-1.5 text-xs"
                    >
                      <div className="flex items-center justify-between gap-2">
                        <div className="flex items-center gap-2 min-w-0">
                          <span className="font-mono text-[11px] font-bold text-gray-400 shrink-0">
                            #{seq}
                          </span>
                          <span
                            className={`px-1.5 py-0.5 rounded text-[10px] font-bold shrink-0 ${
                              f.side === "BUY"
                                ? "bg-[#eafaf3] text-[#008a52] dark:bg-[#00c076]/15 dark:text-[#00c076]"
                                : "bg-[#fef1f2] text-[#f6465d] dark:bg-[#f6465d]/15"
                            }`}
                          >
                            {f.side}
                          </span>
                          <span className="font-semibold text-gray-800 dark:text-gray-200 truncate">
                            {f.type}
                          </span>
                        </div>
                        <span className="font-mono text-[11px] text-gray-400 shrink-0">
                          {f.time}
                        </span>
                      </div>
                      <div className="flex items-center justify-between font-mono text-gray-700 dark:text-gray-300">
                        <span>成交价 ${fmtPrice(f.price)}</span>
                        <span>数量 {fmtSize(f.quantity)}</span>
                      </div>
                    </div>
                  )
                )}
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
                toRollingList(state.alerts.slice().reverse(), MARTIN_ALERTS_ROLLING_LIMIT).map(
                  ({ seq, item: a }, idx) => {
                    const color =
                      a.level === "ERROR"
                        ? "text-[#f6465d]"
                        : a.level === "SUCCESS"
                        ? "text-[#008a52] dark:text-[#00c076]"
                        : a.level === "WARN"
                        ? "text-amber-600 dark:text-amber-400"
                        : "text-gray-600 dark:text-gray-300";
                    return (
                      <div
                        key={`${a.time}-${a.level}-${idx}`}
                        className={`py-2 flex items-start gap-2 ${color}`}
                      >
                        <span className="font-mono text-[11px] font-bold text-gray-400 shrink-0">
                          #{seq}
                        </span>
                        <span className="font-mono text-[11px] text-gray-400 shrink-0">
                          {a.time}
                        </span>
                        <span className="leading-relaxed">{a.message}</span>
                      </div>
                    );
                  }
                )
              )}
            </div>
          )}
        </GlassAccordion>
      </div>

      {/* Confirmation Sheet */}
      <BottomSheet
        open={!!pendingConfirm}
        onClose={() => {
          if (pendingConfirm && !confirmMeta[pendingConfirm].isPending) {
            setPendingConfirm(null);
          }
        }}
        title={pendingConfirm ? confirmMeta[pendingConfirm].title : ""}
        disabled={pendingConfirm ? confirmMeta[pendingConfirm].isPending : false}
        maxWidthClass="sm:max-w-md"
      >
        {pendingConfirm && (
          <div className="space-y-4">
            <div className="flex items-start gap-3">
              <div
                className={`w-9 h-9 rounded-full flex items-center justify-center shrink-0 ${
                  confirmMeta[pendingConfirm].danger
                    ? "bg-[#fef1f2] text-[#f6465d] dark:bg-[#f6465d]/15"
                    : "bg-amber-50 text-amber-500 dark:bg-amber-500/15"
                }`}
              >
                <AlertTriangle className="w-4 h-4" />
              </div>
              <p className="text-xs leading-relaxed text-gray-600 dark:text-gray-300 pt-0.5">
                {confirmMeta[pendingConfirm].description}
              </p>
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
        )}
      </BottomSheet>
    </div>
  );
}
