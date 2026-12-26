import { useCallback, useEffect, useState } from "react";
import { useNavigate } from "react-router-dom";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  Activity,
  BatteryWarning,
  Bell,
  CheckCircle2,
  ChevronDown,
  CloudUpload,
  Database,
  Download,
  EyeOff,
  FileDown,
  Fingerprint,
  Info,
  LogOut,
  RefreshCw,
  Server,
  Shield,
  Sliders,
  Smartphone,
  Trash2,
  Wifi,
  XCircle,
} from "lucide-react";
import { api } from "@/lib/api";
import { useAppActive } from "@/lib/appVisibility";
import { formatGMT8DateTime } from "@/lib/date";
import {
  AlertServiceStatus,
  AppInfo,
  authenticateBiometric,
  DiagnosticsSummaryResult,
  downloadAndInstallApk,
  exportDiagnostics,
  getAlertServiceStatus,
  getAppInfo,
  getDiagnosticsSummary,
  getNativeAlertsEnabled,
  getOrCreateDeviceId,
  getSecurityPrefs,
  getStoredApiBase,
  isNativeApp,
  normalizeApiBase,
  openBatterySettings,
  SecurityPrefs,
  setBiometricLock,
  setNativeAlertsEnabled,
  setPrivacyScreen,
  setStoredApiBase,
  startNativeAlertService,
  stopNativeAlertService,
} from "@/lib/native";
import { clearQueryCache, getLastSyncedAt } from "@/lib/queryCache";
import { AlertPreferences } from "@/types";
import { BottomSheet } from "@/components/BottomSheet";
import { emitIsland } from "@/components/motion/DynamicIsland";
import { MachinedToggle } from "@/components/motion/MachinedToggle";

const ALERT_CATEGORIES: Array<{ key: string; label: string }> = [
  { key: "martin", label: "马丁" },
  { key: "risk", label: "风控" },
  { key: "copytrade", label: "跟单" },
  { key: "signal", label: "信号" },
  { key: "system", label: "系统" },
];

function compareSemver(a: string, b: string): number {
  const parse = (v: string) =>
    v
      .replace(/^v/i, "")
      .split("-")[0]
      .split(".")
      .map((n) => parseInt(n, 10) || 0);
  const pa = parse(a);
  const pb = parse(b);
  const len = Math.max(pa.length, pb.length);
  for (let i = 0; i < len; i += 1) {
    const diff = (pa[i] || 0) - (pb[i] || 0);
    if (diff !== 0) return diff;
  }
  return 0;
}

function formatUptime(sec: number): string {
  if (!Number.isFinite(sec) || sec < 0) return "-";
  const d = Math.floor(sec / 86400);
  const h = Math.floor((sec % 86400) / 3600);
  const m = Math.floor((sec % 3600) / 60);
  if (d > 0) return `${d}d ${h}h ${m}m`;
  if (h > 0) return `${h}h ${m}m`;
  return `${m}m`;
}

function formatBytes(bytes: number | null | undefined): string {
  if (!bytes || bytes <= 0) return "-";
  if (bytes >= 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(2)} MB`;
  if (bytes >= 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${bytes} B`;
}

function SettingsSection({
  icon,
  title,
  badge,
  open,
  onToggle,
  children,
}: {
  icon: React.ReactNode;
  title: string;
  badge?: React.ReactNode;
  open: boolean;
  onToggle: () => void;
  children: React.ReactNode;
}) {
  return (
    <section className="bg-surface rounded-2xl border border-surface-border shadow-sm overflow-hidden">
      <button
        type="button"
        aria-expanded={open}
        onClick={onToggle}
        className="w-full min-h-[52px] px-4 py-3 flex items-center justify-between gap-2.5 text-left hover:bg-surface-hover/50 active:bg-surface-hover transition-colors"
      >
        <div className="flex items-center gap-2.5 min-w-0">
          <span className="text-gray-700 dark:text-gray-300 shrink-0">{icon}</span>
          <h2 className="text-sm font-bold text-gray-900 dark:text-white truncate">{title}</h2>
        </div>
        <div className="flex items-center gap-2 shrink-0">
          {badge}
          <ChevronDown
            className={`w-4 h-4 text-gray-400 transition-transform duration-200 ${
              open ? "rotate-180" : ""
            }`}
          />
        </div>
      </button>
      {open && (
        <div className="px-4 pb-4 pt-3.5 border-t border-surface-border space-y-3.5">
          {children}
        </div>
      )}
    </section>
  );
}

export function SettingsPage() {
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const native = isNativeApp();
  const appActive = useAppActive();
  const [openSections, setOpenSections] = useState<Record<string, boolean>>({});
  const toggleSection = (key: string) =>
    setOpenSections((prev) => ({ ...prev, [key]: !prev[key] }));

  // Server URL editor & latency test
  const [serverUrl, setServerUrl] = useState(() => getStoredApiBase());
  const [savingServer, setSavingServer] = useState(false);
  const [pingResult, setPingResult] = useState<{
    ok: boolean;
    latencyMs: number;
    serverVersion?: string;
    error?: string;
  } | null>(null);
  const [pinging, setPinging] = useState(false);

  // Native diagnostics & security
  const [alertsEnabled, setAlertsEnabled] = useState(false);
  const [alertStatus, setAlertStatus] = useState<AlertServiceStatus | null>(null);
  const [securityPrefs, setSecurityPrefs] = useState<SecurityPrefs>({
    biometricAvailable: false,
    biometricEnabled: false,
    privacyScreenEnabled: false,
  });
  const [appInfo, setAppInfo] = useState<AppInfo | null>(null);
  const [diagSummary, setDiagSummary] = useState<DiagnosticsSummaryResult | null>(null);
  const [exportingDiag, setExportingDiag] = useState(false);
  const [updatingApk, setUpdatingApk] = useState(false);
  const [confirmLogoutOthers, setConfirmLogoutOthers] = useState(false);

  // Risk limits form
  const [riskForm, setRiskForm] = useState({
    max_single_order_usd: "",
    max_symbol_notional_usd: "",
    max_total_notional_usd: "",
    max_daily_loss_usd: "",
    max_hard_slippage_pct: "",
    max_consecutive_failures: "",
  });

  // Alert preferences form
  const [alertPrefsForm, setAlertPrefsForm] = useState<AlertPreferences>({
    muted_categories: [],
    min_severity: "info",
    quiet_hours_enabled: false,
    quiet_start_hour: 23,
    quiet_end_hour: 7,
    quiet_allow_critical: true,
  });

  const loadNativeState = useCallback(async () => {
    const [info] = await Promise.all([getAppInfo()]);
    setAppInfo(info);
    if (!native) return;
    const [enabled, status, sec, diag] = await Promise.all([
      getNativeAlertsEnabled(),
      getAlertServiceStatus(),
      getSecurityPrefs(),
      getDiagnosticsSummary(),
    ]);
    setAlertsEnabled(enabled);
    setAlertStatus(status);
    setSecurityPrefs(sec);
    setDiagSummary(diag);
  }, [native]);

  useEffect(() => {
    if (appActive) {
      void loadNativeState();
    }
  }, [appActive, loadNativeState]);

  const { data: health } = useQuery({
    queryKey: ["health"],
    queryFn: api.checkHealth,
    refetchInterval: appActive ? 10000 : false,
    retry: false,
  });

  const { data: riskData, refetch: refetchRisk } = useQuery({
    queryKey: ["copytradeRisk"],
    queryFn: api.getRiskStatus,
    retry: false,
  });

  useEffect(() => {
    if (!riskData) return;
    setRiskForm({
      max_single_order_usd:
        riskData.max_single_order_usd !== undefined ? String(riskData.max_single_order_usd) : "",
      max_symbol_notional_usd:
        riskData.max_symbol_notional_usd !== undefined
          ? String(riskData.max_symbol_notional_usd)
          : "",
      max_total_notional_usd:
        riskData.max_total_notional_usd !== undefined
          ? String(riskData.max_total_notional_usd)
          : "",
      max_daily_loss_usd:
        riskData.max_daily_loss_usd !== undefined ? String(riskData.max_daily_loss_usd) : "",
      max_hard_slippage_pct:
        riskData.max_hard_slippage_pct !== undefined ? String(riskData.max_hard_slippage_pct) : "",
      max_consecutive_failures:
        riskData.max_consecutive_failures !== undefined
          ? String(riskData.max_consecutive_failures)
          : "",
    });
  }, [riskData]);

  const { data: runtimeSettings, refetch: refetchRuntimeSettings } = useQuery({
    queryKey: ["runtimeSettings"],
    queryFn: api.getRuntimeSettings,
    retry: false,
  });

  useEffect(() => {
    if (!runtimeSettings?.alerts) return;
    setAlertPrefsForm({
      muted_categories: runtimeSettings.alerts.muted_categories || [],
      min_severity: runtimeSettings.alerts.min_severity || "info",
      quiet_hours_enabled: Boolean(runtimeSettings.alerts.quiet_hours_enabled),
      quiet_start_hour: Number(runtimeSettings.alerts.quiet_start_hour ?? 23),
      quiet_end_hour: Number(runtimeSettings.alerts.quiet_end_hour ?? 7),
      quiet_allow_critical: runtimeSettings.alerts.quiet_allow_critical !== false,
    });
  }, [runtimeSettings]);

  const {
    data: diagnostics,
    isFetching: fetchingDiagnostics,
    refetch: refetchDiagnostics,
  } = useQuery({
    queryKey: ["systemDiagnostics"],
    queryFn: api.getSystemDiagnostics,
    retry: false,
  });

  const updateRiskMutation = useMutation({
    mutationFn: api.updateRiskLimits,
    onSuccess: async () => {
      emitIsland({ message: "风控阈值已保存并生效", tone: "success" });
      await refetchRisk();
    },
    onError: (err: Error) => {
      emitIsland({ message: `风控保存失败: ${err.message}`, tone: "error", durationMs: 3200 });
    },
  });

  const updateSettingsMutation = useMutation({
    mutationFn: api.updateRuntimeSettings,
    onSuccess: async () => {
      emitIsland({ message: "提醒规则已保存", tone: "success" });
      await refetchRuntimeSettings();
    },
    onError: (err: Error) => {
      emitIsland({ message: `提醒规则保存失败: ${err.message}`, tone: "error", durationMs: 3200 });
    },
  });

  const manualBackupMutation = useMutation({
    mutationFn: api.triggerManualBackup,
    onSuccess: async (res) => {
      emitIsland({
        message: res.synced ? "R2 备份同步完成" : "当前数据无变化或未启用 R2",
        tone: res.synced ? "success" : "info",
      });
      await refetchDiagnostics();
    },
    onError: (err: Error) => {
      emitIsland({ message: `R2 同步失败: ${err.message}`, tone: "error", durationMs: 3200 });
    },
  });

  const {
    data: sessionsData,
    isLoading: loadingSessions,
    refetch: refetchSessions,
  } = useQuery({
    queryKey: ["authSessions"],
    queryFn: api.getAuthSessions,
    retry: false,
  });

  const testAppAlertMutation = useMutation({
    mutationFn: api.testAppAlert,
    onSuccess: (res) => {
      emitIsland({ message: res.message || "已发送本机测试提醒", tone: "success" });
      void queryClient.invalidateQueries({ queryKey: ["appAlerts"] });
    },
    onError: (err: Error) => {
      emitIsland({ message: `本机提醒测试失败: ${err.message}`, tone: "error", durationMs: 3200 });
    },
  });

  const revokeSessionMutation = useMutation({
    mutationFn: (id: number) => api.revokeAuthSession(id),
    onSuccess: async () => {
      emitIsland({ message: "已下线该设备", tone: "success" });
      await refetchSessions();
    },
    onError: (err: Error) => {
      emitIsland({ message: `操作失败: ${err.message}`, tone: "error" });
    },
  });

  const logoutOthersMutation = useMutation({
    mutationFn: () => api.logoutAllSessions(false),
    onSuccess: async (res) => {
      setConfirmLogoutOthers(false);
      emitIsland({
        message: `已下线其他 ${res.revoked_count} 台设备`,
        tone: "success",
      });
      await refetchSessions();
    },
    onError: (err: Error) => {
      setConfirmLogoutOthers(false);
      emitIsland({ message: `操作失败: ${err.message}`, tone: "error" });
    },
  });

  const handleSaveServerUrl = async () => {
    const cleaned = normalizeApiBase(serverUrl);
    if (cleaned && !/^https?:\/\/[^/\s]+/i.test(cleaned)) {
      emitIsland({ message: "地址须以 http:// 或 https:// 开头", tone: "error" });
      return;
    }
    setSavingServer(true);
    try {
      await setStoredApiBase(cleaned);
      setServerUrl(cleaned);
      if (native && alertsEnabled) {
        await startNativeAlertService();
      }
      await queryClient.invalidateQueries();
      emitIsland({ message: "服务地址已保存并刷新", tone: "success" });
    } finally {
      setSavingServer(false);
    }
  };

  const handlePingServer = async () => {
    setPinging(true);
    setPingResult(null);
    const res = await api.pingHealthUrl(serverUrl);
    setPinging(false);
    setPingResult({
      ok: res.ok,
      latencyMs: res.latencyMs,
      serverVersion: res.data?.server_version,
      error: res.error,
    });
  };

  const handleToggleNativeAlerts = async () => {
    const next = !alertsEnabled;
    await setNativeAlertsEnabled(next);
    if (next) {
      const res = await startNativeAlertService();
      if (res.permissionGranted === false) {
        setAlertsEnabled(false);
        await setNativeAlertsEnabled(false);
        emitIsland({ message: "请在系统设置中允许通知权限", tone: "warning", durationMs: 2800 });
      } else {
        setAlertsEnabled(true);
        emitIsland({ message: "已开启本机后台提醒服务", tone: "success" });
      }
    } else {
      await stopNativeAlertService();
      setAlertsEnabled(false);
      emitIsland({ message: "已关闭本机后台提醒服务", tone: "info" });
    }
    await loadNativeState();
  };

  const handleToggleBiometric = async () => {
    if (!native) return;
    if (!securityPrefs.biometricAvailable) {
      emitIsland({ message: "当前设备不支持生物识别", tone: "warning" });
      return;
    }
    const next = !securityPrefs.biometricEnabled;
    const auth = await authenticateBiometric({
      title: next ? "开启生物识别锁" : "关闭生物识别锁",
      subtitle: "请验证身份以修改安全设置",
    });
    if (!auth.authenticated) {
      emitIsland({ message: auth.reason || "身份验证未通过", tone: "warning" });
      return;
    }
    const res = await setBiometricLock(next);
    setSecurityPrefs((prev) => ({ ...prev, biometricEnabled: res.enabled }));
    emitIsland({
      message: res.enabled ? "已开启生物识别应用锁" : "已关闭生物识别应用锁",
      tone: "success",
    });
  };

  const handleTogglePrivacy = async () => {
    if (!native) return;
    const next = !securityPrefs.privacyScreenEnabled;
    const res = await setPrivacyScreen(next);
    setSecurityPrefs((prev) => ({ ...prev, privacyScreenEnabled: res.enabled }));
    emitIsland({
      message: res.enabled ? "已开启防截屏与任务栏遮罩" : "已关闭防截屏保护",
      tone: "info",
    });
  };

  const handleOpenBatterySettings = async (mode: "request" | "app_details" = "request") => {
    const res = await openBatterySettings(mode);
    if (!res.ok) {
      emitIsland({ message: "无法打开系统电池设置", tone: "warning" });
      return;
    }
    if (res.ignoringBatteryOptimizations) {
      emitIsland({ message: "已处于电池优化白名单", tone: "success" });
    }
    void loadNativeState();
  };

  const handleSaveRiskLimits = (e: React.FormEvent) => {
    e.preventDefault();
    const num = (v: string) => {
      const parsed = Number(v);
      return v.trim() !== "" && Number.isFinite(parsed) ? parsed : undefined;
    };
    updateRiskMutation.mutate({
      max_single_order_usd: num(riskForm.max_single_order_usd),
      max_symbol_notional_usd: num(riskForm.max_symbol_notional_usd),
      max_total_notional_usd: num(riskForm.max_total_notional_usd),
      max_daily_loss_usd: num(riskForm.max_daily_loss_usd),
      max_hard_slippage_pct: num(riskForm.max_hard_slippage_pct),
      max_consecutive_failures:
        num(riskForm.max_consecutive_failures) !== undefined
          ? Math.round(num(riskForm.max_consecutive_failures)!)
          : undefined,
    });
  };

  const toggleMutedCategory = (cat: string) => {
    setAlertPrefsForm((prev) => {
      const has = prev.muted_categories.includes(cat);
      return {
        ...prev,
        muted_categories: has
          ? prev.muted_categories.filter((c) => c !== cat)
          : [...prev.muted_categories, cat],
      };
    });
  };

  const handleExportDiagnostics = async () => {
    setExportingDiag(true);
    try {
      const res = await exportDiagnostics();
      if (res.exported) {
        emitIsland({ message: res.summary || "诊断日志已导出", tone: "success" });
      } else {
        emitIsland({ message: res.summary || "未能导出诊断日志", tone: "warning" });
      }
    } finally {
      setExportingDiag(false);
    }
  };

  const handleAppUpdate = async (releaseUrl: string) => {
    if (!releaseUrl) return;
    const isDirectApk = /\.apk(\?.*)?$/i.test(releaseUrl.trim());
    if (native && isDirectApk) {
      setUpdatingApk(true);
      try {
        const res = await downloadAndInstallApk({ apkUrl: releaseUrl });
        if (res.started) {
          emitIsland({ message: "已开始下载更新安装包", tone: "success" });
        } else if (res.needsInstallPermission) {
          emitIsland({ message: "请先允许安装未知来源应用后重试", tone: "warning", durationMs: 3200 });
        } else {
          emitIsland({ message: res.error || "下载更新失败，尝试浏览器打开", tone: "warning" });
          window.open(releaseUrl, "_blank", "noopener,noreferrer");
        }
      } finally {
        setUpdatingApk(false);
      }
      return;
    }
    window.open(releaseUrl, "_blank", "noopener,noreferrer");
  };

  const handleLogout = async () => {
    try {
      await api.logout();
    } catch {
      // ignore logout error
    } finally {
      await clearQueryCache();
      queryClient.clear();
      navigate("/login", { replace: true });
    }
  };

  const capabilities = health?.data?.capabilities;
  const sessions = sessionsData?.items || [];
  const otherSessionsCount = sessions.filter((s) => !s.is_current).length;
  const lastSynced = getLastSyncedAt();
  const deviceId = getOrCreateDeviceId();

  const localVersion = appInfo?.versionName || "0.2.0";
  const latestAppVersion =
    health?.latest_app_version ||
    health?.data?.latest_app_version ||
    diagnostics?.app_release?.latest_app_version ||
    runtimeSettings?.app_release?.latest_app_version ||
    "";
  const minAppVersion =
    health?.min_app_version ||
    health?.data?.min_app_version ||
    diagnostics?.app_release?.min_app_version ||
    runtimeSettings?.app_release?.min_app_version ||
    "";
  const releaseUrl =
    health?.release_url ||
    health?.data?.release_url ||
    diagnostics?.app_release?.release_url ||
    runtimeSettings?.app_release?.release_url ||
    "";
  const hasUpdate = Boolean(latestAppVersion && compareSemver(latestAppVersion, localVersion) > 0);
  const forceUpdate = Boolean(minAppVersion && compareSemver(minAppVersion, localVersion) > 0);

  return (
    <div className="space-y-4 md:space-y-5 max-w-3xl mx-auto">
      {/* Page Title */}
      <div className="flex items-center justify-between gap-3">
        <div>
          <h1 className="text-lg sm:text-xl font-extrabold text-gray-900 dark:text-white">
            设置中心
          </h1>
          <p className="text-xs text-gray-500 dark:text-gray-400">
            服务连接、提醒诊断、安全隐私与设备管理
          </p>
        </div>
        <button
          type="button"
          onClick={() => void loadNativeState()}
          className="p-2 rounded-xl border border-surface-border bg-surface hover:bg-surface-hover text-gray-600 dark:text-gray-300 transition-colors"
          aria-label="刷新状态"
          title="刷新状态"
        >
          <RefreshCw className="w-4 h-4" />
        </button>
      </div>

      {/* 1. Server Connection */}
      <SettingsSection
        icon={<Server className="w-4 h-4" />}
        title="服务器连接"
        open={Boolean(openSections.server)}
        onToggle={() => toggleSection("server")}
        badge={
          health?.status ? (
            <span className="inline-flex items-center gap-1 px-2 py-0.5 rounded-full bg-[#eafaf3] text-[#008a52] dark:bg-[#00c076]/15 dark:text-[#00c076] text-[10px] font-mono font-semibold">
              <Wifi className="w-3 h-3" />
              <span>在线</span>
            </span>
          ) : (
            <span className="text-[10px] font-mono text-gray-400">
              {serverUrl ? "待连接" : "未配置"}
            </span>
          )
        }
      >

        <div className="space-y-2">
          <label className="block text-xs text-gray-500 dark:text-gray-400">
            Koyeb / 后端服务地址
          </label>
          <div className="flex flex-col sm:flex-row gap-2">
            <input
              type="url"
              value={serverUrl}
              onChange={(e) => setServerUrl(e.target.value)}
              placeholder="https://your-app.koyeb.app（Web 同域可留空）"
              autoCapitalize="none"
              autoCorrect="off"
              spellCheck={false}
              className="flex-1 px-3 py-2 rounded-xl bg-surface-subtle border border-surface-border text-xs font-mono text-gray-900 dark:text-white focus:outline-none focus:border-black dark:focus:border-white transition-colors"
            />
            <div className="flex gap-2 shrink-0">
              <button
                type="button"
                disabled={pinging}
                onClick={() => void handlePingServer()}
                className="flex-1 sm:flex-none px-3 py-2 rounded-xl border border-surface-border bg-surface-subtle hover:bg-surface-hover text-xs font-semibold text-gray-700 dark:text-gray-200 transition-colors disabled:opacity-50"
              >
                {pinging ? "测速中..." : "延迟测试"}
              </button>
              <button
                type="button"
                disabled={savingServer}
                onClick={() => void handleSaveServerUrl()}
                className="flex-1 sm:flex-none px-3.5 py-2 rounded-xl bg-black hover:bg-neutral-800 dark:bg-white dark:hover:bg-gray-200 text-white dark:text-black text-xs font-semibold transition-colors disabled:opacity-50"
              >
                {savingServer ? "保存中..." : "保存"}
              </button>
            </div>
          </div>

          {pingResult && (
            <div
              className={`rounded-xl border px-3 py-2 text-xs flex items-center justify-between gap-2 ${
                pingResult.ok
                  ? "bg-[#eafaf3] border-[#a3e9cb] text-[#008a52] dark:bg-[#00c076]/12 dark:border-[#00c076]/30 dark:text-[#00c076]"
                  : "bg-[#fef1f2] border-[#fed4d8] text-[#e11d48] dark:bg-[#f6465d]/12 dark:border-[#f6465d]/30 dark:text-[#f6465d]"
              }`}
            >
              <span className="inline-flex items-center gap-1.5 font-medium">
                {pingResult.ok ? (
                  <CheckCircle2 className="w-3.5 h-3.5 shrink-0" />
                ) : (
                  <XCircle className="w-3.5 h-3.5 shrink-0" />
                )}
                <span>
                  {pingResult.ok
                    ? `连通正常${pingResult.serverVersion ? ` · v${pingResult.serverVersion}` : ""}`
                    : `连接失败: ${pingResult.error}`}
                </span>
              </span>
              <span className="font-mono font-bold shrink-0">{pingResult.latencyMs} ms</span>
            </div>
          )}
        </div>

        {capabilities && (
          <div className="pt-2 border-t border-surface-border flex flex-wrap gap-2 text-[11px]">
            {[
              { label: "R2 备份", ok: capabilities.r2_enabled },
              { label: "自动跟单", ok: capabilities.copytrade_enabled },
            ].map((cap) => (
              <span
                key={cap.label}
                className={`px-2 py-0.5 rounded-md border font-medium ${
                  cap.ok
                    ? "bg-[#eafaf3] border-[#a3e9cb] text-[#008a52] dark:bg-[#00c076]/12 dark:border-[#00c076]/30 dark:text-[#00c076]"
                    : "bg-surface-subtle border-surface-border text-gray-500 dark:text-gray-400"
                }`}
              >
                {cap.label}: {cap.ok ? "已启用" : "未配置"}
              </span>
            ))}
          </div>
        )}
      </SettingsSection>

      {/* 2. Native Alert Service & Test Actions */}
      <SettingsSection
        icon={<Bell className="w-4 h-4" />}
        title="本机提醒服务"
        open={Boolean(openSections.alertService)}
        onToggle={() => toggleSection("alertService")}
        badge={
          native ? (
            <span
              className={`px-2 py-0.5 rounded-full text-[10px] font-semibold ${
                alertStatus?.running
                  ? alertStatus.ignoringBatteryOptimizations
                    ? "bg-[#eafaf3] text-[#008a52] dark:bg-[#00c076]/15 dark:text-[#00c076]"
                    : "bg-amber-50 text-amber-700 dark:bg-amber-500/15 dark:text-amber-300"
                  : "bg-surface-subtle text-gray-500 dark:text-gray-400"
              }`}
            >
              {alertStatus?.running
                ? alertStatus.ignoringBatteryOptimizations
                  ? "运行中"
                  : "待加白名单"
                : "已停止"}
            </span>
          ) : (
            <span className="text-[10px] text-gray-400">仅 App</span>
          )
        }
      >
        <div className="flex items-center justify-between gap-2">
          <span className="text-xs font-semibold text-gray-700 dark:text-gray-200">
            后台实时提醒守护
          </span>
          {native ? (
            <MachinedToggle
              size="sm"
              checked={alertsEnabled}
              onChange={() => void handleToggleNativeAlerts()}
              ariaLabel="切换本机后台提醒服务"
              title={alertsEnabled ? "关闭本机后台提醒" : "开启本机后台提醒"}
            />
          ) : (
            <span className="text-[11px] text-gray-400">仅 Android App 支持后台保活</span>
          )}
        </div>

        {native && alertStatus && (
          <div className="grid grid-cols-2 sm:grid-cols-3 gap-2 text-xs">
            <div className="rounded-xl bg-surface-subtle border border-surface-border p-2.5">
              <span className="text-[11px] text-gray-400 block">服务运行</span>
              <span
                className={`font-semibold ${
                  alertStatus.running
                    ? "text-[#008a52] dark:text-[#00c076]"
                    : "text-gray-500 dark:text-gray-400"
                }`}
              >
                {alertStatus.running ? "运行中" : "已停止"}
              </span>
            </div>
            <div className="rounded-xl bg-surface-subtle border border-surface-border p-2.5">
              <span className="text-[11px] text-gray-400 block">通知权限</span>
              <span
                className={`font-semibold ${
                  alertStatus.permissionGranted
                    ? "text-[#008a52] dark:text-[#00c076]"
                    : "text-[#e11d48] dark:text-[#f6465d]"
                }`}
              >
                {alertStatus.permissionGranted ? "已授权" : "未授权"}
              </span>
            </div>
            <div className="rounded-xl bg-surface-subtle border border-surface-border p-2.5">
              <span className="text-[11px] text-gray-400 block">最新 Alert ID</span>
              <span className="font-mono font-bold text-gray-900 dark:text-white">
                #{alertStatus.lastAlertId}
              </span>
            </div>
            <div className="rounded-xl bg-surface-subtle border border-surface-border p-2.5">
              <span className="text-[11px] text-gray-400 block">最近 HTTP</span>
              <span className="font-mono font-bold text-gray-900 dark:text-white">
                {alertStatus.lastHttpCode || "-"}
              </span>
            </div>
            <div className="rounded-xl bg-surface-subtle border border-surface-border p-2.5 col-span-2 sm:col-span-2 space-y-1.5">
              <div className="flex items-center justify-between gap-2">
                <span className="text-[11px] text-gray-400">电池优化白名单</span>
                <span
                  className={`font-semibold ${
                    alertStatus.ignoringBatteryOptimizations
                      ? "text-[#008a52] dark:text-[#00c076]"
                      : "text-amber-600 dark:text-amber-400"
                  }`}
                >
                  {alertStatus.ignoringBatteryOptimizations ? "已加入白名单" : "未忽略电池优化"}
                </span>
              </div>
              <div className="flex flex-wrap items-center gap-2">
                {!alertStatus.ignoringBatteryOptimizations && (
                  <button
                    type="button"
                    onClick={() => void handleOpenBatterySettings("request")}
                    className="inline-flex items-center gap-1 px-2.5 py-1.5 rounded-lg bg-black text-white dark:bg-white dark:text-black text-[11px] font-semibold"
                  >
                    <BatteryWarning className="w-3 h-3" />
                    <span>一键加入白名单</span>
                  </button>
                )}
                <button
                  type="button"
                  onClick={() => void handleOpenBatterySettings("app_details")}
                  className="inline-flex items-center gap-1 px-2.5 py-1.5 rounded-lg border border-surface-border bg-surface text-gray-700 dark:text-gray-200 text-[11px] font-semibold"
                >
                  <span>应用详情</span>
                </button>
              </div>
              <p className="text-[10px] leading-relaxed text-gray-400">
                点击“一键加入白名单”在弹窗点允许；如机型未弹窗，点“应用详情”→ 耗电管理/省电策略 → 设为无限制。
              </p>
            </div>
          </div>
        )}

        {native && alertStatus?.lastError && (
          <div className="rounded-xl bg-[#fef1f2] dark:bg-[#f6465d]/12 border border-[#fed4d8] dark:border-[#f6465d]/30 px-3 py-2 text-[11px] font-mono text-[#e11d48] dark:text-[#f6465d] break-all">
            最近错误: {alertStatus.lastError}
          </div>
        )}

        <div className="flex flex-wrap items-center gap-2 pt-1">
          <button
            type="button"
            disabled={testAppAlertMutation.isPending}
            onClick={() => testAppAlertMutation.mutate()}
            className="inline-flex items-center gap-1.5 px-3 py-2 rounded-xl bg-black hover:bg-neutral-800 dark:bg-white dark:hover:bg-gray-200 text-white dark:text-black text-xs font-semibold transition-colors disabled:opacity-50"
          >
            <Bell className={`w-3.5 h-3.5 ${testAppAlertMutation.isPending ? "animate-pulse" : ""}`} />
            <span>{testAppAlertMutation.isPending ? "发送中..." : "测试本机提醒"}</span>
          </button>
        </div>
      </SettingsSection>

      {/* 2.5 Risk Thresholds */}
      <SettingsSection
        icon={<Sliders className="w-4 h-4" />}
        title="风控阈值参数"
        open={Boolean(openSections.risk)}
        onToggle={() => toggleSection("risk")}
        badge={
          <span className="text-[10px] font-mono text-gray-400">
            连败 {riskData?.consecutive_failures ?? 0}/{riskData?.max_consecutive_failures ?? "-"}
          </span>
        }
      >

        <form onSubmit={handleSaveRiskLimits} className="space-y-3 text-xs">
          <div className="grid grid-cols-2 sm:grid-cols-3 gap-2.5">
            <label className="space-y-1">
              <span className="text-[11px] text-gray-500 dark:text-gray-400 block">单笔上限 (U)</span>
              <input
                type="number"
                step="any"
                min="0"
                value={riskForm.max_single_order_usd}
                onChange={(e) => setRiskForm((p) => ({ ...p, max_single_order_usd: e.target.value }))}
                className="w-full px-2.5 py-2 rounded-xl bg-surface-subtle border border-surface-border font-mono focus:outline-none focus:border-black dark:focus:border-white"
              />
            </label>
            <label className="space-y-1">
              <span className="text-[11px] text-gray-500 dark:text-gray-400 block">单币上限 (U)</span>
              <input
                type="number"
                step="any"
                min="0"
                value={riskForm.max_symbol_notional_usd}
                onChange={(e) =>
                  setRiskForm((p) => ({ ...p, max_symbol_notional_usd: e.target.value }))
                }
                className="w-full px-2.5 py-2 rounded-xl bg-surface-subtle border border-surface-border font-mono focus:outline-none focus:border-black dark:focus:border-white"
              />
            </label>
            <label className="space-y-1">
              <span className="text-[11px] text-gray-500 dark:text-gray-400 block">总敞口上限 (U)</span>
              <input
                type="number"
                step="any"
                min="0"
                value={riskForm.max_total_notional_usd}
                onChange={(e) =>
                  setRiskForm((p) => ({ ...p, max_total_notional_usd: e.target.value }))
                }
                className="w-full px-2.5 py-2 rounded-xl bg-surface-subtle border border-surface-border font-mono focus:outline-none focus:border-black dark:focus:border-white"
              />
            </label>
            <label className="space-y-1">
              <span className="text-[11px] text-gray-500 dark:text-gray-400 block">日亏上限 (U)</span>
              <input
                type="number"
                step="any"
                min="0"
                value={riskForm.max_daily_loss_usd}
                onChange={(e) => setRiskForm((p) => ({ ...p, max_daily_loss_usd: e.target.value }))}
                className="w-full px-2.5 py-2 rounded-xl bg-surface-subtle border border-surface-border font-mono focus:outline-none focus:border-black dark:focus:border-white"
              />
            </label>
            <label className="space-y-1">
              <span className="text-[11px] text-gray-500 dark:text-gray-400 block">硬滑点 (%)</span>
              <input
                type="number"
                step="any"
                min="0"
                value={riskForm.max_hard_slippage_pct}
                onChange={(e) =>
                  setRiskForm((p) => ({ ...p, max_hard_slippage_pct: e.target.value }))
                }
                className="w-full px-2.5 py-2 rounded-xl bg-surface-subtle border border-surface-border font-mono focus:outline-none focus:border-black dark:focus:border-white"
              />
            </label>
            <label className="space-y-1">
              <span className="text-[11px] text-gray-500 dark:text-gray-400 block">连续失败熔断</span>
              <input
                type="number"
                step="1"
                min="1"
                value={riskForm.max_consecutive_failures}
                onChange={(e) =>
                  setRiskForm((p) => ({ ...p, max_consecutive_failures: e.target.value }))
                }
                className="w-full px-2.5 py-2 rounded-xl bg-surface-subtle border border-surface-border font-mono focus:outline-none focus:border-black dark:focus:border-white"
              />
            </label>
          </div>
          <div className="flex justify-end">
            <button
              type="submit"
              disabled={updateRiskMutation.isPending}
              className="px-4 py-2 rounded-xl bg-black hover:bg-neutral-800 dark:bg-white dark:hover:bg-gray-200 text-white dark:text-black font-semibold transition-colors disabled:opacity-50"
            >
              {updateRiskMutation.isPending ? "保存中..." : "保存风控参数"}
            </button>
          </div>
        </form>
      </SettingsSection>

      {/* 2.6 Alert Rules & Quiet Hours */}
      <SettingsSection
        icon={<Bell className="w-4 h-4" />}
        title="提醒规则与免打扰"
        open={Boolean(openSections.alertRules)}
        onToggle={() => toggleSection("alertRules")}
        badge={
          <span className="text-[10px] font-semibold text-gray-400">
            {alertPrefsForm.quiet_hours_enabled
              ? "免打扰已开"
              : alertPrefsForm.min_severity === "critical"
              ? "仅紧急"
              : alertPrefsForm.min_severity === "warning"
              ? "仅告警+"
              : "全部提示"}
          </span>
        }
      >

        <div className="space-y-3 text-xs">
          <div className="space-y-1.5">
            <span className="text-[11px] text-gray-500 dark:text-gray-400 block">最低推送级别</span>
            <div className="grid grid-cols-3 gap-1.5">
              {(
                [
                  { key: "info", label: "全部提示" },
                  { key: "warning", label: "仅告警+" },
                  { key: "critical", label: "仅紧急" },
                ] as const
              ).map((opt) => (
                <button
                  key={opt.key}
                  type="button"
                  onClick={() => setAlertPrefsForm((p) => ({ ...p, min_severity: opt.key }))}
                  className={`py-2 rounded-xl border font-semibold transition-colors ${
                    alertPrefsForm.min_severity === opt.key
                      ? "bg-black text-white border-black dark:bg-white dark:text-black dark:border-white"
                      : "bg-surface-subtle text-gray-600 dark:text-gray-300 border-surface-border hover:bg-surface-hover"
                  }`}
                >
                  {opt.label}
                </button>
              ))}
            </div>
          </div>

          <div className="space-y-1.5">
            <span className="text-[11px] text-gray-500 dark:text-gray-400 block">
              分类静音标签（点击切换）
            </span>
            <div className="flex flex-wrap gap-1.5">
              {ALERT_CATEGORIES.map((cat) => {
                const muted = alertPrefsForm.muted_categories.includes(cat.key);
                return (
                  <button
                    key={cat.key}
                    type="button"
                    onClick={() => toggleMutedCategory(cat.key)}
                    className={`px-3 py-1.5 rounded-full border font-semibold transition-colors ${
                      muted
                        ? "bg-[#fef1f2] text-[#e11d48] border-[#fed4d8] dark:bg-[#f6465d]/15 dark:text-[#f6465d] dark:border-[#f6465d]/30 line-through"
                        : "bg-surface-subtle text-gray-700 dark:text-gray-200 border-surface-border hover:bg-surface-hover"
                    }`}
                  >
                    {muted ? `已静音 · ${cat.label}` : cat.label}
                  </button>
                );
              })}
            </div>
          </div>

          <div className="rounded-xl bg-surface-subtle border border-surface-border p-3 space-y-2.5">
            <div className="flex items-center justify-between gap-2">
              <span className="font-semibold text-gray-900 dark:text-white">夜间免打扰</span>
              <MachinedToggle
                size="sm"
                checked={alertPrefsForm.quiet_hours_enabled}
                onChange={() =>
                  setAlertPrefsForm((p) => ({
                    ...p,
                    quiet_hours_enabled: !p.quiet_hours_enabled,
                  }))
                }
                ariaLabel="切换夜间免打扰"
              />
            </div>

            {alertPrefsForm.quiet_hours_enabled && (
              <div className="space-y-2.5 pt-2 border-t border-surface-border">
                <div className="grid grid-cols-2 gap-2.5">
                  <label className="space-y-1">
                    <span className="text-[11px] text-gray-500 dark:text-gray-400 block">
                      开始小时 (0-23)
                    </span>
                    <input
                      type="number"
                      min={0}
                      max={23}
                      value={alertPrefsForm.quiet_start_hour}
                      onChange={(e) =>
                        setAlertPrefsForm((p) => ({
                          ...p,
                          quiet_start_hour: Math.max(0, Math.min(23, Number(e.target.value) || 0)),
                        }))
                      }
                      className="w-full px-2.5 py-1.5 rounded-lg bg-surface border border-surface-border font-mono"
                    />
                  </label>
                  <label className="space-y-1">
                    <span className="text-[11px] text-gray-500 dark:text-gray-400 block">
                      结束小时 (0-23)
                    </span>
                    <input
                      type="number"
                      min={0}
                      max={23}
                      value={alertPrefsForm.quiet_end_hour}
                      onChange={(e) =>
                        setAlertPrefsForm((p) => ({
                          ...p,
                          quiet_end_hour: Math.max(0, Math.min(23, Number(e.target.value) || 0)),
                        }))
                      }
                      className="w-full px-2.5 py-1.5 rounded-lg bg-surface border border-surface-border font-mono"
                    />
                  </label>
                </div>
                <div className="flex items-center justify-between gap-2">
                  <span className="text-[11px] text-gray-600 dark:text-gray-300">
                    紧急告警穿透免打扰
                  </span>
                  <MachinedToggle
                    size="sm"
                    checked={alertPrefsForm.quiet_allow_critical}
                    onChange={() =>
                      setAlertPrefsForm((p) => ({
                        ...p,
                        quiet_allow_critical: !p.quiet_allow_critical,
                      }))
                    }
                    ariaLabel="紧急告警穿透免打扰"
                  />
                </div>
              </div>
            )}
          </div>

          <div className="flex items-center justify-end gap-2">
            <button
              type="button"
              disabled={updateSettingsMutation.isPending}
              onClick={() => updateSettingsMutation.mutate({ alerts: alertPrefsForm })}
              className="px-4 py-2 rounded-xl bg-black hover:bg-neutral-800 dark:bg-white dark:hover:bg-gray-200 text-white dark:text-black font-semibold transition-colors disabled:opacity-50"
            >
              {updateSettingsMutation.isPending ? "保存中..." : "保存提醒规则"}
            </button>
          </div>
        </div>
      </SettingsSection>

      {/* 2.7 System Diagnostics & R2 Backup */}
      <SettingsSection
        icon={<Database className="w-4 h-4" />}
        title="系统诊断与 R2 备份"
        open={Boolean(openSections.diagnostics)}
        onToggle={() => toggleSection("diagnostics")}
        badge={
          <span className="text-[10px] font-mono text-gray-400">
            {diagnostics?.r2_backup?.enabled
              ? `R2 · ${diagnostics.r2_backup.sync_count}`
              : "R2 未启"}
          </span>
        }
      >
        <div className="flex items-center justify-between gap-2">
          <span className="text-xs text-gray-500 dark:text-gray-400">服务运行状态与存储快照</span>
          <button
            type="button"
            disabled={fetchingDiagnostics}
            onClick={() => void refetchDiagnostics()}
            className="p-1.5 rounded-lg border border-surface-border bg-surface-subtle hover:bg-surface-hover text-gray-600 dark:text-gray-300"
            aria-label="刷新系统诊断"
          >
            <RefreshCw className={`w-3.5 h-3.5 ${fetchingDiagnostics ? "animate-spin" : ""}`} />
          </button>
        </div>

        <div className="grid grid-cols-2 sm:grid-cols-3 gap-2 text-xs">
          <div className="rounded-xl bg-surface-subtle border border-surface-border p-2.5">
            <span className="text-[11px] text-gray-400 block">运行时长</span>
            <span className="font-mono font-bold text-gray-900 dark:text-white">
              {diagnostics ? formatUptime(diagnostics.uptime_sec) : "-"}
            </span>
          </div>
          <div className="rounded-xl bg-surface-subtle border border-surface-border p-2.5">
            <span className="text-[11px] text-gray-400 block">OKX WS</span>
            <span
              className={`font-semibold ${
                diagnostics?.okx_ws?.connected
                  ? "text-[#008a52] dark:text-[#00c076]"
                  : "text-gray-500 dark:text-gray-400"
              }`}
            >
              {diagnostics?.okx_ws
                ? diagnostics.okx_ws.connected
                  ? `在线 (${diagnostics.okx_ws.subscribed_count})`
                  : "未连接"
                : "-"}
            </span>
          </div>
          <div className="rounded-xl bg-surface-subtle border border-surface-border p-2.5">
            <span className="text-[11px] text-gray-400 block">R2 备份</span>
            <span className="font-mono font-semibold text-gray-900 dark:text-white">
              {diagnostics?.r2_backup?.enabled
                ? `已同步 ${diagnostics.r2_backup.sync_count} 次`
                : "未启用"}
            </span>
          </div>
        </div>

        {diagnostics?.db_counts && (
          <div className="grid grid-cols-3 sm:grid-cols-6 gap-1.5 text-[11px] font-mono">
            {[
              { label: "提醒", val: diagnostics.db_counts.app_notifications },
              { label: "事件", val: diagnostics.db_counts.position_events },
              { label: "跟单仓", val: diagnostics.db_counts.copy_trade_positions },
              { label: "待补", val: diagnostics.db_counts.outbox_pending },
              { label: "死信", val: diagnostics.db_counts.outbox_dead },
              { label: "会话", val: diagnostics.db_counts.active_sessions },
            ].map((item) => (
              <div
                key={item.label}
                className="rounded-lg bg-surface-subtle border border-surface-border px-2 py-1.5 text-center"
              >
                <div className="text-[10px] text-gray-400">{item.label}</div>
                <div className="font-bold text-gray-900 dark:text-white">{item.val}</div>
              </div>
            ))}
          </div>
        )}

        {diagnostics?.r2_backup?.last_sync_at && (
          <div className="text-[11px] font-mono text-gray-500 dark:text-gray-400">
            上次备份：{formatGMT8DateTime(diagnostics.r2_backup.last_sync_at)} ·{" "}
            {formatBytes(diagnostics.r2_backup.last_sync_bytes)}
          </div>
        )}

        {diagnostics?.r2_backup?.last_error && (
          <div className="rounded-xl bg-[#fef1f2] dark:bg-[#f6465d]/12 border border-[#fed4d8] dark:border-[#f6465d]/30 px-3 py-2 text-[11px] font-mono text-[#e11d48] dark:text-[#f6465d] break-all">
            R2 错误: {diagnostics.r2_backup.last_error}
          </div>
        )}

        {native && diagSummary && (
          <div className="text-[11px] font-mono text-gray-500 dark:text-gray-400">
            本机日志：{diagSummary.logLines} 行 · 崩溃记录：{diagSummary.crashCount}
          </div>
        )}

        <div className="flex flex-wrap items-center gap-2">
          <button
            type="button"
            disabled={manualBackupMutation.isPending}
            onClick={() => manualBackupMutation.mutate()}
            className="inline-flex items-center gap-1.5 px-3 py-2 rounded-xl bg-black hover:bg-neutral-800 dark:bg-white dark:hover:bg-gray-200 text-white dark:text-black text-xs font-semibold transition-colors disabled:opacity-50"
          >
            <CloudUpload className={`w-3.5 h-3.5 ${manualBackupMutation.isPending ? "animate-pulse" : ""}`} />
            <span>{manualBackupMutation.isPending ? "同步中..." : "立即同步 R2"}</span>
          </button>

          {native && (
            <button
              type="button"
              disabled={exportingDiag}
              onClick={() => void handleExportDiagnostics()}
              className="inline-flex items-center gap-1.5 px-3 py-2 rounded-xl border border-surface-border bg-surface-subtle hover:bg-surface-hover text-xs font-semibold text-gray-800 dark:text-gray-100 transition-colors disabled:opacity-50"
            >
              <FileDown className="w-3.5 h-3.5" />
              <span>{exportingDiag ? "导出中..." : "导出诊断日志"}</span>
            </button>
          )}
        </div>
      </SettingsSection>

      {/* 3. Security & Privacy */}
      <SettingsSection
        icon={<Shield className="w-4 h-4" />}
        title="安全与隐私"
        open={Boolean(openSections.security)}
        onToggle={() => toggleSection("security")}
        badge={
          <span className="text-[10px] font-semibold text-gray-400">
            {securityPrefs.biometricEnabled || securityPrefs.privacyScreenEnabled
              ? "已保护"
              : native
              ? "未开启"
              : "仅 App"}
          </span>
        }
      >

        <div className="divide-y divide-surface-border">
          <div className="py-2.5 flex items-center justify-between gap-3">
            <div className="flex items-start gap-2.5 min-w-0">
              <Fingerprint className="w-4 h-4 text-gray-500 mt-0.5 shrink-0" />
              <div className="min-w-0">
                <div className="text-xs font-semibold text-gray-900 dark:text-white">
                  生物识别应用锁
                </div>
                <div className="text-[11px] text-gray-500 dark:text-gray-400">
                  {native
                    ? securityPrefs.biometricAvailable
                      ? "冷启动、后台超时及高危操作前校验指纹/面容"
                      : "当前设备未检测到可用生物识别"
                    : "仅 Android App 支持"}
                </div>
              </div>
            </div>
            <MachinedToggle
              size="sm"
              checked={securityPrefs.biometricEnabled}
              disabled={!native || !securityPrefs.biometricAvailable}
              onChange={() => void handleToggleBiometric()}
              ariaLabel="切换生物识别应用锁"
            />
          </div>

          <div className="py-2.5 flex items-center justify-between gap-3">
            <div className="flex items-start gap-2.5 min-w-0">
              <EyeOff className="w-4 h-4 text-gray-500 mt-0.5 shrink-0" />
              <div className="min-w-0">
                <div className="text-xs font-semibold text-gray-900 dark:text-white">
                  隐私防截屏保护
                </div>
                <div className="text-[11px] text-gray-500 dark:text-gray-400">
                  {native
                    ? "禁止系统截图并遮挡最近任务预览缩略图"
                    : "仅 Android App 支持"}
                </div>
              </div>
            </div>
            <MachinedToggle
              size="sm"
              checked={securityPrefs.privacyScreenEnabled}
              disabled={!native}
              onChange={() => void handleTogglePrivacy()}
              ariaLabel="切换隐私防截屏保护"
            />
          </div>
        </div>
      </SettingsSection>

      {/* 4. Logged-in Devices */}
      <SettingsSection
        icon={<Smartphone className="w-4 h-4" />}
        title="已登录设备"
        open={Boolean(openSections.sessions)}
        onToggle={() => toggleSection("sessions")}
        badge={
          <span className="text-[10px] font-mono text-gray-400">{sessions.length} 台</span>
        }
      >
        {otherSessionsCount > 0 && (
          <div className="flex justify-end">
            <button
              type="button"
              onClick={() => setConfirmLogoutOthers(true)}
              className="text-xs font-semibold text-[#e11d48] dark:text-[#f6465d] hover:underline"
            >
              下线其他设备
            </button>
          </div>
        )}

        {loadingSessions ? (
          <div className="text-xs text-gray-400 py-3">加载设备列表中...</div>
        ) : sessions.length === 0 ? (
          <div className="text-xs text-gray-400 py-3">暂无会话记录</div>
        ) : (
          <div className="divide-y divide-surface-border">
            {sessions.map((s) => (
              <div key={s.id} className="py-2.5 flex items-center justify-between gap-3">
                <div className="min-w-0 space-y-0.5">
                  <div className="flex items-center gap-1.5 flex-wrap">
                    <span className="text-xs font-bold text-gray-900 dark:text-white truncate">
                      {s.device_name || s.platform || "未知设备"}
                    </span>
                    {s.is_current && (
                      <span className="px-1.5 py-0.5 rounded bg-[#eafaf3] text-[#008a52] dark:bg-[#00c076]/15 dark:text-[#00c076] text-[10px] font-bold">
                        当前设备
                      </span>
                    )}
                    {s.platform && (
                      <span className="px-1.5 py-0.5 rounded bg-surface-subtle border border-surface-border text-[10px] font-mono text-gray-500 dark:text-gray-400">
                        {s.platform}
                        {s.app_version ? ` v${s.app_version}` : ""}
                      </span>
                    )}
                  </div>
                  <div className="text-[11px] font-mono text-gray-500 dark:text-gray-400">
                    {s.ip_addr || "-"} · 最近活跃 {formatGMT8DateTime(s.last_seen_at || s.created_at)}
                  </div>
                </div>
                {!s.is_current && (
                  <button
                    type="button"
                    disabled={revokeSessionMutation.isPending}
                    onClick={() => revokeSessionMutation.mutate(s.id)}
                    className="p-1.5 rounded-lg text-gray-400 hover:text-[#e11d48] dark:hover:text-[#f6465d] hover:bg-red-50 dark:hover:bg-[#f6465d]/12 transition-colors shrink-0"
                    title="下线该设备"
                    aria-label="下线该设备"
                  >
                    <Trash2 className="w-4 h-4" />
                  </button>
                )}
              </div>
            ))}
          </div>
        )}
      </SettingsSection>

      {/* 5. Version Info */}
      <SettingsSection
        icon={<Info className="w-4 h-4" />}
        title="版本"
        open={Boolean(openSections.version)}
        onToggle={() => toggleSection("version")}
        badge={
          <span className="text-[10px] font-mono text-gray-400">v{localVersion}</span>
        }
      >
        <div className="grid grid-cols-2 gap-2.5 text-xs">
          <div>
            <span className="text-[11px] text-gray-400 block">客户端版本</span>
            <span className="font-mono font-semibold text-gray-900 dark:text-white">
              v{appInfo?.versionName || "0.2.0"}
              {appInfo?.versionCode ? ` (${appInfo.versionCode})` : ""}
            </span>
          </div>
          <div>
            <span className="text-[11px] text-gray-400 block">服务端版本</span>
            <span className="font-mono font-semibold text-gray-900 dark:text-white">
              {health?.server_version ? `v${health.server_version}` : "-"}
              {health?.api_version ? ` · API ${health.api_version}` : ""}
            </span>
          </div>
          <div>
            <span className="text-[11px] text-gray-400 block">设备 ID</span>
            <span className="font-mono text-gray-600 dark:text-gray-300">
              {deviceId.slice(0, 12)}…
            </span>
          </div>
          <div>
            <span className="text-[11px] text-gray-400 block">离线缓存同步</span>
            <span className="font-mono text-gray-600 dark:text-gray-300 flex items-center gap-1">
              <Activity className="w-3 h-3 text-gray-400" />
              {lastSynced ? formatGMT8DateTime(lastSynced) : "暂无"}
            </span>
          </div>
        </div>
      </SettingsSection>

      {/* 5.5 App Update Check */}
      <SettingsSection
        icon={<Download className="w-4 h-4" />}
        title="应用更新检查"
        open={Boolean(openSections.update)}
        onToggle={() => toggleSection("update")}
        badge={
          forceUpdate ? (
            <span className="px-2 py-0.5 rounded-full bg-[#fef1f2] text-[#e11d48] border border-[#fed4d8] text-[10px] font-bold">
              需要更新
            </span>
          ) : hasUpdate ? (
            <span className="px-2 py-0.5 rounded-full bg-amber-50 text-amber-700 border border-amber-200 dark:bg-amber-500/15 dark:text-amber-300 dark:border-amber-500/30 text-[10px] font-bold">
              发现新版本
            </span>
          ) : (
            <span className="px-2 py-0.5 rounded-full bg-[#eafaf3] text-[#008a52] dark:bg-[#00c076]/15 dark:text-[#00c076] text-[10px] font-bold">
              已是最新
            </span>
          )
        }
      >

        <div className="grid grid-cols-3 gap-2 text-xs font-mono">
          <div className="rounded-xl bg-surface-subtle border border-surface-border p-2.5">
            <span className="text-[10px] text-gray-400 block font-sans">当前版本</span>
            <span className="font-bold text-gray-900 dark:text-white">v{localVersion}</span>
          </div>
          <div className="rounded-xl bg-surface-subtle border border-surface-border p-2.5">
            <span className="text-[10px] text-gray-400 block font-sans">最新版本</span>
            <span className="font-bold text-gray-900 dark:text-white">
              {latestAppVersion ? `v${latestAppVersion}` : "-"}
            </span>
          </div>
          <div className="rounded-xl bg-surface-subtle border border-surface-border p-2.5">
            <span className="text-[10px] text-gray-400 block font-sans">最低要求</span>
            <span className="font-bold text-gray-900 dark:text-white">
              {minAppVersion ? `v${minAppVersion}` : "-"}
            </span>
          </div>
        </div>

        {releaseUrl && (
          <button
            type="button"
            disabled={updatingApk}
            onClick={() => void handleAppUpdate(releaseUrl)}
            className="w-full py-2.5 rounded-xl bg-black hover:bg-neutral-800 dark:bg-white dark:hover:bg-gray-200 text-white dark:text-black text-xs font-bold inline-flex items-center justify-center gap-1.5 transition-colors disabled:opacity-50"
          >
            <Download className={`w-3.5 h-3.5 ${updatingApk ? "animate-bounce" : ""}`} />
            <span>{updatingApk ? "正在启动下载..." : "前往 Release / 下载更新"}</span>
          </button>
        )}
      </SettingsSection>

      {/* 6. Logout */}
      <button
        type="button"
        onClick={() => void handleLogout()}
        className="w-full py-3 rounded-2xl border border-[#fed4d8] dark:border-[#f6465d]/35 bg-[#fef1f2] dark:bg-[#f6465d]/12 hover:bg-[#fee2e5] dark:hover:bg-[#f6465d]/20 text-[#e11d48] dark:text-[#f6465d] text-sm font-bold inline-flex items-center justify-center gap-2 transition-colors shadow-xs"
      >
        <LogOut className="w-4 h-4" />
        <span>退出当前账号</span>
      </button>

      <BottomSheet
        open={confirmLogoutOthers}
        onClose={() => setConfirmLogoutOthers(false)}
        title="确认下线其他设备"
        subtitle={`将立即撤销其余 ${otherSessionsCount} 台设备的登录会话，当前设备不受影响。`}
        disabled={logoutOthersMutation.isPending}
        maxWidthClass="sm:max-w-sm"
      >
        <div className="flex items-center justify-end gap-2 pt-2">
          <button
            type="button"
            disabled={logoutOthersMutation.isPending}
            onClick={() => setConfirmLogoutOthers(false)}
            className="px-4 py-2 rounded-xl bg-surface-hover text-gray-700 dark:text-gray-200 text-xs font-semibold disabled:opacity-50"
          >
            取消
          </button>
          <button
            type="button"
            disabled={logoutOthersMutation.isPending}
            onClick={() => logoutOthersMutation.mutate()}
            className="px-4 py-2 rounded-xl bg-[#e11d48] hover:bg-[#be123c] text-white text-xs font-bold disabled:opacity-50"
          >
            {logoutOthersMutation.isPending ? "处理中..." : "确认下线"}
          </button>
        </div>
      </BottomSheet>
    </div>
  );
}
