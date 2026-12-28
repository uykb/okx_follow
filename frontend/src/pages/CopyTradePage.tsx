import { useMemo, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { api } from "@/lib/api";
import { useSseAwareInterval } from "@/lib/useStateDeltaSync";
import {
  AlertTriangle,
  Bot,
  Clock,
  Plus,
  PowerOff,
  RotateCcw,
  ShieldAlert,
  Sliders,
  Wifi,
} from "lucide-react";
import { formatGMT8DateTime, formatGMT8ShortDate } from "@/lib/date";
import { confirmBiometricIfEnabled } from "@/lib/native";
import { COPY_ORDERS_ROLLING_LIMIT } from "@/lib/rollingList";
import { BottomSheet } from "@/components/BottomSheet";
import { CopyOrdersPanel } from "@/components/copytrade/CopyOrdersPanel";
import { CopyRiskSheet } from "@/components/copytrade/CopyRiskSheet";
import { CopyStrategySheet } from "@/components/copytrade/CopyStrategySheet";
import { CopyTargetPickerSheet } from "@/components/copytrade/CopyTargetPickerSheet";
import { DeadJobsSheet } from "@/components/copytrade/DeadJobsSheet";
import { TraderRuleSheet } from "@/components/copytrade/TraderRuleSheet";
import { Trader } from "@/types";
import { emitIsland } from "@/components/motion/DynamicIsland";
import { MachinedToggle } from "@/components/motion/MachinedToggle";
import { RollingNumber } from "@/components/motion/RollingNumber";
import { SlideToConfirm } from "@/components/motion/SlideToConfirm";
import { useSpringIndicator } from "@/components/motion/useSpringIndicator";

function getOrderStatusClass(status: string): string {
  if (status === "FILLED") {
    return "bg-[#eafaf3] text-[#008a52] border border-[#a3e9cb] dark:bg-[#00c076]/15 dark:text-[#00c076] dark:border-[#00c076]/30";
  }
  if (status === "SKIPPED") {
    return "bg-[#fef9e8] text-[#b45309] border border-[#fde68a] dark:bg-amber-500/15 dark:text-amber-300 dark:border-amber-500/30";
  }
  return "bg-[#fef1f2] text-[#e11d48] border border-[#fed4d8] dark:bg-[#f6465d]/15 dark:text-[#f6465d] dark:border-[#f6465d]/30";
}

function getPendingStatusClass(status: string): string {
  if (status === "FILLED" || status === "EXPIRED_FILLED") {
    return "bg-[#eafaf3] text-[#008a52] border border-[#a3e9cb] dark:bg-[#00c076]/15 dark:text-[#00c076] dark:border-[#00c076]/30";
  }
  if (status === "PENDING" || status === "PARTIAL") {
    return "bg-[#fef9e8] text-[#b45309] border border-[#fde68a] dark:bg-amber-500/15 dark:text-amber-300 dark:border-amber-500/30";
  }
  return "bg-surface-hover text-gray-500 dark:text-gray-400 border border-surface-border";
}

function getSideBadgeClass(isLongOrBuy: boolean): string {
  return isLongOrBuy
    ? "bg-[#eafaf3] text-[#008a52] border-[#a3e9cb] dark:bg-[#00c076]/15 dark:text-[#00c076] dark:border-[#00c076]/30"
    : "bg-[#fef1f2] text-[#f6465d] border-[#fed4d8] dark:bg-[#f6465d]/15 dark:text-[#f6465d] dark:border-[#f6465d]/30";
}

type ConfirmActionType = "pause" | "resume" | "reset_circuit" | "emergency_close";

export function CopyTradePage() {
  const queryClient = useQueryClient();
  const [tab, setTab] = useState<"positions" | "pending" | "orders">("positions");
  const riskInterval = useSseAwareInterval({
    fallbackMs: 5_000,
    connectedMs: false,
  });
  const statusInterval = useSseAwareInterval({
    fallbackMs: 3_000,
    connectedMs: 30_000,
  });
  const positionsInterval = useSseAwareInterval({
    enabled: tab === "positions",
    fallbackMs: 3_000,
    connectedMs: 30_000,
  });
  const pendingInterval = useSseAwareInterval({
    enabled: tab === "pending",
    fallbackMs: 3_000,
    connectedMs: false,
  });
  const ordersInterval = useSseAwareInterval({
    enabled: tab === "orders",
    fallbackMs: 3_000,
    connectedMs: false,
  });
  const [posStatus, setPosStatus] = useState<string>("all");
  const [showRiskSheet, setShowRiskSheet] = useState(false);
  const [showStrategySheet, setShowStrategySheet] = useState(false);
  const [showDeadJobsSheet, setShowDeadJobsSheet] = useState(false);
  const [showTargetPicker, setShowTargetPicker] = useState(false);
  const [editingRuleTrader, setEditingRuleTrader] = useState<Trader | null>(null);
  const [pendingConfirm, setPendingConfirm] = useState<ConfirmActionType | null>(null);
  const [confirmAckChecked, setConfirmAckChecked] = useState(false);
  const tabSpring = useSpringIndicator<HTMLDivElement>(tab);

  const invalidateCopytradeAll = async () => {
    await queryClient.invalidateQueries({ queryKey: ["copytradeStatus"] });
    await queryClient.invalidateQueries({ queryKey: ["copytradeRisk"] });
    await queryClient.invalidateQueries({ queryKey: ["copytradeRules"] });
    await queryClient.invalidateQueries({ queryKey: ["copytradePositions"] });
    await queryClient.invalidateQueries({ queryKey: ["copytradePendingOrders"] });
    await queryClient.invalidateQueries({ queryKey: ["copytradeOrders"] });
    await queryClient.invalidateQueries({ queryKey: ["deadOutboxJobs"] });
  };

  const { data: riskStatus } = useQuery({
    queryKey: ["copytradeRisk"],
    queryFn: api.getRiskStatus,
    refetchInterval: riskInterval,
  });

  const { data: copyRules } = useQuery({
    queryKey: ["copytradeRules"],
    queryFn: api.getCopyTradeRules,
    staleTime: 60_000,
  });

  const { data: deadJobs, isLoading: loadingDeadJobs, refetch: refetchDeadJobs } = useQuery({
    queryKey: ["deadOutboxJobs"],
    queryFn: api.getDeadOutboxJobs,
    enabled: showDeadJobsSheet,
  });

  const retryJobMutation = useMutation({
    mutationFn: (id: number) => api.retryOutboxJob(id),
    onSuccess: async () => {
      emitIsland({ message: "已重新投递死信任务", tone: "success" });
      await Promise.all([
        refetchDeadJobs(),
        queryClient.invalidateQueries({ queryKey: ["copytradeStatus"] }),
      ]);
    },
    onError: (err: Error) => {
      emitIsland({ message: `重试失败: ${err.message}`, tone: "error" });
    },
  });

  const dismissJobMutation = useMutation({
    mutationFn: (id: number) => api.dismissOutboxJob(id),
    onSuccess: async () => {
      emitIsland({ message: "已忽略该死信任务", tone: "warning" });
      await Promise.all([
        refetchDeadJobs(),
        queryClient.invalidateQueries({ queryKey: ["copytradeStatus"] }),
      ]);
    },
    onError: (err: Error) => {
      emitIsland({ message: `忽略失败: ${err.message}`, tone: "error" });
    },
  });

  const enableEngineMutation = useMutation({
    mutationFn: () =>
      api.updateSystemConfig({ copytrade_strategy: { enabled: true } }),
    onSuccess: async () => {
      emitIsland({ message: "已开启自动跟单", tone: "success", durationMs: 1600 });
      await invalidateCopytradeAll();
      queryClient.invalidateQueries({ queryKey: ["systemConfig"] });
    },
    onError: (err: Error) => {
      emitIsland({ message: `开启失败: ${err.message}`, tone: "error", durationMs: 3200 });
    },
  });

  const pauseMutation = useMutation({
    mutationFn: (paused: boolean) => (paused ? api.pauseCopyTrade() : api.resumeCopyTrade()),
    onSuccess: async (_, paused) => {
      emitIsland({
        message: paused ? "已人工暂停开仓/加仓（平仓仍自动执行）" : "已恢复自动跟单",
        tone: paused ? "warning" : "success",
      });
      setPendingConfirm(null);
      await invalidateCopytradeAll();
    },
    onError: (err: Error) => {
      emitIsland({ message: `操作失败: ${err.message}`, tone: "error", durationMs: 3200 });
      setPendingConfirm(null);
    },
  });

  const resetCircuitMutation = useMutation({
    mutationFn: async () => {
      const auth = await confirmBiometricIfEnabled("解除自动熔断", "请验证身份以恢复自动跟单");
      if (!auth.authenticated) {
        throw new Error(auth.reason || "身份验证未通过");
      }
      return api.resetRiskCircuit();
    },
    onSuccess: async () => {
      emitIsland({ message: "已解除自动熔断", tone: "success" });
      setPendingConfirm(null);
      await invalidateCopytradeAll();
    },
    onError: (err: Error) => {
      emitIsland({ message: `解除熔断失败: ${err.message}`, tone: "error", durationMs: 3200 });
      setPendingConfirm(null);
    },
  });

  const emergencyCloseMutation = useMutation({
    mutationFn: async () => {
      const auth = await confirmBiometricIfEnabled("紧急一键全平", "高危操作：请验证身份以撤单并市价全平");
      if (!auth.authenticated) {
        throw new Error(auth.reason || "身份验证未通过");
      }
      return api.emergencyClose();
    },
    onSuccess: async (res) => {
      emitIsland({
        message: `紧急全平完成：成功 ${res.closed.length} 个，失败 ${res.failed.length} 个`,
        tone: res.failed.length > 0 ? "warning" : "success",
        durationMs: 3200,
      });
      setPendingConfirm(null);
      setConfirmAckChecked(false);
      await invalidateCopytradeAll();
    },
    onError: (err: Error) => {
      emitIsland({ message: `紧急平仓失败: ${err.message}`, tone: "error", durationMs: 3200 });
      setPendingConfirm(null);
      setConfirmAckChecked(false);
    },
  });

  const openConfirmModal = (action: ConfirmActionType) => {
    setConfirmAckChecked(false);
    setPendingConfirm(action);
  };

  const confirmModalMeta: Record<
    ConfirmActionType,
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
      title: "确认暂停跟单开/加仓？",
      description: "暂停后系统将拦截所有新的开仓（OPEN）与加仓（ADD）信号，已有仓位的减仓（REDUCE）与平仓（CLOSE）仍会继续自动执行。",
      confirmLabel: "确认暂停开仓",
      isPending: pauseMutation.isPending,
      onConfirm: () => pauseMutation.mutate(true),
    },
    resume: {
      title: "确认恢复自动跟单？",
      description: "恢复后系统将重新按照配置自动跟随目标交易员的新开仓与加仓信号。",
      confirmLabel: "确认恢复跟单",
      isPending: pauseMutation.isPending,
      onConfirm: () => pauseMutation.mutate(false),
    },
    reset_circuit: {
      title: "确认解除自动熔断？",
      description: "将重置连续失败计数器并恢复开仓/加仓跟单权限，请确认账户及交易所连接已恢复正常。",
      confirmLabel: "确认解除熔断",
      isPending: resetCircuitMutation.isPending,
      onConfirm: () => resetCircuitMutation.mutate(),
    },
    emergency_close: {
      title: "高危操作确认：一键紧急全平",
      description: "该操作会立即撤销所有活跃挂单，并以市价全平当前全部跟单持仓，执行后不可撤销。",
      confirmLabel: "确认立即全平",
      requireCheckbox: "我已知晓风险，确认立即撤单并市价全平全部持仓",
      danger: true,
      isPending: emergencyCloseMutation.isPending,
      onConfirm: () => emergencyCloseMutation.mutate(),
    },
  };

  const { data: status } = useQuery({
    queryKey: ["copytradeStatus"],
    queryFn: api.getCopyTradeStatus,
    refetchInterval: statusInterval,
  });

  const { data: tradersData } = useQuery({
    queryKey: ["traders"],
    queryFn: () => api.getTraders({ page: 1, page_size: 100 }),
    staleTime: 30000,
  });

  const { data: positionsData, isLoading: loadingPos } = useQuery({
    queryKey: ["copytradePositions"],
    queryFn: () => api.getCopyTradePositions({ status: "all", page: 1, page_size: 100 }),
    refetchInterval: positionsInterval,
  });

  const { data: pendingData, isLoading: loadingPending } = useQuery({
    queryKey: ["copytradePendingOrders"],
    queryFn: () => api.getCopyTradePendingOrders({ page: 1, page_size: 50 }),
    enabled: tab === "pending",
    refetchInterval: pendingInterval,
  });

  const { data: ordersData, isLoading: loadingOrders } = useQuery({
    queryKey: ["copytradeOrders"],
    queryFn: () => api.getCopyTradeOrders({ page: 1, page_size: COPY_ORDERS_ROLLING_LIMIT }),
    enabled: tab === "orders",
    refetchInterval: ordersInterval,
  });

  const allPositions = positionsData?.items || [];
  const openPositions = useMemo(
    () => allPositions.filter((p) => p.status === "open"),
    [allPositions]
  );
  const closedPositions = useMemo(
    () => allPositions.filter((p) => p.status !== "open"),
    [allPositions]
  );
  const positions = useMemo(() => {
    if (posStatus === "open") return openPositions;
    if (posStatus === "closed") return closedPositions;
    return [...openPositions, ...closedPositions];
  }, [posStatus, openPositions, closedPositions]);

  const openPosCount = status?.open_positions_count ?? openPositions.length;
  const closedPosCount = closedPositions.length;
  const allPosCount = positionsData?.total ?? allPositions.length;
  const filteredPosCount =
    posStatus === "open"
      ? openPosCount
      : posStatus === "closed"
      ? closedPosCount
      : allPosCount;

  const pendingOrders = pendingData?.items || [];
  const orders = ordersData?.items || [];
  const totalPnl = parseFloat(status?.total_realized_pnl || "0");
  const unrealizedPnl =
    status?.unrealized_pnl !== undefined && status?.unrealized_pnl !== null
      ? parseFloat(status.unrealized_pnl)
      : null;
  const walletBalance =
    status?.wallet_balance !== undefined && status?.wallet_balance !== null
      ? parseFloat(status.wallet_balance)
      : null;
  const wsConnected = status?.okx_ws?.connected ?? false;
  const wsSubCount = status?.okx_ws?.subscribed_count ?? 0;

  const hasCustomRules = Boolean(
    copyRules &&
      (copyRules.direction_filter !== "BOTH" ||
        (copyRules.symbol_whitelist?.length ?? 0) > 0 ||
        (copyRules.symbol_blacklist?.length ?? 0) > 0)
  );

  const isCircuitBroken = Boolean(riskStatus?.circuit_broken || status?.circuit_broken);
  const isManualPaused = Boolean(riskStatus?.manual_paused || status?.manual_paused);
  const engineDotClass = isCircuitBroken
    ? "bg-crypto-short animate-pulse shadow-[0_0_6px_#f6465d]"
    : isManualPaused
    ? "bg-amber-400 shadow-[0_0_6px_#fbbf24]"
    : status?.enabled
    ? "bg-crypto-long animate-pulse shadow-[0_0_6px_#00c076]"
    : "bg-gray-400";
  const engineStatusTitle = isCircuitBroken
    ? "自动熔断中"
    : isManualPaused
    ? "已人工暂停开仓"
    : status?.enabled
    ? "跟单开启"
    : "仅监控";
  const riskBadgeTitle = riskStatus
    ? `${engineStatusTitle} · 敞口 ${parseFloat(riskStatus.total_exposure_usd || "0").toFixed(1)}U · 今日亏损 ${parseFloat(riskStatus.today_realized_loss_usd || "0").toFixed(2)}U`
    : engineStatusTitle;

  return (
    <div className="space-y-4 md:space-y-5">
      {/* Unified Header & Controls */}
      <div className="bg-surface p-3.5 sm:p-4 md:p-5 rounded-2xl border border-surface-border shadow-sm space-y-3">
        <div className="flex items-center justify-between gap-2">
          <div className="flex items-center gap-2 sm:gap-3 min-w-0">
            <div className="w-8 h-8 sm:w-9 sm:h-9 rounded-xl bg-black dark:bg-white text-white dark:text-black flex items-center justify-center shrink-0 shadow-sm">
              <Bot className="w-4 h-4 sm:w-5 sm:h-5" />
            </div>
            <div className="flex items-center gap-2 min-w-0">
              <h1 className="text-base sm:text-lg md:text-xl font-bold text-gray-900 dark:text-white tracking-tight whitespace-nowrap">
                自动跟单
              </h1>
              <span
                title={engineStatusTitle}
                aria-label={engineStatusTitle}
                className={`w-2 h-2 rounded-full shrink-0 ${engineDotClass}`}
              />
            </div>
          </div>

          <div className="flex items-center gap-1.5 sm:gap-2 shrink-0 text-xs">
            <button
              type="button"
              onClick={() => setShowRiskSheet(true)}
              title="三维风控"
              aria-label="三维风控"
              className={`relative inline-flex items-center justify-center min-w-10 min-h-10 sm:min-w-8 sm:min-h-8 w-10 h-10 sm:w-8 sm:h-8 rounded-xl sm:rounded-lg border transition-colors ${
                isCircuitBroken
                  ? "bg-[#fef1f2] text-[#f6465d] border-[#fed4d8] dark:bg-[#f6465d]/15 dark:border-[#f6465d]/30"
                  : isManualPaused
                  ? "bg-[#fef9e8] text-[#b45309] border-[#fde68a] dark:bg-amber-500/15 dark:text-amber-300 dark:border-amber-500/30"
                  : "bg-[#eafaf3] text-[#008a52] border-[#a3e9cb] dark:bg-[#00c076]/15 dark:text-[#00c076] dark:border-[#00c076]/30"
              }`}
            >
              <ShieldAlert className="w-4 h-4" />
            </button>

            <span
              className={`hidden sm:inline-flex items-center gap-1 px-2 h-8 rounded-lg border font-mono ${
                wsConnected
                  ? "bg-[#eafaf3] text-[#008a52] border-[#a3e9cb] dark:bg-[#00c076]/15 dark:text-[#00c076] dark:border-[#00c076]/30"
                  : "bg-surface-subtle text-gray-600 dark:text-gray-400 border-surface-border"
              }`}
            >
              <Wifi className="w-3.5 h-3.5 shrink-0" />
              <span>{wsSubCount}</span>
            </span>

            <MachinedToggle
              size="sm"
              tone={isManualPaused ? "amber" : "emerald"}
              checked={!isManualPaused && Boolean(status?.enabled)}
              disabled={pauseMutation.isPending || enableEngineMutation.isPending}
              onChange={() => {
                if (!status?.enabled) {
                  enableEngineMutation.mutate();
                } else {
                  openConfirmModal(isManualPaused ? "resume" : "pause");
                }
              }}
              title={
                !status?.enabled
                  ? "跟单引擎未开启（点击开启）"
                  : isManualPaused
                  ? "已暂停开仓（点击恢复跟单）"
                  : "跟单开启中（点击暂停开仓）"
              }
              ariaLabel={
                !status?.enabled
                  ? "开启跟单"
                  : isManualPaused
                  ? "恢复跟单"
                  : "暂停开仓"
              }
            />

            {isCircuitBroken && (
              <button
                type="button"
                disabled={resetCircuitMutation.isPending}
                onClick={() => openConfirmModal("reset_circuit")}
                title="解除熔断"
                aria-label="解除熔断"
                className="inline-flex items-center justify-center min-w-10 min-h-10 sm:min-w-8 sm:min-h-8 w-10 h-10 sm:w-8 sm:h-8 rounded-xl sm:rounded-lg border border-amber-300 bg-amber-50 text-amber-800 hover:bg-amber-100 transition-colors"
              >
                <RotateCcw className="w-4 h-4" />
              </button>
            )}

            <button
              type="button"
              onClick={() => setShowStrategySheet(true)}
              title="跟单配置"
              aria-label="跟单配置"
              className={`relative inline-flex items-center justify-center min-w-10 min-h-10 sm:min-w-8 sm:min-h-8 w-10 h-10 sm:w-8 sm:h-8 rounded-xl sm:rounded-lg border transition-colors ${
                showStrategySheet
                  ? "border-black bg-black text-white dark:border-white dark:bg-white dark:text-black"
                  : "border-surface-border bg-surface-subtle hover:bg-surface-hover text-gray-700 dark:text-gray-200"
              }`}
            >
              <Sliders className="w-4 h-4" />
              {hasCustomRules && (
                <span className="absolute top-1.5 right-1.5 w-1.5 h-1.5 rounded-full bg-[#00c076]" />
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

        {/* Inline status pills (replaces hover-only tooltips on mobile) */}
        <div className="flex flex-wrap items-center gap-1.5 text-[11px] font-mono">
          <span
            className={`inline-flex items-center gap-1 px-2 py-0.5 rounded-full border font-semibold ${
              isCircuitBroken
                ? "bg-[#fef1f2] text-[#e11d48] border-[#fed4d8] dark:bg-[#f6465d]/15 dark:text-[#f6465d] dark:border-[#f6465d]/30"
                : isManualPaused
                ? "bg-[#fef9e8] text-[#b45309] border-[#fde68a] dark:bg-amber-500/15 dark:text-amber-300 dark:border-amber-500/30"
                : status?.enabled
                ? "bg-[#eafaf3] text-[#008a52] border-[#a3e9cb] dark:bg-[#00c076]/15 dark:text-[#00c076] dark:border-[#00c076]/30"
                : "bg-surface-subtle text-gray-500 dark:text-gray-400 border-surface-border"
            }`}
          >
            {engineStatusTitle}
          </span>
          <span
            className={`sm:hidden inline-flex items-center gap-1 px-2 py-0.5 rounded-full border ${
              wsConnected
                ? "bg-[#eafaf3] text-[#008a52] border-[#a3e9cb] dark:bg-[#00c076]/15 dark:text-[#00c076] dark:border-[#00c076]/30"
                : "bg-surface-subtle text-gray-500 dark:text-gray-400 border-surface-border"
            }`}
          >
            <Wifi className="w-3 h-3" />
            <span>WS {wsSubCount}</span>
          </span>
          {status?.user_stream_connected && (
            <span className="inline-flex items-center gap-1 px-2 py-0.5 rounded-full border bg-[#eafaf3] text-[#008a52] border-[#a3e9cb] dark:bg-[#00c076]/15 dark:text-[#00c076] dark:border-[#00c076]/30">
              <span className="w-1.5 h-1.5 rounded-full bg-[#00c076]" />
              <span>回报流</span>
            </span>
          )}
          {riskStatus && (
            <>
              <span className="px-2 py-0.5 rounded-full bg-surface-subtle border border-surface-border text-gray-600 dark:text-gray-300">
                敞口 {parseFloat(riskStatus.total_exposure_usd || "0").toFixed(1)}U
              </span>
              <span className="px-2 py-0.5 rounded-full bg-surface-subtle border border-surface-border text-gray-600 dark:text-gray-300">
                日亏 {parseFloat(riskStatus.today_realized_loss_usd || "0").toFixed(2)}U
              </span>
            </>
          )}
          {hasCustomRules && (
            <span className="px-2 py-0.5 rounded-full bg-[#eafaf3] text-[#008a52] border border-[#a3e9cb] dark:bg-[#00c076]/15 dark:text-[#00c076] dark:border-[#00c076]/30">
              自定义规则
            </span>
          )}
          {(status?.dead_jobs_count ?? 0) > 0 && (
            <button
              type="button"
              onClick={() => setShowDeadJobsSheet(true)}
              className="inline-flex items-center gap-1 px-2.5 py-0.5 rounded-full bg-[#fef1f2] text-[#e11d48] border border-[#fed4d8] dark:bg-[#f6465d]/15 dark:text-[#f6465d] dark:border-[#f6465d]/30 font-bold active:scale-95 transition-transform"
            >
              <span>死信 {status?.dead_jobs_count} · 点击处理</span>
            </button>
          )}
          {(riskStatus?.circuit_reason || status?.circuit_reason) && (
            <span className="text-[#f6465d] font-medium">
              ({riskStatus?.circuit_reason || status?.circuit_reason})
            </span>
          )}
        </div>
      </div>

      {/* Single-row Target Signal Strip */}
      <div className="flex items-center gap-1.5 overflow-x-auto no-scrollbar pb-0.5">
        {(tradersData?.items || [])
          .filter((t) => t.is_copy_target)
          .map((t) => {
            const exShort =
              t.exchange === "binance_lead" || t.exchange === "binance"
                ? "BN"
                : t.exchange === "hyperliquid"
                ? "HL"
                : t.exchange === "webhook"
                ? "WH"
                : "OKX";
            return (
              <button
                key={t.id}
                type="button"
                onClick={() => setEditingRuleTrader(t)}
                className="inline-flex items-center gap-1.5 shrink-0 px-2.5 py-1.5 rounded-full bg-surface border border-surface-border hover:bg-surface-hover text-[11px] font-semibold text-gray-900 dark:text-white transition-colors"
              >
                {t.copy_rule?.enabled && (
                  <span className="w-1.5 h-1.5 rounded-full bg-[#00c076] shrink-0" />
                )}
                <span className="font-mono text-gray-400">#{t.slot_no ?? t.id}</span>
                <span className="max-w-[96px] truncate">
                  {t.nick_name || t.unique_code.slice(-6)}
                </span>
                <span className="font-mono text-[10px] text-gray-400">{exShort}</span>
              </button>
            );
          })}
        <button
          type="button"
          onClick={() => setShowTargetPicker(true)}
          className="inline-flex items-center gap-1 shrink-0 px-2.5 py-1.5 rounded-full border border-dashed border-surface-border bg-surface/60 hover:bg-surface text-[11px] font-semibold text-gray-600 dark:text-gray-300 transition-colors"
        >
          <Plus className="w-3 h-3" />
          <span>选择信号</span>
        </button>
      </div>

      {/* Slim 1-Row Account Strip */}
      <div className="bg-surface rounded-xl border border-surface-border shadow-sm px-4 py-2.5 grid grid-cols-3 divide-x divide-surface-border text-xs">
        <div className="pr-3">
          <span className="text-[11px] text-gray-400 block">钱包</span>
          <span className="font-mono font-bold text-sm text-gray-900 dark:text-white">
            <RollingNumber value={walletBalance} format={(v) => `${v.toFixed(2)} U`} />
          </span>
        </div>
        <div className="px-3">
          <span className="text-[11px] text-gray-400 block">浮盈</span>
          <span
            className={`font-mono font-bold text-sm ${
              unrealizedPnl === null
                ? "text-gray-400"
                : unrealizedPnl >= 0
                ? "text-[#008a52] dark:text-[#00c076]"
                : "text-[#f6465d]"
            }`}
          >
            <RollingNumber
              value={unrealizedPnl}
              format={(v) => `${v >= 0 ? "+" : ""}${v.toFixed(2)} U`}
              flashOnChange
            />
          </span>
        </div>
        <div className="pl-3">
          <span className="text-[11px] text-gray-400 block">累计</span>
          <span
            className={`font-mono font-bold text-sm ${
              totalPnl >= 0 ? "text-[#008a52] dark:text-[#00c076]" : "text-[#f6465d]"
            }`}
          >
            <RollingNumber
              value={totalPnl}
              format={(v) => `${v >= 0 ? "+" : ""}${v.toFixed(2)} U`}
              flashOnChange
            />
          </span>
        </div>
      </div>

      {/* Tabs & Status Filter */}
      <div className="flex flex-col sm:flex-row sm:items-center justify-between gap-2.5 bg-surface p-2 sm:p-2.5 rounded-2xl border border-surface-border shadow-sm">
        <div
          ref={tabSpring.containerRef}
          className="relative flex items-center gap-1 bg-surface-subtle p-1 rounded-xl border border-surface-border/70 overflow-x-auto"
        >
          <span
            aria-hidden="true"
            className={`pointer-events-none absolute top-0 left-0 rounded-lg bg-black dark:bg-white shadow-sm ${
              tabSpring.animate ? "motion-spring-pill" : ""
            }`}
            style={tabSpring.indicatorStyle}
          />
          <button
            ref={tabSpring.registerItem("positions")}
            type="button"
            onClick={() => setTab("positions")}
            className={`relative z-10 whitespace-nowrap shrink-0 px-3 sm:px-3.5 py-1.5 rounded-lg text-xs font-bold transition-colors ${
              tab === "positions"
                ? "text-white dark:text-black"
                : "text-gray-500 dark:text-gray-400 hover:text-black dark:hover:text-white"
            }`}
          >
            持仓 ({filteredPosCount})
          </button>

          <button
            ref={tabSpring.registerItem("pending")}
            type="button"
            onClick={() => setTab("pending")}
            className={`relative z-10 whitespace-nowrap shrink-0 px-3 sm:px-3.5 py-1.5 rounded-lg text-xs font-bold transition-colors inline-flex items-center gap-1.5 ${
              tab === "pending"
                ? "text-white dark:text-black"
                : "text-gray-500 dark:text-gray-400 hover:text-black dark:hover:text-white"
            }`}
          >
            <Clock className="w-3.5 h-3.5 shrink-0" />
            <span>挂单 ({pendingData?.total ?? 0})</span>
          </button>

          <button
            ref={tabSpring.registerItem("orders")}
            type="button"
            onClick={() => setTab("orders")}
            className={`relative z-10 whitespace-nowrap shrink-0 px-3 sm:px-3.5 py-1.5 rounded-lg text-xs font-bold transition-colors ${
              tab === "orders"
                ? "text-white dark:text-black"
                : "text-gray-500 dark:text-gray-400 hover:text-black dark:hover:text-white"
            }`}
          >
            流水 ({Math.min(ordersData?.total ?? 0, COPY_ORDERS_ROLLING_LIMIT)})
          </button>
        </div>

        {tab === "positions" && (
          <div className="flex items-center gap-1.5 pt-2 sm:pt-0 border-t sm:border-t-0 border-surface-border">
            {[
              { value: "all", label: `全部 (${allPosCount})` },
              { value: "open", label: `持仓 (${openPosCount})` },
              { value: "closed", label: `已平 (${closedPosCount})` },
            ].map((opt) => (
              <button
                key={opt.value}
                type="button"
                onClick={() => setPosStatus(opt.value)}
                className={`flex-1 sm:flex-initial px-2.5 py-1.5 rounded-lg text-xs font-semibold border transition-colors whitespace-nowrap ${
                  posStatus === opt.value
                    ? "bg-surface-hover border-gray-400 dark:border-gray-500 text-gray-900 dark:text-white shadow-xs"
                    : "bg-surface-subtle border-surface-border text-gray-500 dark:text-gray-400 hover:text-gray-900 dark:hover:text-white"
                }`}
              >
                {opt.label}
              </button>
            ))}
          </div>
        )}
      </div>

      {/* Tab Content */}
      {tab === "positions" ? (
        <div className="grid grid-cols-1 md:grid-cols-2 gap-3">
          {loadingPos ? (
            <div className="md:col-span-2 bg-surface p-6 rounded-xl border border-surface-border text-center text-gray-400 text-sm">
              加载跟单持仓中...
            </div>
          ) : positions.length === 0 ? (
            <div className="md:col-span-2 bg-surface p-8 rounded-xl border border-surface-border text-center text-gray-400 text-sm">
              暂无跟单持仓
            </div>
          ) : (
            positions.map((p) => {
              const pnl = p.realized_pnl ? parseFloat(p.realized_pnl) : null;
              const liveUpl = p.unrealized_pnl ? parseFloat(p.unrealized_pnl) : null;
              const notional = parseFloat(p.notional_usd || "0");
              const isOpen = p.status === "open";
              const hasPending =
                p.pending_status === "PENDING" || p.pending_status === "PARTIAL";

              return (
                <div
                  key={p.id}
                  className={
                    isOpen
                      ? "bg-surface rounded-xl border border-surface-border p-4 shadow-sm space-y-3"
                      : "bg-surface/55 dark:bg-surface/40 rounded-xl border border-surface-border/60 p-4 space-y-3 opacity-65 transition-opacity"
                  }
                >
                  <div className="flex items-start justify-between gap-2">
                    <div className="min-w-0">
                      <div className="flex items-center gap-2 flex-wrap">
                        <span
                          className={`font-mono font-extrabold text-base ${
                            isOpen
                              ? "text-gray-900 dark:text-white"
                              : "text-gray-600 dark:text-gray-300"
                          }`}
                        >
                          {p.binance_symbol}
                        </span>
                        <span
                          className={`px-2 py-0.5 rounded text-[11px] font-bold border ${getSideBadgeClass(
                            p.side === "long"
                          )}`}
                        >
                          {p.side === "long" ? "做多" : "做空"} {p.leverage}x
                        </span>
                        <span
                          className={`px-1.5 py-0.5 rounded text-[10px] font-mono font-semibold border ${
                            isOpen
                              ? "bg-[#eafaf3] text-[#008a52] border-[#a3e9cb] dark:bg-[#00c076]/15 dark:text-[#00c076] dark:border-[#00c076]/30"
                              : "bg-surface-hover text-gray-500 dark:text-gray-400 border-surface-border"
                          }`}
                        >
                          {isOpen ? "OPEN" : "已平仓"}
                        </span>
                        {p.is_reversed && (
                          <span className="px-1.5 py-0.5 rounded text-[10px] font-semibold border bg-[#fef9e8] text-[#b45309] border-[#fde68a] dark:bg-amber-500/15 dark:text-amber-300 dark:border-amber-500/30">
                            反向
                          </span>
                        )}
                        {p.tp_pct && (
                          <span className="px-1.5 py-0.5 rounded text-[10px] font-mono border bg-[#eafaf3] text-[#008a52] border-[#a3e9cb] dark:bg-[#00c076]/15 dark:text-[#00c076] dark:border-[#00c076]/30">
                            TP {parseFloat(p.tp_pct)}%
                          </span>
                        )}
                        {p.sl_pct && (
                          <span className="px-1.5 py-0.5 rounded text-[10px] font-mono border bg-[#fef1f2] text-[#e11d48] border-[#fed4d8] dark:bg-[#f6465d]/15 dark:text-[#f6465d] dark:border-[#f6465d]/30">
                            SL {parseFloat(p.sl_pct)}%
                          </span>
                        )}
                        {p.trader_nick_name && (
                          <span className="px-1.5 py-0.5 rounded text-[10px] font-mono bg-surface-subtle border border-surface-border text-gray-500 dark:text-gray-300 truncate max-w-[120px]">
                            #{p.trader_slot_no ?? p.trader_id} {p.trader_nick_name}
                          </span>
                        )}
                      </div>
                      {hasPending && (
                        <span className="inline-block mt-1.5 px-1.5 py-0.5 rounded text-[11px] font-mono bg-[#fef9e8] text-[#b45309] border border-[#fde68a] dark:bg-amber-500/15 dark:text-amber-300 dark:border-amber-500/30">
                          待补齐 {p.pending_qty} @ {p.pending_price}
                        </span>
                      )}
                    </div>

                    <div className="text-right shrink-0">
                      {isOpen && liveUpl !== null ? (
                        <div>
                          <span className="block text-[10px] text-gray-400">未实现盈亏</span>
                          <span
                            className={`font-mono font-extrabold text-sm ${
                              liveUpl >= 0
                                ? "text-[#008a52] dark:text-[#00c076]"
                                : "text-[#f6465d]"
                            }`}
                          >
                            {liveUpl >= 0 ? "+" : ""}
                            {liveUpl.toFixed(2)} U
                          </span>
                        </div>
                      ) : pnl !== null ? (
                        <div>
                          <span className="block text-[10px] text-gray-400">已实现盈亏</span>
                          <span
                            className={`font-mono font-extrabold text-sm ${
                              pnl >= 0
                                ? "text-[#008a52] dark:text-[#00c076]"
                                : "text-[#f6465d]"
                            }`}
                          >
                            {pnl >= 0 ? "+" : ""}
                            {pnl.toFixed(2)} U
                          </span>
                        </div>
                      ) : notional > 0 ? (
                        <div>
                          <span className="block text-[10px] text-gray-400">名义价值</span>
                          <span className="font-mono font-bold text-sm text-gray-900 dark:text-white">
                            ${notional.toFixed(2)}
                          </span>
                        </div>
                      ) : null}
                    </div>
                  </div>

                  <div className="grid grid-cols-2 gap-2.5 pt-2.5 border-t border-surface-border text-xs">
                    <div>
                      <span className="text-[11px] text-gray-400 block">持仓数量</span>
                      <span className="font-mono font-bold text-gray-900 dark:text-white">
                        {p.binance_qty}
                      </span>
                    </div>
                    <div className="text-right">
                      <span className="text-[11px] text-gray-400 block">开仓均价</span>
                      <span className="font-mono font-bold text-gray-900 dark:text-white">
                        {parseFloat(p.open_price).toFixed(4)}
                      </span>
                    </div>
                    {isOpen && p.mark_price && (
                      <>
                        <div>
                          <span className="text-[11px] text-gray-400 block">当前标记价</span>
                          <span className="font-mono font-semibold text-gray-800 dark:text-gray-200">
                            {parseFloat(p.mark_price).toFixed(4)}
                          </span>
                        </div>
                        <div className="text-right">
                          <span className="text-[11px] text-gray-400 block">名义价值</span>
                          <span className="font-mono font-semibold text-gray-800 dark:text-gray-200">
                            ${notional.toFixed(2)}
                          </span>
                        </div>
                      </>
                    )}
                    {p.close_price && (
                      <>
                        <div>
                          <span className="text-[11px] text-gray-400 block">平仓均价</span>
                          <span className="font-mono font-semibold text-gray-800 dark:text-gray-200">
                            {p.close_price}
                          </span>
                        </div>
                        <div className="text-right">
                          <span className="text-[11px] text-gray-400 block">平仓时间</span>
                          <span className="font-mono text-gray-500 dark:text-gray-400">
                            {formatGMT8ShortDate(p.closed_at || p.updated_at)}
                          </span>
                        </div>
                      </>
                    )}
                  </div>

                  <div className="pt-2 border-t border-surface-border flex items-center justify-between text-[11px] font-mono text-gray-500 dark:text-gray-400">
                    <span className="inline-flex items-center gap-1">
                      <Clock className="w-3 h-3 text-gray-400 shrink-0" />
                      更新 {formatGMT8DateTime(p.updated_at)}
                    </span>
                  </div>
                </div>
              );
            })
          )}
        </div>
      ) : tab === "pending" ? (
        <CopyOrdersPanel
          mode="pending"
          pendingOrders={pendingOrders}
          orders={orders}
          loading={loadingPending}
          getSideBadgeClass={getSideBadgeClass}
          getPendingStatusClass={getPendingStatusClass}
          getOrderStatusClass={getOrderStatusClass}
        />
      ) : (
        <CopyOrdersPanel
          mode="orders"
          pendingOrders={pendingOrders}
          orders={orders}
          loading={loadingOrders}
          getSideBadgeClass={getSideBadgeClass}
          getPendingStatusClass={getPendingStatusClass}
          getOrderStatusClass={getOrderStatusClass}
        />
      )}

      <DeadJobsSheet
        open={showDeadJobsSheet}
        onClose={() => setShowDeadJobsSheet(false)}
        deadJobs={deadJobs}
        fallbackCount={status?.dead_jobs_count}
        loading={loadingDeadJobs}
        busy={dismissJobMutation.isPending || retryJobMutation.isPending}
        onRetry={(id) => retryJobMutation.mutate(id)}
        onDismiss={(id) => dismissJobMutation.mutate(id)}
      />

      <BottomSheet
        open={Boolean(pendingConfirm)}
        onClose={() => setPendingConfirm(null)}
        title={pendingConfirm ? confirmModalMeta[pendingConfirm].title : undefined}
        disabled={pendingConfirm ? confirmModalMeta[pendingConfirm].isPending : false}
      >
        {pendingConfirm && (
          <div className="space-y-4">
            <div className="flex items-start gap-3.5">
              <div
                className={`w-10 h-10 rounded-full flex items-center justify-center shrink-0 ${
                  confirmModalMeta[pendingConfirm].danger
                    ? "bg-[#fef1f2] text-[#f6465d] dark:bg-[#f6465d]/15"
                    : "bg-amber-50 text-amber-500 dark:bg-amber-500/15"
                }`}
              >
                <AlertTriangle className="w-5 h-5" />
              </div>
              <p className="text-xs leading-relaxed text-gray-600 dark:text-gray-300 pt-1">
                {confirmModalMeta[pendingConfirm].description}
              </p>
            </div>

            {confirmModalMeta[pendingConfirm].requireCheckbox && (
              <label className="flex items-start gap-2 rounded-lg border border-[#fed4d8] bg-[#fef1f2] dark:bg-[#f6465d]/10 dark:border-[#f6465d]/30 p-3 text-xs text-[#e11d48] dark:text-[#f6465d] cursor-pointer">
                <input
                  type="checkbox"
                  checked={confirmAckChecked}
                  onChange={(e) => setConfirmAckChecked(e.target.checked)}
                  className="mt-0.5 rounded border-[#f6465d]"
                />
                <span className="font-medium select-none">
                  {confirmModalMeta[pendingConfirm].requireCheckbox}
                </span>
              </label>
            )}

            {confirmModalMeta[pendingConfirm].danger ? (
              <div className="space-y-2.5 pt-1">
                <SlideToConfirm
                  danger
                  label="向右滑动确认立即全平"
                  confirmedLabel="正在执行全平..."
                  disabled={
                    confirmModalMeta[pendingConfirm].isPending ||
                    (Boolean(confirmModalMeta[pendingConfirm].requireCheckbox) && !confirmAckChecked)
                  }
                  isPending={confirmModalMeta[pendingConfirm].isPending}
                  resetKey={pendingConfirm}
                  onConfirm={() => confirmModalMeta[pendingConfirm].onConfirm()}
                />
                <div className="flex justify-end">
                  <button
                    type="button"
                    disabled={confirmModalMeta[pendingConfirm].isPending}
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
                  disabled={confirmModalMeta[pendingConfirm].isPending}
                  onClick={() => setPendingConfirm(null)}
                  className="px-3.5 py-1.5 rounded-lg border border-surface-border bg-surface-subtle hover:bg-surface-hover text-xs font-semibold text-gray-700 dark:text-gray-200 disabled:opacity-50"
                >
                  取消
                </button>
                <button
                  type="button"
                  disabled={
                    confirmModalMeta[pendingConfirm].isPending ||
                    (Boolean(confirmModalMeta[pendingConfirm].requireCheckbox) && !confirmAckChecked)
                  }
                  onClick={() => confirmModalMeta[pendingConfirm].onConfirm()}
                  className="px-4 py-1.5 rounded-lg text-xs font-bold text-white transition-colors disabled:opacity-50 bg-black hover:bg-gray-800 dark:bg-white dark:text-black dark:hover:bg-gray-200"
                >
                  {confirmModalMeta[pendingConfirm].isPending
                    ? "执行中..."
                    : confirmModalMeta[pendingConfirm].confirmLabel}
                </button>
              </div>
            )}
          </div>
        )}
      </BottomSheet>

      <CopyTargetPickerSheet
        open={showTargetPicker}
        onClose={() => setShowTargetPicker(false)}
        traders={tradersData?.items || []}
        copytradeEnabled={Boolean(status?.enabled)}
        onOpenRule={(t) => {
          setShowTargetPicker(false);
          setEditingRuleTrader(t);
        }}
      />

      <TraderRuleSheet
        open={Boolean(editingRuleTrader)}
        onClose={() => setEditingRuleTrader(null)}
        trader={editingRuleTrader}
      />

      <CopyRiskSheet
        open={showRiskSheet}
        onClose={() => setShowRiskSheet(false)}
        riskStatus={riskStatus}
        onResetCircuit={() => openConfirmModal("reset_circuit")}
      />

      <CopyStrategySheet
        open={showStrategySheet}
        onClose={() => setShowStrategySheet(false)}
        traders={tradersData?.items || []}
        copyRules={copyRules}
      />
    </div>
  );
}
