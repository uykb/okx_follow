import { useEffect, useMemo, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { api } from "@/lib/api";
import { useAppActive } from "@/lib/appVisibility";
import {
  AlertTriangle,
  Bot,
  Check,
  Clock,
  Copy,
  Plus,
  PowerOff,
  RotateCcw,
  ShieldAlert,
  Sliders,
  Trash2,
  Wifi,
  X,
} from "lucide-react";
import { formatGMT8DateTime, formatGMT8ShortDate } from "@/lib/date";
import { confirmBiometricIfEnabled } from "@/lib/native";
import { BottomSheet } from "@/components/BottomSheet";
import { emitIsland } from "@/components/motion/DynamicIsland";
import { MachinedToggle } from "@/components/motion/MachinedToggle";
import { RollingNumber } from "@/components/motion/RollingNumber";
import { GlassPopover } from "@/components/motion/GlassPopover";
import { SlideToConfirm } from "@/components/motion/SlideToConfirm";
import { useSpringIndicator } from "@/components/motion/useSpringIndicator";

function formatShortCode(code: string): string {
  const trimmed = code.trim();
  if (trimmed.length <= 10) return trimmed;
  return `${trimmed.slice(0, 4)}…${trimmed.slice(-4)}`;
}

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
  const appActive = useAppActive();
  const [tab, setTab] = useState<"positions" | "pending" | "orders">("positions");
  const [posStatus, setPosStatus] = useState<string>("all");
  const [copiedWhitelist, setCopiedWhitelist] = useState(false);
  const [showRuleEditor, setShowRuleEditor] = useState(false);
  const [showDeadJobsSheet, setShowDeadJobsSheet] = useState(false);
  const [pendingConfirm, setPendingConfirm] = useState<ConfirmActionType | null>(null);
  const [confirmAckChecked, setConfirmAckChecked] = useState(false);
  const [riskFeedback, setRiskFeedback] = useState<string | null>(null);
  const [ruleForm, setRuleForm] = useState<{
    direction_filter: string;
    symbol_whitelist: string[];
    symbol_blacklist: string[];
  }>({
    direction_filter: "BOTH",
    symbol_whitelist: [],
    symbol_blacklist: [],
  });
  const [blacklistInput, setBlacklistInput] = useState("");
  const [whitelistInput, setWhitelistInput] = useState("");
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
    refetchInterval: appActive ? 5000 : false,
  });

  const { data: copyRules } = useQuery({
    queryKey: ["copytradeRules"],
    queryFn: api.getCopyTradeRules,
    refetchInterval: appActive ? 10000 : false,
  });

  useEffect(() => {
    if (!copyRules || showRuleEditor) return;
    setRuleForm({
      direction_filter: copyRules.direction_filter || "BOTH",
      symbol_whitelist: copyRules.symbol_whitelist || [],
      symbol_blacklist: copyRules.symbol_blacklist || [],
    });
  }, [copyRules, showRuleEditor]);

  const addSymbolChip = (kind: "symbol_blacklist" | "symbol_whitelist", raw: string) => {
    const tokens = raw
      .split(/[\s,，]+/)
      .map((t) => t.trim().toUpperCase())
      .filter(Boolean);
    if (tokens.length === 0) return;
    setRuleForm((prev) => {
      const next = Array.from(new Set([...prev[kind], ...tokens]));
      return { ...prev, [kind]: next };
    });
    if (kind === "symbol_blacklist") setBlacklistInput("");
    else setWhitelistInput("");
  };

  const removeSymbolChip = (kind: "symbol_blacklist" | "symbol_whitelist", sym: string) => {
    setRuleForm((prev) => ({
      ...prev,
      [kind]: prev[kind].filter((item) => item !== sym),
    }));
  };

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

  const pauseMutation = useMutation({
    mutationFn: (paused: boolean) => (paused ? api.pauseCopyTrade() : api.resumeCopyTrade()),
    onSuccess: async (_, paused) => {
      const msg = paused ? "已人工暂停开仓/加仓（平仓仍自动执行）" : "已恢复自动跟单";
      setRiskFeedback(msg);
      emitIsland({ message: paused ? "已暂停新开/加仓" : "已恢复自动跟单", tone: paused ? "warning" : "success" });
      setPendingConfirm(null);
      await invalidateCopytradeAll();
    },
    onError: (err: Error) => {
      const msg = `操作失败: ${err.message}`;
      setRiskFeedback(msg);
      emitIsland({ message: msg, tone: "error", durationMs: 3200 });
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
      setRiskFeedback("已解除自动熔断");
      emitIsland({ message: "已解除自动熔断", tone: "success" });
      setPendingConfirm(null);
      await invalidateCopytradeAll();
    },
    onError: (err: Error) => {
      const msg = `解除熔断失败: ${err.message}`;
      setRiskFeedback(msg);
      emitIsland({ message: msg, tone: "error", durationMs: 3200 });
      setPendingConfirm(null);
    },
  });

  const updateRulesMutation = useMutation({
    mutationFn: api.updateCopyTradeRules,
    onSuccess: async () => {
      setShowRuleEditor(false);
      setRiskFeedback("跟单规则已更新（平仓/减仓信号始终豁免）");
      emitIsland({ message: "跟单规则已保存", tone: "success" });
      await invalidateCopytradeAll();
    },
    onError: (err: Error) => {
      const msg = `规则保存失败: ${err.message}`;
      setRiskFeedback(msg);
      emitIsland({ message: msg, tone: "error", durationMs: 3200 });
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
      const msg = `紧急平仓完成：成功 ${res.closed.length} 个，失败 ${res.failed.length} 个`;
      setRiskFeedback(msg);
      emitIsland({
        message: `紧急全平完成：成功 ${res.closed.length}，失败 ${res.failed.length}`,
        tone: res.failed.length > 0 ? "warning" : "success",
        durationMs: 3200,
      });
      setPendingConfirm(null);
      setConfirmAckChecked(false);
      await invalidateCopytradeAll();
    },
    onError: (err: Error) => {
      const msg = `紧急平仓失败: ${err.message}`;
      setRiskFeedback(msg);
      emitIsland({ message: msg, tone: "error", durationMs: 3200 });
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
    refetchInterval: appActive ? 3000 : false,
  });

  const { data: tradersData } = useQuery({
    queryKey: ["traders"],
    queryFn: () => api.getTraders({ page: 1, page_size: 100 }),
    staleTime: 30000,
  });

  const { data: positionsData, isLoading: loadingPos } = useQuery({
    queryKey: ["copytradePositions"],
    queryFn: () => api.getCopyTradePositions({ status: "all", page: 1, page_size: 100 }),
    refetchInterval: appActive && tab === "positions" ? 3000 : false,
  });

  const { data: pendingData, isLoading: loadingPending } = useQuery({
    queryKey: ["copytradePendingOrders"],
    queryFn: () => api.getCopyTradePendingOrders({ page: 1, page_size: 50 }),
    refetchInterval: appActive && tab === "pending" ? 3000 : false,
  });

  const { data: ordersData, isLoading: loadingOrders } = useQuery({
    queryKey: ["copytradeOrders"],
    queryFn: () => api.getCopyTradeOrders({ page: 1, page_size: 50 }),
    refetchInterval: appActive && tab === "orders" ? 3000 : false,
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

  const traderNameMap = useMemo(() => {
    const map = new Map<string, string>();
    for (const t of tradersData?.items || []) {
      if (t.nick_name) {
        map.set(t.unique_code, t.nick_name);
      }
    }
    return map;
  }, [tradersData]);

  const targetCodes = status?.target_trader_codes || [];
  const whitelistFullText = targetCodes.join(", ") || "未配置";

  const whitelistDisplayDesktop = useMemo(() => {
    if (targetCodes.length === 0) return "未配置";
    return targetCodes
      .map((code) => {
        const nick = traderNameMap.get(code);
        return nick ? `${nick} (${formatShortCode(code)})` : code;
      })
      .join(", ");
  }, [targetCodes, traderNameMap]);

  const handleCopyWhitelist = () => {
    if (targetCodes.length === 0) return;
    navigator.clipboard.writeText(targetCodes.join(","));
    setCopiedWhitelist(true);
    emitIsland({ message: "已复制跟单目标白名单", tone: "info", durationMs: 1600 });
    setTimeout(() => setCopiedWhitelist(false), 1500);
  };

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
            <GlassPopover
              align="end"
              ariaLabel="查看风控状态明细"
              trigger={
                <span
                  title={riskBadgeTitle}
                  className={`inline-flex items-center justify-center min-w-10 min-h-10 sm:min-w-8 sm:min-h-8 w-10 h-10 sm:w-8 sm:h-8 rounded-xl sm:rounded-lg border cursor-pointer transition-transform active:scale-95 ${
                    isCircuitBroken
                      ? "bg-[#fef1f2] text-[#f6465d] border-[#fed4d8] dark:bg-[#f6465d]/15 dark:border-[#f6465d]/30"
                      : isManualPaused
                      ? "bg-[#fef9e8] text-[#b45309] border-[#fde68a] dark:bg-amber-500/15 dark:text-amber-300 dark:border-amber-500/30"
                      : "bg-[#eafaf3] text-[#008a52] border-[#a3e9cb] dark:bg-[#00c076]/15 dark:text-[#00c076] dark:border-[#00c076]/30"
                  }`}
                >
                  <ShieldAlert className="w-4 h-4" />
                </span>
              }
              content={
                <div className="space-y-1.5">
                  <div className="font-bold text-gray-900 dark:text-white flex items-center gap-1.5">
                    <ShieldAlert className="w-3.5 h-3.5 shrink-0" />
                    <span>风控保护状态</span>
                  </div>
                  <p className="text-[11px] leading-relaxed text-gray-600 dark:text-gray-300">
                    {riskBadgeTitle}
                  </p>
                  <p className="text-[10px] text-gray-400 dark:text-gray-500">
                    减仓与平仓信号始终豁免拦截。
                  </p>
                </div>
              }
            />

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
              disabled={pauseMutation.isPending}
              onChange={() => openConfirmModal(isManualPaused ? "resume" : "pause")}
              title={isManualPaused ? "已暂停开仓（点击恢复跟单）" : "跟单开启中（点击暂停开仓）"}
              ariaLabel={isManualPaused ? "恢复跟单" : "暂停开仓"}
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
              onClick={() => setShowRuleEditor((v) => !v)}
              title="跟单规则"
              aria-label="跟单规则"
              className={`relative inline-flex items-center justify-center min-w-10 min-h-10 sm:min-w-8 sm:min-h-8 w-10 h-10 sm:w-8 sm:h-8 rounded-xl sm:rounded-lg border transition-colors ${
                showRuleEditor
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

        {riskFeedback && (
          <div className="animate-fade-in text-xs text-gray-700 dark:text-gray-200 bg-surface-subtle border border-surface-border rounded-xl px-3.5 py-2 flex items-center justify-between">
            <span>{riskFeedback}</span>
            <button
              type="button"
              onClick={() => setRiskFeedback(null)}
              className="text-gray-400 hover:text-gray-700 dark:hover:text-gray-200 ml-2 p-0.5 rounded"
              aria-label="关闭提示"
            >
              <X className="w-3.5 h-3.5" />
            </button>
          </div>
        )}

        {showRuleEditor && (
          <form
            onSubmit={(e) => {
              e.preventDefault();
              updateRulesMutation.mutate({
                direction_filter: ruleForm.direction_filter,
                symbol_whitelist: ruleForm.symbol_whitelist,
                symbol_blacklist: ruleForm.symbol_blacklist,
              });
            }}
            className="animate-fade-in rounded-xl bg-surface-subtle/80 border border-surface-border p-3.5 space-y-3 text-xs"
          >
            {/* Segmented direction chips */}
            <div className="space-y-1.5">
              <span className="text-gray-500 dark:text-gray-400 block font-medium">
                方向过滤 (仅作用于开/加仓)
              </span>
              <div className="grid grid-cols-3 gap-1.5">
                {[
                  { value: "BOTH", label: "双向跟随" },
                  { value: "LONG_ONLY", label: "只跟多单" },
                  { value: "SHORT_ONLY", label: "只跟空单" },
                ].map((opt) => (
                  <button
                    key={opt.value}
                    type="button"
                    onClick={() => setRuleForm((prev) => ({ ...prev, direction_filter: opt.value }))}
                    className={`py-2 px-2.5 rounded-xl font-semibold border transition-colors ${
                      ruleForm.direction_filter === opt.value
                        ? "bg-black text-white border-black dark:bg-white dark:text-black dark:border-white shadow-xs"
                        : "bg-surface text-gray-600 dark:text-gray-300 border-surface-border hover:bg-surface-hover"
                    }`}
                  >
                    {opt.label}
                  </button>
                ))}
              </div>
            </div>

            <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
              {/* Blacklist chips */}
              <div className="space-y-1.5">
                <span className="text-gray-500 dark:text-gray-400 block font-medium">
                  黑名单标的
                </span>
                <div className="flex flex-wrap gap-1.5 min-h-[26px]">
                  {ruleForm.symbol_blacklist.map((sym) => (
                    <span
                      key={sym}
                      className="inline-flex items-center gap-1 px-2 py-0.5 rounded-full bg-[#fef1f2] text-[#e11d48] border border-[#fed4d8] dark:bg-[#f6465d]/15 dark:text-[#f6465d] dark:border-[#f6465d]/30 font-mono text-[11px] font-semibold"
                    >
                      <span>{sym}</span>
                      <button
                        type="button"
                        onClick={() => removeSymbolChip("symbol_blacklist", sym)}
                        aria-label={`移除黑名单 ${sym}`}
                        className="hover:opacity-70"
                      >
                        <X className="w-3 h-3" />
                      </button>
                    </span>
                  ))}
                  {ruleForm.symbol_blacklist.length === 0 && (
                    <span className="text-[11px] text-gray-400 self-center">未添加</span>
                  )}
                </div>
                <div className="flex gap-1.5">
                  <input
                    type="text"
                    placeholder="输入如 DOGEUSDT"
                    value={blacklistInput}
                    onChange={(e) => setBlacklistInput(e.target.value)}
                    onKeyDown={(e) => {
                      if (e.key === "Enter") {
                        e.preventDefault();
                        addSymbolChip("symbol_blacklist", blacklistInput);
                      }
                    }}
                    className="flex-1 min-w-0 px-2.5 py-2 rounded-lg border border-surface-border bg-surface font-mono focus:outline-none focus:border-black dark:focus:border-white transition-colors"
                  />
                  <button
                    type="button"
                    onClick={() => addSymbolChip("symbol_blacklist", blacklistInput)}
                    aria-label="添加黑名单标的"
                    className="min-w-9 px-2.5 py-2 rounded-lg border border-surface-border bg-surface hover:bg-surface-hover text-gray-700 dark:text-gray-200 inline-flex items-center justify-center"
                  >
                    <Plus className="w-4 h-4" />
                  </button>
                </div>
              </div>

              {/* Whitelist chips */}
              <div className="space-y-1.5">
                <span className="text-gray-500 dark:text-gray-400 block font-medium">
                  白名单标的 (留空不限)
                </span>
                <div className="flex flex-wrap gap-1.5 min-h-[26px]">
                  {ruleForm.symbol_whitelist.map((sym) => (
                    <span
                      key={sym}
                      className="inline-flex items-center gap-1 px-2 py-0.5 rounded-full bg-[#eafaf3] text-[#008a52] border border-[#a3e9cb] dark:bg-[#00c076]/15 dark:text-[#00c076] dark:border-[#00c076]/30 font-mono text-[11px] font-semibold"
                    >
                      <span>{sym}</span>
                      <button
                        type="button"
                        onClick={() => removeSymbolChip("symbol_whitelist", sym)}
                        aria-label={`移除白名单 ${sym}`}
                        className="hover:opacity-70"
                      >
                        <X className="w-3 h-3" />
                      </button>
                    </span>
                  ))}
                  {ruleForm.symbol_whitelist.length === 0 && (
                    <span className="text-[11px] text-gray-400 self-center">不限标的</span>
                  )}
                </div>
                <div className="flex gap-1.5">
                  <input
                    type="text"
                    placeholder="输入如 BTCUSDT"
                    value={whitelistInput}
                    onChange={(e) => setWhitelistInput(e.target.value)}
                    onKeyDown={(e) => {
                      if (e.key === "Enter") {
                        e.preventDefault();
                        addSymbolChip("symbol_whitelist", whitelistInput);
                      }
                    }}
                    className="flex-1 min-w-0 px-2.5 py-2 rounded-lg border border-surface-border bg-surface font-mono focus:outline-none focus:border-black dark:focus:border-white transition-colors"
                  />
                  <button
                    type="button"
                    onClick={() => addSymbolChip("symbol_whitelist", whitelistInput)}
                    aria-label="添加白名单标的"
                    className="min-w-9 px-2.5 py-2 rounded-lg border border-surface-border bg-surface hover:bg-surface-hover text-gray-700 dark:text-gray-200 inline-flex items-center justify-center"
                  >
                    <Plus className="w-4 h-4" />
                  </button>
                </div>
              </div>
            </div>

            <div className="flex flex-col sm:flex-row sm:items-center justify-between gap-2 pt-2 border-t border-surface-border/70">
              <button
                type="button"
                onClick={handleCopyWhitelist}
                title={
                  targetCodes.length > 0 ? `点击复制完整白名单: ${whitelistFullText}` : "未配置白名单"
                }
                className="inline-flex items-center gap-1.5 px-2.5 py-1.5 rounded-lg bg-surface border border-surface-border text-[11px] text-gray-600 dark:text-gray-300 hover:bg-surface-hover transition-colors font-mono self-start sm:self-auto max-w-full"
              >
                <span className="text-gray-400 shrink-0">跟单目标:</span>
                <span className="truncate max-w-[200px]">{whitelistDisplayDesktop}</span>
                {targetCodes.length > 0 &&
                  (copiedWhitelist ? (
                    <Check className="w-3 h-3 text-[#008a52] dark:text-[#00c076] shrink-0" />
                  ) : (
                    <Copy className="w-3 h-3 text-gray-400 shrink-0" />
                  ))}
              </button>
              <button
                type="submit"
                disabled={updateRulesMutation.isPending}
                className="px-4 py-2 rounded-xl bg-black hover:bg-neutral-800 text-white dark:bg-white dark:text-black dark:hover:bg-gray-200 font-bold shrink-0 transition-colors disabled:opacity-50"
              >
                {updateRulesMutation.isPending ? "保存中..." : "保存规则"}
              </button>
            </div>
          </form>
        )}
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
            流水 ({ordersData?.total ?? 0})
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
        <>
          {/* Mobile Cards */}
          <div className="md:hidden space-y-3">
            {loadingPos ? (
              <div className="bg-surface p-6 rounded-xl border border-surface-border text-center text-gray-400 text-sm">
                加载跟单持仓中...
              </div>
            ) : positions.length === 0 ? (
              <div className="bg-surface p-8 rounded-xl border border-surface-border text-center text-gray-400 text-sm">
                暂无币安跟单持仓记录。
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
                          {!isOpen && (
                            <span className="px-1.5 py-0.5 rounded text-[10px] font-semibold bg-surface-hover text-gray-500 dark:text-gray-400 border border-surface-border">
                              已平仓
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

          {/* Desktop Table */}
          <div className="hidden md:block bg-surface rounded-xl border border-surface-border shadow-sm overflow-hidden">
            <div className="overflow-x-auto">
              <table className="w-full text-left text-sm">
                <thead className="bg-surface-subtle text-gray-500 dark:text-gray-400 text-xs font-semibold uppercase border-b border-surface-border">
                  <tr>
                    <th className="p-4">标的</th>
                    <th className="p-4">方向 / 杠杆</th>
                    <th className="p-4">数量</th>
                    <th className="p-4">开仓均价</th>
                    <th className="p-4">标记 / 平仓价</th>
                    <th className="p-4">实时浮盈 / 已实现</th>
                    <th className="p-4">状态</th>
                    <th className="p-4">更新时间 (GMT+8)</th>
                  </tr>
                </thead>
                <tbody className="divide-y divide-surface-border">
                  {loadingPos ? (
                    <tr>
                      <td colSpan={8} className="p-8 text-center text-gray-500 dark:text-gray-400">
                        加载跟单持仓中...
                      </td>
                    </tr>
                  ) : positions.length === 0 ? (
                    <tr>
                      <td colSpan={8} className="p-8 text-center text-gray-500 dark:text-gray-400">
                        暂无币安跟单持仓记录。
                      </td>
                    </tr>
                  ) : (
                    positions.map((p) => {
                      const pnl = p.realized_pnl ? parseFloat(p.realized_pnl) : null;
                      const liveUpl = p.unrealized_pnl ? parseFloat(p.unrealized_pnl) : null;
                      const isOpen = p.status === "open";
                      const displayPnl = isOpen && liveUpl !== null ? liveUpl : pnl;
                      return (
                        <tr
                          key={p.id}
                          className={
                            isOpen
                              ? "hover:bg-surface-hover/70"
                              : "bg-surface-subtle/40 opacity-65 hover:opacity-100 transition-opacity"
                          }
                        >
                          <td className="p-4 font-mono font-bold text-gray-900 dark:text-white">
                            {p.binance_symbol}
                            <span className="block text-[11px] text-gray-400 font-normal">
                              {p.inst_id}
                            </span>
                            {p.pending_status &&
                              (p.pending_status === "PENDING" || p.pending_status === "PARTIAL") && (
                                <span className="inline-block mt-1 px-1.5 py-0.5 rounded text-[10px] font-mono bg-[#fef9e8] text-[#b45309] border border-[#fde68a] dark:bg-amber-500/15 dark:text-amber-300 dark:border-amber-500/30">
                                  待补齐 {p.pending_qty} @ {p.pending_price}
                                </span>
                              )}
                          </td>
                          <td className="p-4">
                            <span
                              className={`px-2 py-0.5 rounded text-xs font-bold border ${getSideBadgeClass(
                                p.side === "long"
                              )}`}
                            >
                              {p.side === "long" ? "做多" : "做空"} {p.leverage}x
                            </span>
                          </td>
                          <td className="p-4 font-mono font-semibold text-gray-900 dark:text-white">
                            {p.binance_qty}
                          </td>
                          <td className="p-4 font-mono text-gray-800 dark:text-gray-200">
                            {parseFloat(p.open_price).toFixed(4)}
                          </td>
                          <td className="p-4 font-mono text-gray-800 dark:text-gray-200">
                            {isOpen && p.mark_price
                              ? parseFloat(p.mark_price).toFixed(4)
                              : p.close_price || "-"}
                          </td>
                          <td className="p-4 font-mono font-bold">
                            {displayPnl !== null ? (
                              <span
                                className={
                                  displayPnl >= 0
                                    ? "text-[#008a52] dark:text-[#00c076]"
                                    : "text-[#f6465d]"
                                }
                              >
                                {displayPnl >= 0 ? "+" : ""}
                                {displayPnl.toFixed(2)} U
                              </span>
                            ) : (
                              "-"
                            )}
                          </td>
                          <td className="p-4">
                            <span
                              className={`px-2 py-0.5 rounded text-xs font-mono font-semibold ${
                                isOpen
                                  ? "bg-[#eafaf3] text-[#008a52] border border-[#a3e9cb] dark:bg-[#00c076]/15 dark:text-[#00c076] dark:border-[#00c076]/30"
                                  : "bg-surface-hover text-gray-500 dark:text-gray-400 border border-surface-border"
                              }`}
                            >
                              {p.status.toUpperCase()}
                            </span>
                          </td>
                          <td className="p-4 text-xs font-mono text-gray-500 dark:text-gray-400 whitespace-nowrap">
                            {formatGMT8DateTime(p.updated_at)}
                          </td>
                        </tr>
                      );
                    })
                  )}
                </tbody>
              </table>
            </div>
          </div>
        </>
      ) : tab === "pending" ? (
        <>
          {/* Mobile Cards */}
          <div className="md:hidden space-y-3">
            {loadingPending ? (
              <div className="bg-surface p-6 rounded-xl border border-surface-border text-center text-gray-400 text-sm">
                加载挂单队列中...
              </div>
            ) : pendingOrders.length === 0 ? (
              <div className="bg-surface p-8 rounded-xl border border-surface-border text-center text-gray-400 text-sm leading-relaxed">
                暂无剩余挂单记录（优势价位将 100% 市价跟随，劣势价位自动拆半并挂单补均价）。
              </div>
            ) : (
              pendingOrders.map((po) => (
                <div
                  key={po.id}
                  className="bg-surface rounded-xl border border-surface-border p-4 shadow-sm space-y-3"
                >
                  <div className="flex items-start justify-between gap-2">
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

          {/* Desktop Table */}
          <div className="hidden md:block bg-surface rounded-xl border border-surface-border shadow-sm overflow-hidden">
            <div className="overflow-x-auto">
              <table className="w-full text-left text-sm">
                <thead className="bg-surface-subtle text-gray-500 dark:text-gray-400 text-xs font-semibold uppercase border-b border-surface-border">
                  <tr>
                    <th className="p-4">标的</th>
                    <th className="p-4">方向 / 时效</th>
                    <th className="p-4">交易员价 / 挂单价</th>
                    <th className="p-4">目标 / 立即 / 挂单 / 已补齐</th>
                    <th className="p-4">状态</th>
                    <th className="p-4">过期时间 (GMT+8)</th>
                  </tr>
                </thead>
                <tbody className="divide-y divide-surface-border">
                  {loadingPending ? (
                    <tr>
                      <td colSpan={6} className="p-8 text-center text-gray-500 dark:text-gray-400">
                        加载挂单队列中...
                      </td>
                    </tr>
                  ) : pendingOrders.length === 0 ? (
                    <tr>
                      <td colSpan={6} className="p-8 text-center text-gray-500 dark:text-gray-400">
                        暂无剩余挂单记录（优势价位将 100% 市价跟随，劣势价位自动拆半并挂单补均价）。
                      </td>
                    </tr>
                  ) : (
                    pendingOrders.map((po) => (
                      <tr key={po.id} className="hover:bg-surface-hover/70">
                        <td className="p-4 font-mono font-bold text-gray-900 dark:text-white">
                          {po.binance_symbol}
                          <span className="block text-[11px] text-gray-400 font-normal">
                            {po.inst_id}
                          </span>
                        </td>
                        <td className="p-4 font-mono text-xs text-gray-800 dark:text-gray-200">
                          <span
                            className={`px-2 py-0.5 rounded font-bold border ${getSideBadgeClass(
                              po.side === "BUY"
                            )}`}
                          >
                            {po.side} · {po.time_in_force}
                          </span>
                        </td>
                        <td className="p-4 font-mono text-xs text-gray-800 dark:text-gray-200">
                          <div>触发: {po.trigger_price}</div>
                          <div className="font-semibold text-gray-900 dark:text-white">
                            挂单: {po.limit_price}
                          </div>
                        </td>
                        <td className="p-4 font-mono text-xs text-gray-800 dark:text-gray-200">
                          <div>
                            总 {po.total_target_qty} · 市价 {po.filled_market_qty}
                          </div>
                          <div>
                            挂单 {po.pending_qty} ·{" "}
                            <span className="text-[#008a52] dark:text-[#00c076] font-semibold">
                              已补 {po.filled_limit_qty}
                            </span>
                          </div>
                        </td>
                        <td className="p-4">
                          <span
                            className={`px-2 py-0.5 rounded text-xs font-mono font-semibold ${getPendingStatusClass(
                              po.status
                            )}`}
                          >
                            {po.status}
                          </span>
                        </td>
                        <td className="p-4 text-xs font-mono text-gray-500 dark:text-gray-400 whitespace-nowrap">
                          {formatGMT8DateTime(po.expire_at)}
                        </td>
                      </tr>
                    ))
                  )}
                </tbody>
              </table>
            </div>
          </div>
        </>
      ) : (
        <>
          {/* Mobile Cards */}
          <div className="md:hidden space-y-3">
            {loadingOrders ? (
              <div className="bg-surface p-6 rounded-xl border border-surface-border text-center text-gray-400 text-sm">
                加载审计流水中...
              </div>
            ) : orders.length === 0 ? (
              <div className="bg-surface p-8 rounded-xl border border-surface-border text-center text-gray-400 text-sm">
                暂无执行记录。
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
                    {o.price && (
                      <div className="text-right">
                        <span className="text-[11px] text-gray-400 block">成交均价</span>
                        <span className="font-mono font-bold text-gray-900 dark:text-white">
                          {o.price}
                        </span>
                      </div>
                    )}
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

          {/* Desktop Table */}
          <div className="hidden md:block bg-surface rounded-xl border border-surface-border shadow-sm overflow-hidden">
            <div className="overflow-x-auto">
              <table className="w-full text-left text-sm">
                <thead className="bg-surface-subtle text-gray-500 dark:text-gray-400 text-xs font-semibold uppercase border-b border-surface-border">
                  <tr>
                    <th className="p-4">ID</th>
                    <th className="p-4">动作</th>
                    <th className="p-4">标的</th>
                    <th className="p-4">买卖 / 数量</th>
                    <th className="p-4">成交均价</th>
                    <th className="p-4">状态</th>
                    <th className="p-4">说明 / 拦截原因</th>
                    <th className="p-4">时间 (GMT+8)</th>
                  </tr>
                </thead>
                <tbody className="divide-y divide-surface-border">
                  {loadingOrders ? (
                    <tr>
                      <td colSpan={8} className="p-8 text-center text-gray-500 dark:text-gray-400">
                        加载审计流水中...
                      </td>
                    </tr>
                  ) : orders.length === 0 ? (
                    <tr>
                      <td colSpan={8} className="p-8 text-center text-gray-500 dark:text-gray-400">
                        暂无执行记录。
                      </td>
                    </tr>
                  ) : (
                    orders.map((o) => (
                      <tr key={o.id} className="hover:bg-surface-hover/70">
                        <td className="p-4 font-mono text-gray-500 dark:text-gray-400">#{o.id}</td>
                        <td className="p-4 font-mono font-bold text-gray-800 dark:text-gray-200">
                          {o.action}
                        </td>
                        <td className="p-4 font-mono font-bold text-gray-900 dark:text-white">
                          {o.binance_symbol}
                        </td>
                        <td className="p-4 font-mono text-gray-800 dark:text-gray-200">
                          {o.side} · {o.quantity}
                        </td>
                        <td className="p-4 font-mono text-gray-800 dark:text-gray-200">
                          {o.price || "-"}
                        </td>
                        <td className="p-4">
                          <span
                            className={`px-2 py-0.5 rounded text-xs font-mono font-semibold ${getOrderStatusClass(
                              o.status
                            )}`}
                          >
                            {o.status}
                          </span>
                        </td>
                        <td className="p-4 text-xs text-gray-600 dark:text-gray-400 max-w-xs">
                          {o.error_message ? (
                            <GlassPopover
                              align="end"
                              ariaLabel="查看执行异常详情"
                              trigger={
                                <span className="inline-block max-w-[240px] truncate text-[#e11d48] dark:text-[#f6465d] underline decoration-dotted underline-offset-2 cursor-pointer">
                                  {o.error_message}
                                </span>
                              }
                              content={
                                <div className="space-y-1">
                                  <div className="font-bold text-[#e11d48] dark:text-[#f6465d]">
                                    订单执行异常详情
                                  </div>
                                  <p className="font-mono text-[11px] break-all leading-relaxed text-gray-700 dark:text-gray-200">
                                    {o.error_message}
                                  </p>
                                </div>
                              }
                            />
                          ) : (
                            "-"
                          )}
                        </td>
                        <td className="p-4 text-xs font-mono text-gray-500 dark:text-gray-400 whitespace-nowrap">
                          {formatGMT8DateTime(o.created_at)}
                        </td>
                      </tr>
                    ))
                  )}
                </tbody>
              </table>
            </div>
          </div>
        </>
      )}

      <BottomSheet
        open={showDeadJobsSheet}
        onClose={() => setShowDeadJobsSheet(false)}
        title={`死信队列 (${deadJobs?.length ?? status?.dead_jobs_count ?? 0})`}
        subtitle="失败超过重试上限的任务可在此重试或忽略。"
        maxWidthClass="sm:max-w-lg"
      >
        {loadingDeadJobs ? (
          <div className="py-6 text-center text-xs text-gray-400">加载死信任务中...</div>
        ) : !deadJobs || deadJobs.length === 0 ? (
          <div className="py-6 text-center text-xs text-gray-400">当前没有待处理的死信任务。</div>
        ) : (
          <div className="space-y-3">
            {deadJobs.map((job) => (
              <div
                key={job.id}
                className="rounded-xl border border-surface-border bg-surface-subtle p-3 space-y-2 text-xs"
              >
                <div className="flex items-center justify-between gap-2">
                  <div className="flex items-center gap-1.5 flex-wrap">
                    <span className="font-mono font-bold text-gray-500 dark:text-gray-400">
                      #{job.id}
                    </span>
                    <span className="px-1.5 py-0.5 rounded bg-surface border border-surface-border font-mono font-semibold text-gray-800 dark:text-gray-200">
                      {job.job_type}
                    </span>
                    <span className="font-mono text-[11px] text-gray-400">
                      {job.attempts}/{job.max_attempts} 次
                    </span>
                  </div>
                  <span className="font-mono text-[10px] text-gray-400">
                    {formatGMT8ShortDate(job.updated_at)}
                  </span>
                </div>
                {job.last_error && (
                  <p className="font-mono text-[11px] text-[#e11d48] dark:text-[#f6465d] break-all leading-relaxed bg-[#fef1f2] dark:bg-[#f6465d]/10 border border-[#fed4d8] dark:border-[#f6465d]/25 rounded-lg p-2">
                    {job.last_error}
                  </p>
                )}
                <div className="flex items-center justify-end gap-2 pt-1">
                  <button
                    type="button"
                    disabled={dismissJobMutation.isPending || retryJobMutation.isPending}
                    onClick={() => dismissJobMutation.mutate(job.id)}
                    className="inline-flex items-center gap-1 px-3 py-1.5 rounded-lg border border-surface-border bg-surface hover:bg-surface-hover text-gray-700 dark:text-gray-200 font-semibold disabled:opacity-50"
                  >
                    <Trash2 className="w-3.5 h-3.5" />
                    <span>忽略</span>
                  </button>
                  <button
                    type="button"
                    disabled={retryJobMutation.isPending || dismissJobMutation.isPending}
                    onClick={() => retryJobMutation.mutate(job.id)}
                    className="inline-flex items-center gap-1 px-3 py-1.5 rounded-lg bg-black hover:bg-neutral-800 dark:bg-white dark:hover:bg-gray-200 text-white dark:text-black font-semibold disabled:opacity-50"
                  >
                    <RotateCcw className="w-3.5 h-3.5" />
                    <span>重试</span>
                  </button>
                </div>
              </div>
            ))}
          </div>
        )}
      </BottomSheet>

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
    </div>
  );
}
