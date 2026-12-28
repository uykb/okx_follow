import { useCallback, useEffect, useState } from "react";
import { useNavigate } from "react-router-dom";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  Activity,
  AlertTriangle,
  BatteryWarning,
  Bell,
  CheckCircle2,
  ChevronDown,
  CloudUpload,
  Database,
  Download,
  ExternalLink,
  EyeOff,
  FileDown,
  Fingerprint,
  Info,
  KeyRound,
  LogOut,
  Package,
  RefreshCw,
  Server,
  Shield,
  Smartphone,
  Trash2,
  Wifi,
  XCircle,
} from "lucide-react";
import { api, buildApiUrl } from "@/lib/api";
import { PluginsSection } from "@/plugins/PluginsSection";
import { useAppActive } from "@/lib/appVisibility";
import { formatGMT8DateTime } from "@/lib/date";
import {
  AlertServiceStatus,
  ApkDownloadProgress,
  AppInfo,
  authenticateBiometric,
  DiagnosticsSummaryResult,
  downloadAndInstallApk,
  exportDiagnostics,
  getAlertServiceStatus,
  getAppInfo,
  getAutoCheckUpdateEnabled,
  getDiagnosticsSummary,
  getNativeAlertsEnabled,
  getOrCreateDeviceId,
  getSecurityPrefs,
  getStoredApiBase,
  getStoredAuthToken,
  isNativeApp,
  normalizeApiBase,
  onApkDownloadProgress,
  openBatterySettings,
  openExternalUrl,
  SecurityPrefs,
  setAutoCheckUpdateEnabled,
  setBiometricLock,
  setNativeAlertsEnabled,
  setPrivacyScreen,
  setStoredApiBase,
  startNativeAlertService,
  stopNativeAlertService,
  WEB_APP_VERSION,
} from "@/lib/native";
import { clearQueryCache, getLastSyncedAt } from "@/lib/queryCache";
import { AlertPreferences, ExchangeTestResponse } from "@/types";
import { BottomSheet } from "@/components/BottomSheet";
import { CopyActionButton } from "@/components/motion/CopyActionButton";
import { emitIsland } from "@/components/motion/DynamicIsland";
import { GlassSelect } from "@/components/motion/GlassSelect";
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
    publicIp?: string | null;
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
  const [autoCheckUpdate, setAutoCheckUpdate] = useState(true);
  const [updateStatusText, setUpdateStatusText] = useState<string>("");
  const [downloadProgress, setDownloadProgress] = useState<ApkDownloadProgress | null>(null);
  const [confirmLogoutOthers, setConfirmLogoutOthers] = useState(false);
  const [confirmForceOverwriteR2, setConfirmForceOverwriteR2] = useState(false);

  // Runtime config (Level 0 SQLite-backed exchange APIs, strategy & password)
  const [okxApiKeyInput, setOkxApiKeyInput] = useState("");
  const [okxSecretInput, setOkxSecretInput] = useState("");
  const [okxPassphraseInput, setOkxPassphraseInput] = useState("");
  const [binanceApiKeyInput, setBinanceApiKeyInput] = useState("");
  const [binanceSecretInput, setBinanceSecretInput] = useState("");
  const [copyEnabledInput, setCopyEnabledInput] = useState(false);
  const [targetCodesInput, setTargetCodesInput] = useState("");
  const [multiplierInput, setMultiplierInput] = useState("10");
  const [marginTypeInput, setMarginTypeInput] = useState("CROSSED");
  const [leverageCapsInput, setLeverageCapsInput] = useState("");
  const [currentPwdInput, setCurrentPwdInput] = useState("");
  const [newAdminPwdInput, setNewAdminPwdInput] = useState("");
  const [showOkxCreds, setShowOkxCreds] = useState(false);
  const [showBinanceCreds, setShowBinanceCreds] = useState(false);
  const [showPasswordEdit, setShowPasswordEdit] = useState(false);
  const [exchangeTestResult, setExchangeTestResult] = useState<ExchangeTestResponse | null>(null);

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
    const [info, autoCheck] = await Promise.all([getAppInfo(), getAutoCheckUpdateEnabled()]);
    setAppInfo(info);
    setAutoCheckUpdate(autoCheck);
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

  useEffect(() => {
    if (!native) return;
    return onApkDownloadProgress((p) => {
      setDownloadProgress(p);
      if (p.stage === "downloading") {
        const dl = (p.downloadedBytes / (1024 * 1024)).toFixed(1);
        const tot = p.totalBytes > 0 ? (p.totalBytes / (1024 * 1024)).toFixed(1) : "?";
        setUpdateStatusText(
          p.totalBytes > 0
            ? `正在下载 ${dl} / ${tot} MiB · ${p.percent}%`
            : p.message || `正在下载 ${dl} MiB...`
        );
      } else if (p.stage === "verifying") {
        setUpdateStatusText(p.message || "正在校验安装包 SHA-256...");
      } else if (p.stage === "installing") {
        setUpdateStatusText(p.message || "系统安装程序已启动。");
      } else if (p.stage === "error") {
        setUpdateStatusText(p.message ? `更新失败：${p.message}` : "下载或校验失败");
      }
    });
  }, [native]);

  const { data: health } = useQuery({
    queryKey: ["health"],
    queryFn: api.checkHealth,
    refetchInterval: appActive ? 10000 : false,
    retry: false,
  });

  const { data: runtimeSettings, refetch: refetchRuntimeSettings } = useQuery({
    queryKey: ["runtimeSettings"],
    queryFn: api.getRuntimeSettings,
    enabled: Boolean(openSections.alertRules),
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
    enabled: Boolean(openSections.diagnostics),
    retry: false,
  });

  const {
    data: appUpdateInfo,
    isFetching: checkingUpdate,
  } = useQuery({
    queryKey: ["appUpdate"],
    queryFn: () => api.checkAppUpdate(false),
    staleTime: 5 * 60_000,
    enabled: Boolean(openSections.version),
    retry: false,
  });

  const { data: systemConfig, refetch: refetchSystemConfig } = useQuery({
    queryKey: ["systemConfig"],
    queryFn: api.getSystemConfig,
    enabled: Boolean(openSections.runtimeConfig),
    retry: false,
  });

  useEffect(() => {
    if (!systemConfig?.copytrade_strategy) return;
    const st = systemConfig.copytrade_strategy;
    setCopyEnabledInput(Boolean(st.enabled));
    setTargetCodesInput((st.target_trader_codes || []).join(","));
    setMultiplierInput(String(st.notional_multiplier ?? 10));
    setMarginTypeInput(st.margin_type || "CROSSED");
    setLeverageCapsInput(st.symbol_leverage_caps_text || "");
  }, [systemConfig]);

  const updateSystemConfigMutation = useMutation({
    mutationFn: api.updateSystemConfig,
    onSuccess: async (res) => {
      setOkxApiKeyInput("");
      setOkxSecretInput("");
      setOkxPassphraseInput("");
      setBinanceApiKeyInput("");
      setBinanceSecretInput("");
      setCurrentPwdInput("");
      setNewAdminPwdInput("");
      setShowOkxCreds(false);
      setShowBinanceCreds(false);
      setShowPasswordEdit(false);
      if (res.dual_position_mode === true) {
        emitIsland({
          message: "配置已热生效，但检测到币安双向持仓模式 (Hedge)，请改为单向持仓",
          tone: "warning",
          durationMs: 4200,
        });
      } else if (res.r2_sync_warning) {
        emitIsland({
          message: `配置已热生效（R2 同步警告: ${res.r2_sync_warning}）`,
          tone: "warning",
          durationMs: 4200,
        });
      } else {
        emitIsland({ message: "配置已保存并即时热生效", tone: "success" });
      }
      await Promise.all([
        refetchSystemConfig(),
        refetchDiagnostics(),
        queryClient.invalidateQueries({ queryKey: ["health"] }),
        queryClient.invalidateQueries({ queryKey: ["copytradeStatus"] }),
      ]);
    },
    onError: (err: Error) => {
      emitIsland({ message: `配置保存失败: ${err.message}`, tone: "error", durationMs: 3600 });
    },
  });

  const testExchangeMutation = useMutation({
    mutationFn: api.testExchangeConfig,
    onSuccess: (res) => {
      setExchangeTestResult(res);
      if (res.binance?.dual_position_mode) {
        emitIsland({ message: "警告：币安当前为双向持仓模式", tone: "warning", durationMs: 3600 });
      } else if (res.okx?.ok || res.binance?.ok) {
        emitIsland({ message: "交易所连通性检测完成", tone: "success" });
      } else {
        emitIsland({ message: "检测完成，请查看结果提示", tone: "warning" });
      }
    },
    onError: (err: Error) => {
      emitIsland({ message: `测试失败: ${err.message}`, tone: "error", durationMs: 3200 });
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
    mutationFn: (forceOverwrite: boolean = false) => api.triggerManualBackup(forceOverwrite),
    onSuccess: async (res) => {
      setConfirmForceOverwriteR2(false);
      emitIsland({
        message: res.synced ? "R2 备份同步完成" : "当前数据无变化或未启用 R2",
        tone: res.synced ? "success" : "info",
      });
      await refetchDiagnostics();
    },
    onError: (err: Error) => {
      setConfirmForceOverwriteR2(false);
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
    enabled: Boolean(openSections.sessions),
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
      publicIp: res.publicIp ?? res.data?.public_ip ?? res.data?.data?.public_ip ?? null,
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

  const handleToggleAutoCheckUpdate = async () => {
    const next = !autoCheckUpdate;
    setAutoCheckUpdate(next);
    await setAutoCheckUpdateEnabled(next);
    emitIsland({
      message: next ? "已开启启动时自动检查更新" : "已关闭自动检查更新",
      tone: "info",
    });
  };

  const handleManualCheckUpdate = async () => {
    setUpdateStatusText("正在检查更新...");
    setDownloadProgress(null);
    try {
      const fresh = await api.checkAppUpdate(true);
      queryClient.setQueryData(["appUpdate"], fresh);
      const hasNew = Boolean(fresh.version && compareSemver(fresh.version, localVersion) > 0);
      if (hasNew) {
        setUpdateStatusText(`发现新版本 v${fresh.version}`);
        emitIsland({ message: `发现新版本 v${fresh.version}`, tone: "success" });
      } else {
        setUpdateStatusText(`当前已是最新版本 v${localVersion}`);
        emitIsland({ message: "当前已是最新版本", tone: "info" });
      }
    } catch (err: any) {
      setUpdateStatusText(err?.message ? `检查失败：${err.message}` : "检查更新失败");
      emitIsland({ message: `检查更新失败: ${err?.message || "网络异常"}`, tone: "error" });
    }
  };

  const handleAppUpdate = async (releaseUrl: string) => {
    const targetUrl =
      native && appUpdateInfo?.proxy_download_path
        ? buildApiUrl(appUpdateInfo.proxy_download_path)
        : appUpdateInfo?.apk_url || releaseUrl;
    if (!targetUrl) return;
    const isProxy = Boolean(native && appUpdateInfo?.proxy_download_path);
    const isDirectApk = isProxy || /\.apk(\?.*)?$/i.test(targetUrl.trim());
    if (native && isDirectApk) {
      setUpdatingApk(true);
      setDownloadProgress(null);
      setUpdateStatusText("正在启动应用内下载...");
      try {
        const res = await downloadAndInstallApk({
          apkUrl: targetUrl,
          expectedSha256: appUpdateInfo?.sha256 || undefined,
          authToken: isProxy ? getStoredAuthToken() || undefined : undefined,
        });
        if (res.started) {
          setUpdateStatusText("系统安装程序已启动。");
          emitIsland({ message: "系统安装程序已启动", tone: "success" });
        } else if (res.needsInstallPermission) {
          setUpdateStatusText("请先在系统设置中允许安装未知来源应用，然后再次点击下载并安装。");
          emitIsland({
            message: "请先允许安装未知来源应用后重试",
            tone: "warning",
            durationMs: 3200,
          });
        } else {
          const errText = res.error || "下载更新失败";
          setUpdateStatusText(`更新失败：${errText}`);
          emitIsland({ message: `${errText}，可点击打开发布页面手动下载`, tone: "warning", durationMs: 3600 });
        }
      } finally {
        setUpdatingApk(false);
      }
      return;
    }
    void openExternalUrl(releaseUrl || targetUrl);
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

  const localVersion = appInfo?.versionName || WEB_APP_VERSION;
  const deviceAbi = appInfo?.abi || "arm64-v8a";
  const latestAppVersion =
    appUpdateInfo?.version ||
    health?.latest_app_version ||
    health?.data?.latest_app_version ||
    diagnostics?.app_release?.latest_app_version ||
    runtimeSettings?.app_release?.latest_app_version ||
    "";
  const minAppVersion =
    appUpdateInfo?.min_app_version ||
    health?.min_app_version ||
    health?.data?.min_app_version ||
    diagnostics?.app_release?.min_app_version ||
    runtimeSettings?.app_release?.min_app_version ||
    "";
  const releaseUrl =
    appUpdateInfo?.release_url ||
    health?.release_url ||
    health?.data?.release_url ||
    diagnostics?.app_release?.release_url ||
    runtimeSettings?.app_release?.release_url ||
    "";
  const hasUpdate = Boolean(latestAppVersion && compareSemver(latestAppVersion, localVersion) > 0);
  const forceUpdate = Boolean(minAppVersion && compareSemver(minAppVersion, localVersion) > 0);
  const canInAppDownload = Boolean(
    native &&
      (appUpdateInfo?.proxy_download_path ||
        (appUpdateInfo?.apk_url && /\.apk(\?.*)?$/i.test(appUpdateInfo.apk_url)))
  );
  const assetSizeMiB =
    appUpdateInfo?.asset_size_bytes && appUpdateInfo.asset_size_bytes > 0
      ? `${(appUpdateInfo.asset_size_bytes / (1024 * 1024)).toFixed(1)} MiB`
      : null;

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
              className={`rounded-xl border px-3 py-2 text-xs space-y-1.5 ${
                pingResult.ok
                  ? "bg-[#eafaf3] border-[#a3e9cb] text-[#008a52] dark:bg-[#00c076]/12 dark:border-[#00c076]/30 dark:text-[#00c076]"
                  : "bg-[#fef1f2] border-[#fed4d8] text-[#e11d48] dark:bg-[#f6465d]/12 dark:border-[#f6465d]/30 dark:text-[#f6465d]"
              }`}
            >
              <div className="flex items-center justify-between gap-2">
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
              {pingResult.ok && (
                <div className="pt-1.5 border-t border-[#a3e9cb]/70 dark:border-[#00c076]/25 flex items-center justify-between gap-2 text-[11px]">
                  <span className="font-mono truncate">
                    公网 IP: <strong>{pingResult.publicIp || "暂未获取到"}</strong>
                  </span>
                  {pingResult.publicIp && (
                    <CopyActionButton
                      text={pingResult.publicIp}
                      label="复制"
                      successMessage="已复制服务器公网 IP"
                      title="复制公网 IP"
                      className="px-2 py-0.5 rounded-md border border-[#a3e9cb] dark:border-[#00c076]/35 bg-white/70 dark:bg-black/25 text-[10px] font-semibold shrink-0"
                    />
                  )}
                </div>
              )}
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

      {/* 1.5 Exchange APIs, Strategy & Admin Password (SQLite Hot-Reload) */}
      <SettingsSection
        icon={<KeyRound className="w-4 h-4" />}
        title="交易所与策略配置"
        open={Boolean(openSections.runtimeConfig)}
        onToggle={() => toggleSection("runtimeConfig")}
        badge={
          <span className="text-[10px] font-mono text-gray-400">
            {systemConfig?.exchange_binance?.has_credentials ? "币安已配" : "未配 API"}
            {systemConfig?.r2_boot?.source === "sentinel_boot" ? " · 1-Var" : ""}
          </span>
        }
      >
        <div className="space-y-3 text-xs">
          {/* Compact clickable exchange credential chips (tap to expand/edit) */}
          <div className="grid grid-cols-2 gap-2">
            <button
              type="button"
              aria-expanded={showOkxCreds}
              onClick={() => setShowOkxCreds((v) => !v)}
              className={`rounded-xl border p-2.5 text-left transition-colors flex items-center justify-between gap-2 ${
                showOkxCreds
                  ? "bg-surface border-black dark:border-white ring-1 ring-black/10 dark:ring-white/15"
                  : "bg-surface-subtle border-surface-border hover:bg-surface-hover"
              }`}
            >
              <div className="flex items-center gap-2 min-w-0">
                <span className="w-7 h-7 rounded-lg bg-black dark:bg-white text-white dark:text-black text-[9px] font-extrabold tracking-tight flex items-center justify-center shrink-0">
                  OKX
                </span>
                <div className="min-w-0">
                  <span className="text-[10px] text-gray-400 block leading-tight">OKX API</span>
                  <span className="font-mono font-semibold text-gray-900 dark:text-white truncate block text-[11px]">
                    {systemConfig?.exchange_okx?.has_credentials
                      ? systemConfig.exchange_okx.api_key_masked || "已配置"
                      : "未配置"}
                  </span>
                </div>
              </div>
              <ChevronDown
                className={`w-3.5 h-3.5 text-gray-400 shrink-0 transition-transform duration-200 ${
                  showOkxCreds ? "rotate-180" : ""
                }`}
              />
            </button>

            <button
              type="button"
              aria-expanded={showBinanceCreds}
              onClick={() => setShowBinanceCreds((v) => !v)}
              className={`rounded-xl border p-2.5 text-left transition-colors flex items-center justify-between gap-2 ${
                showBinanceCreds
                  ? "bg-surface border-black dark:border-white ring-1 ring-black/10 dark:ring-white/15"
                  : "bg-surface-subtle border-surface-border hover:bg-surface-hover"
              }`}
            >
              <div className="flex items-center gap-2 min-w-0">
                <span className="w-7 h-7 rounded-lg bg-[#f0b90b] text-black text-[9px] font-extrabold tracking-tight flex items-center justify-center shrink-0">
                  BN
                </span>
                <div className="min-w-0">
                  <span className="text-[10px] text-gray-400 block leading-tight">币安合约</span>
                  <span className="font-mono font-semibold text-gray-900 dark:text-white truncate block text-[11px]">
                    {systemConfig?.exchange_binance?.has_credentials
                      ? systemConfig.exchange_binance.api_key_masked || "已配置"
                      : "未配置"}
                  </span>
                </div>
              </div>
              <ChevronDown
                className={`w-3.5 h-3.5 text-gray-400 shrink-0 transition-transform duration-200 ${
                  showBinanceCreds ? "rotate-180" : ""
                }`}
              />
            </button>
          </div>

          {/* OKX credentials (hidden until icon/card tapped) */}
          {showOkxCreds && (
            <div className="rounded-xl bg-surface-subtle border border-surface-border p-3 space-y-2 animate-fade-in">
              <div className="font-semibold text-gray-900 dark:text-white">OKX 凭证（仅需只读）</div>
              <input
                type="text"
                value={okxApiKeyInput}
                onChange={(e) => setOkxApiKeyInput(e.target.value)}
                placeholder={
                  systemConfig?.exchange_okx?.has_credentials
                    ? "OKX API Key（留空保持原值）"
                    : "OKX API Key"
                }
                className="w-full px-3 py-2 rounded-lg bg-surface border border-surface-border text-xs font-mono text-gray-900 dark:text-white"
              />
              <div className="grid grid-cols-1 sm:grid-cols-2 gap-2">
                <input
                  type="password"
                  value={okxSecretInput}
                  onChange={(e) => setOkxSecretInput(e.target.value)}
                  placeholder="Secret Key（留空保持原值）"
                  className="w-full px-3 py-2 rounded-lg bg-surface border border-surface-border text-xs font-mono text-gray-900 dark:text-white"
                />
                <input
                  type="password"
                  value={okxPassphraseInput}
                  onChange={(e) => setOkxPassphraseInput(e.target.value)}
                  placeholder="Passphrase（留空保持原值）"
                  className="w-full px-3 py-2 rounded-lg bg-surface border border-surface-border text-xs font-mono text-gray-900 dark:text-white"
                />
              </div>
            </div>
          )}

          {/* Binance credentials (hidden until icon/card tapped) */}
          {showBinanceCreds && (
            <div className="rounded-xl bg-surface-subtle border border-surface-border p-3 space-y-2 animate-fade-in">
              <div className="font-semibold text-gray-900 dark:text-white">
                币安合约凭证（禁开提现 + 绑白名单 IP）
              </div>
              <input
                type="text"
                value={binanceApiKeyInput}
                onChange={(e) => setBinanceApiKeyInput(e.target.value)}
                placeholder={
                  systemConfig?.exchange_binance?.has_credentials
                    ? "Binance API Key（留空保持原值）"
                    : "Binance API Key"
                }
                className="w-full px-3 py-2 rounded-lg bg-surface border border-surface-border text-xs font-mono text-gray-900 dark:text-white"
              />
              <input
                type="password"
                value={binanceSecretInput}
                onChange={(e) => setBinanceSecretInput(e.target.value)}
                placeholder="Binance Secret Key（留空保持原值）"
                className="w-full px-3 py-2 rounded-lg bg-surface border border-surface-border text-xs font-mono text-gray-900 dark:text-white"
              />
            </div>
          )}

          {/* Core copytrade strategy */}
          <div className="rounded-xl bg-surface-subtle border border-surface-border p-3 space-y-2.5">
            <div className="flex items-center justify-between gap-2">
              <span className="font-semibold text-gray-900 dark:text-white">自动跟单策略</span>
              <MachinedToggle
                size="sm"
                checked={copyEnabledInput}
                onChange={() => setCopyEnabledInput((v) => !v)}
                ariaLabel="切换自动跟单总开关"
              />
            </div>
            <label className="block space-y-1">
              <span className="text-[11px] text-gray-500 dark:text-gray-400 block">
                目标交易员代码（英文逗号分隔）
              </span>
              <input
                type="text"
                value={targetCodesInput}
                onChange={(e) => setTargetCodesInput(e.target.value)}
                placeholder="例如 1D3C97AE1445E81F"
                className="w-full px-3 py-2 rounded-lg bg-surface border border-surface-border text-xs font-mono text-gray-900 dark:text-white"
              />
            </label>
            <div className="grid grid-cols-2 gap-2">
              <label className="block space-y-1">
                <span className="text-[11px] text-gray-500 dark:text-gray-400 block">
                  名义价值倍率
                </span>
                <input
                  type="number"
                  step="0.1"
                  min="0.1"
                  value={multiplierInput}
                  onChange={(e) => setMultiplierInput(e.target.value)}
                  className="w-full px-3 py-2 rounded-lg bg-surface border border-surface-border text-xs font-mono text-gray-900 dark:text-white"
                />
              </label>
              <div className="space-y-1">
                <span className="text-[11px] text-gray-500 dark:text-gray-400 block">
                  保证金模式
                </span>
                <GlassSelect
                  value={marginTypeInput}
                  onChange={setMarginTypeInput}
                  options={[
                    { value: "CROSSED", label: "CROSSED (全仓)" },
                    { value: "ISOLATED", label: "ISOLATED (逐仓)" },
                  ]}
                  className="w-full"
                />
              </div>
            </div>
            <label className="block space-y-1">
              <span className="text-[11px] text-gray-500 dark:text-gray-400 block">
                币种杠杆上限（如 ANTUSDT:20,SOXLUSDT:20）
              </span>
              <input
                type="text"
                value={leverageCapsInput}
                onChange={(e) => setLeverageCapsInput(e.target.value)}
                className="w-full px-3 py-2 rounded-lg bg-surface border border-surface-border text-xs font-mono text-gray-900 dark:text-white"
              />
            </label>
          </div>

          {/* Admin password change (collapsed by default) */}
          <div className="rounded-xl bg-surface-subtle border border-surface-border overflow-hidden">
            <button
              type="button"
              aria-expanded={showPasswordEdit}
              onClick={() => setShowPasswordEdit((v) => !v)}
              className="w-full px-3 py-2.5 flex items-center justify-between gap-2 text-left hover:bg-surface-hover transition-colors"
            >
              <span className="font-semibold text-gray-900 dark:text-white">修改管理员密码</span>
              <ChevronDown
                className={`w-3.5 h-3.5 text-gray-400 shrink-0 transition-transform duration-200 ${
                  showPasswordEdit ? "rotate-180" : ""
                }`}
              />
            </button>
            {showPasswordEdit && (
              <div className="px-3 pb-3 pt-1 grid grid-cols-1 sm:grid-cols-2 gap-2 border-t border-surface-border/70 animate-fade-in">
                <input
                  type="password"
                  value={currentPwdInput}
                  onChange={(e) => setCurrentPwdInput(e.target.value)}
                  placeholder="当前管理员密码"
                  className="w-full px-3 py-2 rounded-lg bg-surface border border-surface-border text-xs font-mono text-gray-900 dark:text-white"
                />
                <input
                  type="password"
                  value={newAdminPwdInput}
                  onChange={(e) => setNewAdminPwdInput(e.target.value)}
                  placeholder="新密码（至少 8 位）"
                  className="w-full px-3 py-2 rounded-lg bg-surface border border-surface-border text-xs font-mono text-gray-900 dark:text-white"
                />
              </div>
            )}
          </div>

          {exchangeTestResult && (
            <div className="rounded-xl border border-surface-border bg-surface-subtle p-2.5 text-[11px] space-y-1 font-mono">
              <div
                className={
                  exchangeTestResult.okx?.ok
                    ? "text-[#008a52] dark:text-[#00c076]"
                    : "text-gray-500 dark:text-gray-400"
                }
              >
                OKX: {exchangeTestResult.okx?.message}
              </div>
              <div
                className={
                  exchangeTestResult.binance?.dual_position_mode
                    ? "text-amber-600 dark:text-amber-400 font-bold"
                    : exchangeTestResult.binance?.ok
                    ? "text-[#008a52] dark:text-[#00c076]"
                    : "text-gray-500 dark:text-gray-400"
                }
              >
                Binance: {exchangeTestResult.binance?.message}
                {exchangeTestResult.binance?.balance_usdt
                  ? ` (余额 ${exchangeTestResult.binance.balance_usdt} U)`
                  : ""}
              </div>
            </div>
          )}

          <div className="flex flex-wrap items-center justify-end gap-2 pt-1">
            <button
              type="button"
              disabled={testExchangeMutation.isPending}
              onClick={() =>
                testExchangeMutation.mutate({
                  okx_api_key: okxApiKeyInput.trim() || undefined,
                  okx_secret_key: okxSecretInput.trim() || undefined,
                  okx_passphrase: okxPassphraseInput.trim() || undefined,
                  binance_api_key: binanceApiKeyInput.trim() || undefined,
                  binance_secret_key: binanceSecretInput.trim() || undefined,
                })
              }
              className="px-3 py-2 rounded-xl border border-surface-border bg-surface-subtle hover:bg-surface-hover text-xs font-semibold text-gray-700 dark:text-gray-200 disabled:opacity-50"
            >
              {testExchangeMutation.isPending ? "检测中..." : "测试连通与持仓模式"}
            </button>
            <button
              type="button"
              disabled={updateSystemConfigMutation.isPending}
              onClick={() =>
                updateSystemConfigMutation.mutate({
                  exchange_okx:
                    okxApiKeyInput.trim() || okxSecretInput.trim() || okxPassphraseInput.trim()
                      ? {
                          api_key: okxApiKeyInput.trim() || undefined,
                          secret_key: okxSecretInput.trim() || undefined,
                          passphrase: okxPassphraseInput.trim() || undefined,
                        }
                      : undefined,
                  exchange_binance:
                    binanceApiKeyInput.trim() || binanceSecretInput.trim()
                      ? {
                          api_key: binanceApiKeyInput.trim() || undefined,
                          secret_key: binanceSecretInput.trim() || undefined,
                        }
                      : undefined,
                  copytrade_strategy: {
                    enabled: copyEnabledInput,
                    target_trader_codes: targetCodesInput
                      .split(",")
                      .map((s) => s.trim())
                      .filter(Boolean),
                    notional_multiplier: Math.max(0.01, Number(multiplierInput) || 10),
                    margin_type: marginTypeInput,
                    symbol_leverage_caps_text: leverageCapsInput,
                  },
                  password_change: newAdminPwdInput.trim()
                    ? {
                        current_password: currentPwdInput.trim(),
                        new_admin_password: newAdminPwdInput.trim(),
                      }
                    : undefined,
                })
              }
              className="px-4 py-2 rounded-xl bg-black hover:bg-neutral-800 dark:bg-white dark:hover:bg-gray-200 text-white dark:text-black text-xs font-semibold disabled:opacity-50"
            >
              {updateSystemConfigMutation.isPending ? "保存中..." : "保存并热生效"}
            </button>
          </div>
        </div>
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

        {diagnostics?.r2_backup?.conflict_detected && (
          <div className="rounded-xl bg-amber-50 dark:bg-amber-500/15 border border-amber-300 dark:border-amber-500/40 px-3 py-2.5 text-xs text-amber-900 dark:text-amber-200 space-y-2">
            <div className="flex items-start gap-2 font-bold">
              <AlertTriangle className="w-4 h-4 shrink-0 mt-0.5 text-amber-600 dark:text-amber-400" />
              <span>检测到 R2 数据库存在外部手工修改冲突 (HTTP 412)</span>
            </div>
            <p className="text-[11px] leading-relaxed">
              为保护您手动上传的 app.db 不被覆盖，自动上传已暂停。若要加载远端最新库请重启 Koyeb 容器；若确定保留当前内存状态可点击下方强制覆写。
            </p>
            <button
              type="button"
              onClick={() => setConfirmForceOverwriteR2(true)}
              className="px-3 py-1.5 rounded-lg bg-amber-600 hover:bg-amber-700 text-white text-[11px] font-bold"
            >
              强制覆写 R2
            </button>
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
            onClick={() => manualBackupMutation.mutate(false)}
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

      {/* 5. Version & Update Check */}
      <SettingsSection
        icon={<Info className="w-4 h-4" />}
        title="版本与更新"
        open={Boolean(openSections.version)}
        onToggle={() => toggleSection("version")}
        badge={
          forceUpdate ? (
            <span className="px-2 py-0.5 rounded-full bg-[#fef1f2] text-[#e11d48] border border-[#fed4d8] text-[10px] font-bold">
              需要更新
            </span>
          ) : hasUpdate ? (
            <span className="px-2 py-0.5 rounded-full bg-amber-50 text-amber-700 border border-amber-200 dark:bg-amber-500/15 dark:text-amber-300 dark:border-amber-500/30 text-[10px] font-bold">
              v{latestAppVersion} 可更新
            </span>
          ) : (
            <span className="text-[10px] font-mono text-gray-400">
              v{localVersion} · 最新
            </span>
          )
        }
      >
        {/* Auto-check toggle modeled after native updater */}
        <div className="flex items-center justify-between gap-3 pb-2 border-b border-surface-border">
          <div className="min-w-0">
            <div className="text-xs font-bold text-gray-900 dark:text-white">检查更新</div>
            <div className="text-[11px] text-gray-500 dark:text-gray-400">
              启动 OKX Sentinel 时自动检查更新。
            </div>
          </div>
          <MachinedToggle
            size="sm"
            checked={autoCheckUpdate}
            onChange={() => void handleToggleAutoCheckUpdate()}
            ariaLabel="切换启动时自动检查更新"
          />
        </div>

        {/* Release metadata summary line */}
        <div className="rounded-xl bg-surface-subtle border border-surface-border p-3 space-y-2 text-xs">
          <div className="flex items-center justify-between gap-2">
            <div className="inline-flex items-center gap-1.5 font-mono font-bold text-gray-900 dark:text-white min-w-0">
              <Package className="w-4 h-4 text-amber-600 dark:text-amber-400 shrink-0" />
              <span className="truncate">
                v{hasUpdate ? latestAppVersion : localVersion} • {deviceAbi}
                {assetSizeMiB && hasUpdate ? ` • ${assetSizeMiB}` : ""}
              </span>
            </div>
            {appUpdateInfo?.sha256 && hasUpdate && (
              <span className="text-[10px] font-mono px-1.5 py-0.5 rounded bg-[#eafaf3] text-[#008a52] dark:bg-[#00c076]/15 dark:text-[#00c076] shrink-0">
                SHA256
              </span>
            )}
          </div>

          {updateStatusText && (
            <div className="text-[11px] text-gray-600 dark:text-gray-300 font-medium">
              {updateStatusText}
            </div>
          )}

          {updatingApk && downloadProgress?.stage === "downloading" && (
            <div className="w-full h-1.5 rounded-full bg-surface-border overflow-hidden">
              <div
                className="h-full bg-black dark:bg-white transition-all duration-150"
                style={{
                  width: `${Math.max(4, Math.min(100, downloadProgress.percent || 4))}%`,
                }}
              />
            </div>
          )}

          <div className="flex items-center justify-between gap-2 pt-1 text-[11px] text-gray-500 dark:text-gray-400 font-mono">
            <span>
              当前 v{localVersion}
              {appInfo?.versionCode ? ` (${appInfo.versionCode})` : ""}
            </span>
            <span>
              服务端 {health?.server_version ? `v${health.server_version}` : "-"}
            </span>
          </div>
        </div>

        {/* Action buttons */}
        <div className="flex flex-wrap items-center justify-end gap-2">
          <button
            type="button"
            disabled={checkingUpdate || updatingApk}
            onClick={() => void handleManualCheckUpdate()}
            className="inline-flex items-center gap-1.5 px-3.5 py-2 rounded-xl border border-surface-border bg-surface-subtle hover:bg-surface-hover text-xs font-semibold text-gray-800 dark:text-gray-100 transition-colors disabled:opacity-50"
          >
            <RefreshCw className={`w-3.5 h-3.5 ${checkingUpdate ? "animate-spin" : ""}`} />
            <span>{checkingUpdate ? "检查中..." : "立即检查"}</span>
          </button>

          {releaseUrl && (
            <button
              type="button"
              onClick={() => void openExternalUrl(releaseUrl)}
              className="inline-flex items-center gap-1.5 px-3.5 py-2 rounded-xl border border-surface-border bg-surface-subtle hover:bg-surface-hover text-xs font-semibold text-gray-800 dark:text-gray-100 transition-colors"
            >
              <ExternalLink className="w-3.5 h-3.5" />
              <span>打开发布页面</span>
            </button>
          )}

          {(hasUpdate || canInAppDownload) && releaseUrl && (
            <button
              type="button"
              disabled={updatingApk}
              onClick={() => void handleAppUpdate(releaseUrl)}
              className="w-full sm:w-auto inline-flex items-center justify-center gap-1.5 px-4 py-2 rounded-xl bg-black hover:bg-neutral-800 dark:bg-white dark:hover:bg-gray-200 text-white dark:text-black text-xs font-bold transition-colors disabled:opacity-50"
            >
              <Download className={`w-3.5 h-3.5 ${updatingApk ? "animate-bounce" : ""}`} />
              <span>
                {updatingApk
                  ? "正在下载安装..."
                  : canInAppDownload
                  ? hasUpdate
                    ? `下载并安装 v${latestAppVersion}`
                    : "重新下载并安装"
                  : "前往下载更新"}
              </span>
            </button>
          )}
        </div>

        <div className="grid grid-cols-2 gap-2.5 pt-2 border-t border-surface-border text-[11px]">
          <div>
            <span className="text-gray-400 block">设备 ID</span>
            <span className="font-mono text-gray-600 dark:text-gray-300">
              {deviceId.slice(0, 12)}…
            </span>
          </div>
          <div>
            <span className="text-gray-400 block">离线缓存同步</span>
            <span className="font-mono text-gray-600 dark:text-gray-300 flex items-center gap-1">
              <Activity className="w-3 h-3 text-gray-400" />
              {lastSynced ? formatGMT8DateTime(lastSynced) : "暂无"}
            </span>
          </div>
        </div>
      </SettingsSection>

      <PluginsSection
        open={Boolean(openSections.plugins)}
        onToggle={() => toggleSection("plugins")}
      />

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
        open={confirmForceOverwriteR2}
        onClose={() => setConfirmForceOverwriteR2(false)}
        title="确认强制覆写 R2 数据库"
        subtitle="将忽略远端 ETag 冲突检测，用当前运行中的 SQLite 快照直接覆盖 Cloudflare R2 中的 app.db。"
        disabled={manualBackupMutation.isPending}
        maxWidthClass="sm:max-w-sm"
      >
        <div className="flex items-center justify-end gap-2 pt-2">
          <button
            type="button"
            disabled={manualBackupMutation.isPending}
            onClick={() => setConfirmForceOverwriteR2(false)}
            className="px-4 py-2 rounded-xl bg-surface-hover text-gray-700 dark:text-gray-200 text-xs font-semibold disabled:opacity-50"
          >
            取消
          </button>
          <button
            type="button"
            disabled={manualBackupMutation.isPending}
            onClick={() => manualBackupMutation.mutate(true)}
            className="px-4 py-2 rounded-xl bg-amber-600 hover:bg-amber-700 text-white text-xs font-bold disabled:opacity-50"
          >
            {manualBackupMutation.isPending ? "覆盖中..." : "确认覆盖"}
          </button>
        </div>
      </BottomSheet>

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
