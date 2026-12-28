import { useCallback, useEffect, useRef, useState } from "react";
import { useNavigate } from "react-router-dom";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  Activity,
  Bell,
  Database,
  Download,
  ExternalLink,
  EyeOff,
  Fingerprint,
  Info,
  KeyRound,
  LogOut,
  Package,
  Puzzle,
  RefreshCw,
  Server,
  Smartphone,
  Wifi,
} from "lucide-react";
import { api, buildApiUrl } from "@/lib/api";
import {
  SettingsGroup,
  SettingsRow,
  SettingsToggleRow,
} from "@/components/settings/SettingsList";
import {
  ServerConnectionSheet,
  ServerPingResult,
} from "@/components/settings/ServerConnectionSheet";
import { CredentialsSheet } from "@/components/settings/CredentialsSheet";
import { AlertsConfigSheet } from "@/components/settings/AlertsConfigSheet";
import { DiagnosticsSheet } from "@/components/settings/DiagnosticsSheet";
import { SessionsSheet } from "@/components/settings/SessionsSheet";
import { PluginsSheet } from "@/components/settings/PluginsSheet";
import { useAppActive } from "@/lib/appVisibility";
import { useSseAwareInterval } from "@/lib/useStateDeltaSync";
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
import { compareSemver } from "@/lib/semver";
import { emitIsland } from "@/components/motion/DynamicIsland";
import { MachinedToggle } from "@/components/motion/MachinedToggle";

type SettingsSheetKey =
  | "server"
  | "credentials"
  | "alerts"
  | "diagnostics"
  | "sessions"
  | "plugins"
  | null;

export function SettingsPage() {
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const native = isNativeApp();
  const appActive = useAppActive();
  const [activeSheet, setActiveSheet] = useState<SettingsSheetKey>(null);

  // Server URL editor & latency test
  const [serverUrl, setServerUrl] = useState(() => getStoredApiBase());
  const [savingServer, setSavingServer] = useState(false);
  const [pingResult, setPingResult] = useState<ServerPingResult | null>(null);
  const [pinging, setPinging] = useState(false);

  // Native diagnostics, security & updater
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
  const [manualCheckingUpdate, setManualCheckingUpdate] = useState(false);
  const [autoCheckUpdate, setAutoCheckUpdate] = useState(true);
  const [updateStatusText, setUpdateStatusText] = useState<string>("");
  const [downloadProgress, setDownloadProgress] = useState<ApkDownloadProgress | null>(null);
  const latestAssetSizeRef = useRef<number>(0);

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
      const effectiveTotal = p.totalBytes > 0 ? p.totalBytes : latestAssetSizeRef.current;
      let effectivePercent = 0;
      if (p.stage === "verifying" || p.stage === "installing") {
        effectivePercent = 100;
      } else if (p.stage === "downloading") {
        if (p.percent > 0) {
          effectivePercent = Math.min(100, p.percent);
        } else if (effectiveTotal > 0 && p.downloadedBytes > 0) {
          effectivePercent = Math.min(99, Math.round((p.downloadedBytes / effectiveTotal) * 100));
        }
      }
      setDownloadProgress({
        ...p,
        totalBytes: effectiveTotal,
        percent: effectivePercent,
      });
      if (p.stage === "downloading") {
        const dl = (p.downloadedBytes / (1024 * 1024)).toFixed(1);
        const tot = effectiveTotal > 0 ? (effectiveTotal / (1024 * 1024)).toFixed(1) : "?";
        if (effectiveTotal > 0 && p.downloadedBytes > 0) {
          setUpdateStatusText(`正在下载 ${dl} / ${tot} MiB · ${effectivePercent}%`);
        } else if (p.downloadedBytes > 0) {
          setUpdateStatusText(`正在下载 ${dl} MiB...`);
        } else {
          setUpdateStatusText(p.message || "正在连接下载源...");
        }
      } else if (p.stage === "verifying") {
        setUpdateStatusText(p.message || "正在校验安装包 SHA-256...");
      } else if (p.stage === "installing") {
        setUpdateStatusText(p.message || "系统安装程序已启动。");
      } else if (p.stage === "error") {
        setUpdateStatusText(p.message ? `更新失败：${p.message}` : "下载或校验失败");
      }
    });
  }, [native]);

  const healthInterval = useSseAwareInterval({
    fallbackMs: 10_000,
    connectedMs: 60_000,
  });

  const { data: health } = useQuery({
    queryKey: ["health"],
    queryFn: api.checkHealth,
    refetchInterval: healthInterval,
    retry: false,
  });

  const { data: appUpdateInfo, isFetching: checkingUpdate } = useQuery({
    queryKey: ["appUpdate"],
    queryFn: () => api.checkAppUpdate(false),
    staleTime: 5 * 60_000,
    enabled: autoCheckUpdate,
    retry: false,
  });

  useEffect(() => {
    latestAssetSizeRef.current = appUpdateInfo?.asset_size_bytes || 0;
  }, [appUpdateInfo?.asset_size_bytes]);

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
    if (manualCheckingUpdate || updatingApk) return;
    setManualCheckingUpdate(true);
    setUpdateStatusText("正在检查更新...");
    setDownloadProgress(null);
    try {
      const fresh = await api.checkAppUpdate(true);
      queryClient.setQueryData(["appUpdate"], fresh);
      const hasNew = Boolean(fresh.version && compareSemver(fresh.version, localVersion) > 0);
      if (hasNew) {
        const sizeLabel =
          fresh.asset_size_bytes > 0
            ? ` · ${(fresh.asset_size_bytes / (1024 * 1024)).toFixed(1)} MiB`
            : "";
        setUpdateStatusText(`发现新版本 v${fresh.version}${sizeLabel}`);
        emitIsland({ message: `发现新版本 v${fresh.version}`, tone: "success" });
      } else {
        setUpdateStatusText(`当前已是最新版本 v${localVersion}`);
        emitIsland({ message: "当前已是最新版本", tone: "info" });
      }
    } catch (err: any) {
      setUpdateStatusText(err?.message ? `检查失败：${err.message}` : "检查更新失败");
      emitIsland({ message: `检查更新失败: ${err?.message || "网络异常"}`, tone: "error" });
    } finally {
      setManualCheckingUpdate(false);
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
      setDownloadProgress({
        stage: "downloading",
        downloadedBytes: 0,
        totalBytes: appUpdateInfo?.asset_size_bytes || 0,
        percent: 0,
        message: "正在连接下载源...",
      });
      setUpdateStatusText("正在启动应用内下载...");
      try {
        const res = await downloadAndInstallApk({
          apkUrl: targetUrl,
          expectedSha256: appUpdateInfo?.sha256 || undefined,
          authToken: isProxy ? getStoredAuthToken() || undefined : undefined,
          expectedSizeBytes: appUpdateInfo?.asset_size_bytes || undefined,
        });
        if (res.started) {
          setUpdateStatusText("系统安装程序已启动。");
          emitIsland({ message: "系统安装程序已启动", tone: "success" });
        } else if (res.needsInstallPermission) {
          setDownloadProgress(null);
          setUpdateStatusText("请先在系统设置中允许安装未知来源应用，然后再次点击下载并安装。");
          emitIsland({
            message: "请先允许安装未知来源应用后重试",
            tone: "warning",
            durationMs: 3200,
          });
        } else {
          const errText = res.error || "下载更新失败";
          setDownloadProgress((prev) =>
            prev?.stage === "error"
              ? prev
              : {
                  stage: "error",
                  downloadedBytes: 0,
                  totalBytes: 0,
                  percent: 0,
                  message: errText,
                }
          );
          setUpdateStatusText(`更新失败：${errText}`);
          emitIsland({
            message: `${errText}，可点击打开发布页面手动下载`,
            tone: "warning",
            durationMs: 3600,
          });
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
  const lastSynced = getLastSyncedAt();
  const deviceId = getOrCreateDeviceId();

  const localVersion = appInfo?.versionName || WEB_APP_VERSION;
  const deviceAbi = appInfo?.abi || "arm64-v8a";
  const latestAppVersion =
    appUpdateInfo?.version ||
    health?.latest_app_version ||
    health?.data?.latest_app_version ||
    "";
  const minAppVersion =
    appUpdateInfo?.min_app_version ||
    health?.min_app_version ||
    health?.data?.min_app_version ||
    "";
  const releaseUrl =
    appUpdateInfo?.release_url ||
    health?.release_url ||
    health?.data?.release_url ||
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
  const isCheckingUpdate = checkingUpdate || manualCheckingUpdate;
  const canDownloadAction = Boolean(releaseUrl || canInAppDownload);
  const showDownloadAction = hasUpdate && canDownloadAction;
  const showProgressBar = Boolean(
    updatingApk ||
      (downloadProgress &&
        (downloadProgress.stage === "downloading" || downloadProgress.stage === "verifying"))
  );
  const hasDeterminateProgress = Boolean(
    downloadProgress &&
      (downloadProgress.totalBytes > 0 ||
        downloadProgress.stage === "verifying" ||
        downloadProgress.stage === "installing")
  );
  const isUpdateError = Boolean(
    downloadProgress?.stage === "error" ||
      updateStatusText.startsWith("检查失败") ||
      updateStatusText.startsWith("更新失败")
  );
  const versionSubtitle = isCheckingUpdate
    ? "正在检查更新..."
    : updateStatusText
    ? updateStatusText
    : hasUpdate
    ? `发现新版本 v${latestAppVersion}${assetSizeMiB ? ` · ${assetSizeMiB}` : ""}`
    : `当前已是最新版本 v${localVersion}`;

  const alertsBadge = native ? (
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
          : "待白名单"
        : "已停止"}
    </span>
  ) : (
    <span className="text-[10px] text-gray-400">规则配置</span>
  );

  return (
    <div className="space-y-4 max-w-3xl mx-auto">
      {/* Group 1: Connection & Account */}
      <SettingsGroup title="连接与账户">
        <SettingsRow
          icon={<Server className="w-4 h-4" />}
          title="服务器连接"
          subtitle={serverUrl || "Web 同域默认连接"}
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
          onClick={() => setActiveSheet("server")}
        />
        <SettingsRow
          icon={<KeyRound className="w-4 h-4" />}
          title="交易所凭证与密码"
          subtitle="OKX 只读 / 币安合约 / 管理员密码"
          onClick={() => setActiveSheet("credentials")}
        />
      </SettingsGroup>

      {/* Group 2: Alerts & Security */}
      <SettingsGroup title="通知与安全">
        <SettingsRow
          icon={<Bell className="w-4 h-4" />}
          title="提醒与免打扰"
          subtitle="后台守护、静音分类与夜间免打扰"
          badge={alertsBadge}
          onClick={() => setActiveSheet("alerts")}
        />
        <SettingsToggleRow
          icon={<Fingerprint className="w-4 h-4" />}
          title="生物识别应用锁"
          subtitle={!native ? "仅 Android App" : !securityPrefs.biometricAvailable ? "当前设备不可用" : "启动与敏感操作验证"}
          checked={securityPrefs.biometricEnabled}
          disabled={!native || !securityPrefs.biometricAvailable}
          onChange={() => void handleToggleBiometric()}
          ariaLabel="切换生物识别应用锁"
        />
        <SettingsToggleRow
          icon={<EyeOff className="w-4 h-4" />}
          title="隐私防截屏保护"
          subtitle={!native ? "仅 Android App" : "防止截屏与多任务预览泄露"}
          checked={securityPrefs.privacyScreenEnabled}
          disabled={!native}
          onChange={() => void handleTogglePrivacy()}
          ariaLabel="切换隐私防截屏保护"
        />
        <SettingsRow
          icon={<Smartphone className="w-4 h-4" />}
          title="已登录设备"
          subtitle="查看活跃会话与远程下线"
          onClick={() => setActiveSheet("sessions")}
        />
      </SettingsGroup>

      {/* Group 3: System & Extensions */}
      <SettingsGroup title="系统与运维">
        <SettingsRow
          icon={<Database className="w-4 h-4" />}
          title="系统诊断与 R2 备份"
          subtitle="运行状态、云端快照与本机日志导出"
          badge={
            capabilities?.r2_enabled !== undefined ? (
              <span className="text-[10px] font-mono text-gray-400">
                {capabilities.r2_enabled ? "R2 已启" : "R2 未启"}
              </span>
            ) : undefined
          }
          onClick={() => setActiveSheet("diagnostics")}
        />
        <SettingsRow
          icon={<Puzzle className="w-4 h-4" />}
          title="扩展模块"
          subtitle="外部信号、市场哨兵与多通道执行"
          onClick={() => setActiveSheet("plugins")}
        />
      </SettingsGroup>

      {/* Version & Update Direct Compact Card */}
      <section className="bg-surface rounded-2xl border border-surface-border shadow-sm overflow-hidden">
        <div className="px-4 py-3 flex items-center justify-between gap-2.5 border-b border-surface-border">
          <div className="flex items-center gap-2 min-w-0">
            <Info className="w-4 h-4 text-gray-700 dark:text-gray-300 shrink-0" />
            <h2 className="text-sm font-bold text-gray-900 dark:text-white truncate">
              版本与更新
            </h2>
          </div>
          {forceUpdate ? (
            <span className="px-2 py-0.5 rounded-full bg-[#fef1f2] text-[#e11d48] border border-[#fed4d8] text-[10px] font-bold shrink-0">
              需要更新
            </span>
          ) : hasUpdate ? (
            <span className="px-2 py-0.5 rounded-full bg-amber-50 text-amber-700 border border-amber-200 dark:bg-amber-500/15 dark:text-amber-300 dark:border-amber-500/30 text-[10px] font-bold shrink-0">
              v{latestAppVersion} 可更新
            </span>
          ) : (
            <span className="text-[10px] font-mono text-gray-400 shrink-0">
              v{localVersion} · 最新
            </span>
          )}
        </div>

        <div className="px-4 pb-4 pt-3.5 space-y-3">
          <div className="flex items-center justify-between gap-3">
            <div className="min-w-0">
              <div className="text-xs font-bold text-gray-900 dark:text-white">自动检查更新</div>
            </div>
            <MachinedToggle
              size="sm"
              checked={autoCheckUpdate}
              onChange={() => void handleToggleAutoCheckUpdate()}
              ariaLabel="切换启动时自动检查更新"
            />
          </div>

          <div className="rounded-xl bg-surface-subtle border border-surface-border px-3.5 py-3 space-y-2.5">
            <div className="flex items-center justify-between gap-3">
              <div className="min-w-0 flex-1 space-y-1">
                <div className="inline-flex items-center gap-1.5 font-mono font-bold text-xs text-gray-900 dark:text-white min-w-0 max-w-full">
                  <Package className="w-4 h-4 text-amber-600 dark:text-amber-400 shrink-0" />
                  <span className="truncate">
                    v{hasUpdate ? latestAppVersion : localVersion} • {deviceAbi}
                  </span>
                </div>
                <div
                  className={`text-[11px] leading-snug ${
                    isUpdateError
                      ? "text-[#e11d48] dark:text-[#f6465d]"
                      : "text-gray-500 dark:text-gray-400"
                  }`}
                >
                  {versionSubtitle}
                </div>
              </div>

              {showDownloadAction ? (
                <button
                  type="button"
                  disabled={updatingApk}
                  onClick={() => void handleAppUpdate(releaseUrl)}
                  className="inline-flex items-center gap-1.5 px-3 py-2 rounded-xl bg-gray-900 hover:bg-neutral-800 dark:bg-white dark:hover:bg-gray-200 text-white dark:text-black text-xs font-semibold shadow-2xs transition-all disabled:opacity-60 shrink-0"
                >
                  <Download className={`w-3.5 h-3.5 ${updatingApk ? "animate-bounce" : ""}`} />
                  <span>
                    {updatingApk
                      ? downloadProgress?.stage === "verifying"
                        ? "校验中..."
                        : "下载中..."
                      : canInAppDownload
                      ? "下载安装"
                      : "下载更新"}
                  </span>
                </button>
              ) : (
                <button
                  type="button"
                  disabled={isCheckingUpdate || updatingApk}
                  onClick={() => void handleManualCheckUpdate()}
                  className="inline-flex items-center gap-1.5 px-3 py-2 rounded-xl border border-surface-border bg-surface hover:bg-surface-hover text-xs font-semibold text-gray-900 dark:text-gray-100 shadow-2xs transition-all disabled:opacity-50 shrink-0"
                >
                  <RefreshCw className={`w-3.5 h-3.5 ${isCheckingUpdate ? "animate-spin" : ""}`} />
                  <span>{isCheckingUpdate ? "检查中..." : "立即检查"}</span>
                </button>
              )}
            </div>

            {showProgressBar && (
              <div className="w-full h-1.5 rounded-full bg-surface-border/90 overflow-hidden">
                {hasDeterminateProgress ? (
                  <div
                    className="h-full rounded-full bg-gray-900 dark:bg-white transition-[width] duration-150 ease-out"
                    style={{
                      width: `${Math.min(100, Math.max(0, downloadProgress?.percent ?? 0))}%`,
                    }}
                  />
                ) : (
                  <div className="h-full w-2/5 rounded-full bg-gray-900 dark:bg-white animate-progress-indeterminate" />
                )}
              </div>
            )}

            {downloadProgress?.stage === "error" && releaseUrl && (
              <button
                type="button"
                onClick={() => void openExternalUrl(releaseUrl)}
                className="inline-flex items-center gap-1 text-[11px] font-medium text-gray-600 dark:text-gray-300 hover:text-gray-900 dark:hover:text-white underline underline-offset-2"
              >
                <ExternalLink className="w-3 h-3" />
                <span>打开发布页面手动下载</span>
              </button>
            )}
          </div>

          <div className="grid grid-cols-2 gap-2.5 pt-0.5 text-[11px]">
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
        </div>
      </section>

      {/* Logout */}
      <button
        type="button"
        onClick={() => void handleLogout()}
        className="w-full py-3 rounded-2xl border border-[#fed4d8] dark:border-[#f6465d]/35 bg-[#fef1f2] dark:bg-[#f6465d]/12 hover:bg-[#fee2e5] dark:hover:bg-[#f6465d]/20 text-[#e11d48] dark:text-[#f6465d] text-sm font-bold inline-flex items-center justify-center gap-2 transition-colors shadow-xs"
      >
        <LogOut className="w-4 h-4" />
        <span>退出当前账号</span>
      </button>

      {/* Dedicated Settings Sheets */}
      <ServerConnectionSheet
        open={activeSheet === "server"}
        onClose={() => setActiveSheet(null)}
        serverUrl={serverUrl}
        onServerUrlChange={setServerUrl}
        savingServer={savingServer}
        pinging={pinging}
        pingResult={pingResult}
        capabilities={capabilities}
        onPing={() => void handlePingServer()}
        onSave={() => void handleSaveServerUrl()}
      />

      <CredentialsSheet
        open={activeSheet === "credentials"}
        onClose={() => setActiveSheet(null)}
      />

      <AlertsConfigSheet
        open={activeSheet === "alerts"}
        onClose={() => setActiveSheet(null)}
        native={native}
        alertsEnabled={alertsEnabled}
        alertStatus={alertStatus}
        onToggleNativeAlerts={() => void handleToggleNativeAlerts()}
        onOpenBatterySettings={(mode) => void handleOpenBatterySettings(mode)}
      />

      <DiagnosticsSheet
        open={activeSheet === "diagnostics"}
        onClose={() => setActiveSheet(null)}
        native={native}
        diagSummary={diagSummary}
        exportingDiag={exportingDiag}
        onExportDiagnostics={() => void handleExportDiagnostics()}
      />

      <SessionsSheet
        open={activeSheet === "sessions"}
        onClose={() => setActiveSheet(null)}
      />

      <PluginsSheet
        open={activeSheet === "plugins"}
        onClose={() => setActiveSheet(null)}
      />
    </div>
  );
}
