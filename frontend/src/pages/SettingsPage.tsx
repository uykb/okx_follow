import { useCallback, useEffect, useRef, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  Bell,
  Database,
  Download,
  ExternalLink,
  EyeOff,
  Fingerprint,
  Info,
  KeyRound,
  Package,
  PauseCircle,
  Puzzle,
  RefreshCw,
  Server,
  Smartphone,
  Users,
  Wifi,
} from "lucide-react";
import { api, buildApiUrl } from "@/lib/api";
import { isOwnerUser } from "@/lib/role";
import { AuthMeResponse } from "@/types";
import {
  SettingsGroup,
  SettingsIconToggleItem,
  SettingsRow,
  SettingsSplitRow,
} from "@/components/settings/SettingsList";
import {
  ServerConnectionSheet,
  ServerPingResult,
} from "@/components/settings/ServerConnectionSheet";
import { CredentialsSheet } from "@/components/settings/CredentialsSheet";
import { AlertsConfigSheet } from "@/components/settings/AlertsConfigSheet";
import { DiagnosticsSheet } from "@/components/settings/DiagnosticsSheet";
import { MyDevicesSheet } from "@/components/settings/MyDevicesSheet";
import { MembersSheet } from "@/components/settings/MembersSheet";
import { PluginsSheet } from "@/components/settings/PluginsSheet";
import { useAppActive } from "@/lib/appVisibility";
import { useSseAwareInterval } from "@/lib/useStateDeltaSync";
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
  getNativePlatform,
  getSecurityPrefs,
  getStoredApiBase,
  getStoredAuthToken,
  isNativeApp,
  normalizeApiBase,
  onApkDownloadProgress,
  openBatterySettings,
  openExternalUrl,
  openTrollStoreInstall,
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
import { compareSemver } from "@/lib/semver";
import { emitIsland } from "@/components/motion/DynamicIsland";
import { MachinedToggle } from "@/components/motion/MachinedToggle";

type SettingsSheetKey =
  | "server"
  | "credentials"
  | "alerts"
  | "diagnostics"
  | "device"
  | "plugins"
  | "members"
  | null;

export function SettingsPage() {
  const queryClient = useQueryClient();
  const native = isNativeApp();
  const isIos = getNativePlatform() === "ios";
  const appActive = useAppActive();
  const [activeSheet, setActiveSheet] = useState<SettingsSheetKey>(null);
  const [togglingGlobalPause, setTogglingGlobalPause] = useState(false);

  const { data: meData } = useQuery<AuthMeResponse>({
    queryKey: ["auth", "me"],
    queryFn: api.checkAuth,
    staleTime: 60_000,
  });
  const isOwner = isOwnerUser(meData);
  const globalPaused = Boolean(meData?.global_pause?.paused);

  useEffect(() => {
    window.scrollTo(0, 0);
  }, []);

  const handleToggleGlobalPause = async () => {
    setTogglingGlobalPause(true);
    try {
      const next = !globalPaused;
      await api.setGlobalPause(next);
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["auth", "me"] }),
        queryClient.invalidateQueries({ queryKey: ["copytradeStatus"] }),
      ]);
      emitIsland({
        message: next ? "已开启全站暂停新开仓（平仓不受影响）" : "已解除全站暂停新开仓",
        tone: next ? "warning" : "success",
      });
    } catch (err: any) {
      emitIsland({ message: err?.message || "操作失败", tone: "error" });
    } finally {
      setTogglingGlobalPause(false);
    }
  };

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

  const localVersion = appInfo?.versionName || WEB_APP_VERSION;
  const healthLatestVersion =
    health?.latest_app_version || health?.data?.latest_app_version || "";
  const healthHasNewer = Boolean(
    healthLatestVersion && compareSemver(healthLatestVersion, localVersion) > 0
  );

  const { data: appUpdateInfo, isFetching: checkingUpdate } = useQuery({
    queryKey: ["appUpdate"],
    queryFn: () => api.checkAppUpdate(false),
    staleTime: 5 * 60_000,
    enabled: autoCheckUpdate || healthHasNewer,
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
    let info = appUpdateInfo;
    if (native && isIos) {
      if (!info?.ipa_url) {
        setManualCheckingUpdate(true);
        setUpdateStatusText("正在获取 iOS 安装包信息...");
        try {
          const fresh = await api.checkAppUpdate(true);
          queryClient.setQueryData(["appUpdate"], fresh);
          info = fresh;
        } catch {
          // handled below
        } finally {
          setManualCheckingUpdate(false);
        }
      }
      if (!info?.ipa_url) {
        const msg = "未获取到 iOS .ipa 更新包（CI 可能仍在构建中），请稍后再试";
        setUpdateStatusText(msg);
        emitIsland({ message: msg, tone: "error", durationMs: 3200 });
        return;
      }
      const opened = await openTrollStoreInstall(info.ipa_url);
      if (opened) {
        setUpdateStatusText("已呼起巨魔 (TrollStore) 安装更新包。");
        emitIsland({ message: "已呼起巨魔安装更新", tone: "success" });
      } else {
        const msg = "无法呼起巨魔 (TrollStore)，请确认已安装巨魔并开启 URL Scheme";
        setUpdateStatusText(msg);
        emitIsland({ message: msg, tone: "error", durationMs: 3500 });
      }
      return;
    }
    if (native) {
      const hasDirectMeta = Boolean(
        info?.proxy_download_path || (info?.apk_url && /\.apk(\?.*)?$/i.test(info.apk_url))
      );
      if (!hasDirectMeta) {
        setUpdatingApk(true);
        setUpdateStatusText("正在获取安装包信息...");
        try {
          const fresh = await api.checkAppUpdate(true);
          queryClient.setQueryData(["appUpdate"], fresh);
          info = fresh;
        } catch {
          // handled below by missing APK error state
        }
      }

      const isProxy = Boolean(info?.proxy_download_path);
      const targetUrl = isProxy
        ? buildApiUrl(info!.proxy_download_path!)
        : info?.apk_url || "";
      const isDirectApk = isProxy || /\.apk(\?.*)?$/i.test(targetUrl.trim());

      if (!isDirectApk || !targetUrl) {
        setUpdatingApk(false);
        setDownloadProgress({
          stage: "error",
          downloadedBytes: 0,
          totalBytes: 0,
          percent: 0,
          message: "暂未找到可直连下载的 APK 安装包",
        });
        setUpdateStatusText("更新失败：安装包可能仍在构建中，请稍后重试或点击下方手动下载");
        emitIsland({
          message: "暂未找到直连安装包，可稍后重试或手动下载",
          tone: "warning",
          durationMs: 3600,
        });
        return;
      }

      setUpdatingApk(true);
      setDownloadProgress({
        stage: "downloading",
        downloadedBytes: 0,
        totalBytes: info?.asset_size_bytes || 0,
        percent: 0,
        message: "正在连接下载源...",
      });
      setUpdateStatusText("正在启动应用内下载...");
      try {
        const res = await downloadAndInstallApk({
          apkUrl: targetUrl,
          expectedSha256: info?.sha256 || undefined,
          authToken: isProxy ? getStoredAuthToken() || undefined : undefined,
          expectedSizeBytes: info?.asset_size_bytes || undefined,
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
    void openExternalUrl(info?.apk_url || releaseUrl);
  };

  const capabilities = health?.data?.capabilities;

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
  const effectiveSizeBytes = isIos
    ? appUpdateInfo?.ipa_size_bytes || appUpdateInfo?.asset_size_bytes || 0
    : appUpdateInfo?.asset_size_bytes || 0;
  const canInAppDownload = Boolean(
    native &&
      (isIos
        ? Boolean(appUpdateInfo?.ipa_url)
        : appUpdateInfo?.proxy_download_path ||
          (appUpdateInfo?.apk_url && /\.apk(\?.*)?$/i.test(appUpdateInfo.apk_url)))
  );
  const assetSizeMiB =
    effectiveSizeBytes > 0
      ? `${(effectiveSizeBytes / (1024 * 1024)).toFixed(1)} MiB`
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
    : null;

  const alertsBadge = native ? (
    <span
      className={`px-2 py-0.5 rounded-full text-[10px] font-semibold ${
        alertStatus?.running
          ? isIos || alertStatus.ignoringBatteryOptimizations
            ? "bg-[#eafaf3] text-[#008a52] dark:bg-[#00c076]/15 dark:text-[#00c076]"
            : "bg-amber-50 text-amber-700 dark:bg-amber-500/15 dark:text-amber-300"
          : "bg-surface-subtle text-gray-500 dark:text-gray-400"
      }`}
    >
      {alertStatus?.running
        ? isIos || alertStatus.ignoringBatteryOptimizations
          ? "运行中"
          : "待白名单"
        : "已停止"}
    </span>
  ) : undefined;

  return (
    <div className="space-y-4 max-w-3xl mx-auto motion-settings-enter">
      {/* Group 1: Connection & Account */}
      <SettingsGroup title="连接与账户">
        <SettingsRow
          icon={<Server className="w-4 h-4" />}
          title="服务器连接"
          subtitle={serverUrl || undefined}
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
          title="交易所凭证"
          onClick={() => setActiveSheet("credentials")}
        />
      </SettingsGroup>

      {/* Group 2: Alerts & Security */}
      <SettingsGroup title="通知与安全">
        <SettingsRow
          icon={<Bell className="w-4 h-4" />}
          title="提醒与免打扰"
          badge={alertsBadge}
          onClick={() => setActiveSheet("alerts")}
        />
        {isIos ? (
          <SettingsIconToggleItem
            icon={<Fingerprint className="w-4 h-4" />}
            title="生物识别应用锁"
            subtitle={!securityPrefs.biometricAvailable ? "不可用" : undefined}
            checked={securityPrefs.biometricEnabled}
            disabled={!securityPrefs.biometricAvailable}
            onChange={() => void handleToggleBiometric()}
            ariaLabel="切换生物识别应用锁"
          />
        ) : (
          <SettingsSplitRow>
            <SettingsIconToggleItem
              icon={<Fingerprint className="w-4 h-4" />}
              title="生物识别应用锁"
              subtitle={!native ? "仅 Android" : !securityPrefs.biometricAvailable ? "不可用" : undefined}
              checked={securityPrefs.biometricEnabled}
              disabled={!native || !securityPrefs.biometricAvailable}
              onChange={() => void handleToggleBiometric()}
              ariaLabel="切换生物识别应用锁"
            />
            <SettingsIconToggleItem
              icon={<EyeOff className="w-4 h-4" />}
              title="隐私防截屏保护"
              subtitle={!native ? "仅 Android" : undefined}
              checked={securityPrefs.privacyScreenEnabled}
              disabled={!native}
              onChange={() => void handleTogglePrivacy()}
              ariaLabel="切换隐私防截屏保护"
            />
          </SettingsSplitRow>
        )}
        <SettingsRow
          icon={<Smartphone className="w-4 h-4" />}
          title="我的设备与登出"
          onClick={() => setActiveSheet("device")}
        />
      </SettingsGroup>

      {/* Group 3: Extensions */}
      <SettingsGroup title="扩展">
        <SettingsRow
          icon={<Puzzle className="w-4 h-4" />}
          title="扩展模块"
          onClick={() => setActiveSheet("plugins")}
        />
      </SettingsGroup>

      {/* Group 4: Owner-only Instance Administration */}
      {isOwner && (
        <SettingsGroup title="实例管理">
          <div className="px-4 py-3 flex items-center justify-between gap-3">
            <div className="flex items-center gap-3 min-w-0">
              <div className="w-8 h-8 rounded-xl bg-surface-subtle border border-surface-border flex items-center justify-center text-gray-700 dark:text-gray-300 shrink-0">
                <PauseCircle className="w-4 h-4" />
              </div>
              <div className="min-w-0">
                <div className="text-sm font-semibold text-gray-900 dark:text-white truncate">
                  全站暂停新开仓
                </div>
                <div className="text-[11px] text-gray-500 dark:text-gray-400 truncate">
                  {globalPaused ? "已开启 · 仅允许减仓与平仓" : "未开启"}
                </div>
              </div>
            </div>
            <MachinedToggle
              size="sm"
              checked={globalPaused}
              disabled={togglingGlobalPause}
              onChange={() => void handleToggleGlobalPause()}
              ariaLabel="切换全站暂停新开仓"
            />
          </div>
          <SettingsRow
            icon={<Users className="w-4 h-4" />}
            title="成员与配额管理"
            onClick={() => setActiveSheet("members")}
          />
          <SettingsRow
            icon={<Database className="w-4 h-4" />}
            title="系统诊断与 R2 备份"
            badge={
              capabilities?.r2_enabled !== undefined ? (
                <span className="text-[10px] font-mono text-gray-400">
                  {capabilities.r2_enabled ? "R2 已启" : "R2 未启"}
                </span>
              ) : undefined
            }
            onClick={() => setActiveSheet("diagnostics")}
          />
        </SettingsGroup>
      )}

      {/* Version & Update Direct Compact Card */}
      <section className="bg-surface rounded-2xl border border-surface-border shadow-sm overflow-hidden">
        <div className="px-4 py-3 flex items-center justify-between gap-2.5 border-b border-surface-border">
          <div className="flex items-center gap-2 min-w-0">
            <Info className="w-4 h-4 text-gray-700 dark:text-gray-300 shrink-0" />
            <h2 className="text-sm font-bold text-gray-900 dark:text-white truncate">
              版本与更新
            </h2>
          </div>
          <div className="flex items-center gap-2 shrink-0">
            {forceUpdate ? (
              <span className="px-2 py-0.5 rounded-full bg-[#fef1f2] text-[#e11d48] border border-[#fed4d8] text-[10px] font-bold shrink-0">
                需要更新
              </span>
            ) : hasUpdate ? (
              <span className="px-2 py-0.5 rounded-full bg-amber-50 text-amber-700 border border-amber-200 dark:bg-amber-500/15 dark:text-amber-300 dark:border-amber-500/30 text-[10px] font-bold shrink-0">
                v{latestAppVersion} 可更新
              </span>
            ) : null}
            <MachinedToggle
              size="sm"
              checked={autoCheckUpdate}
              onChange={() => void handleToggleAutoCheckUpdate()}
              ariaLabel="切换启动时自动检查更新"
            />
          </div>
        </div>

        <div className="p-3.5 sm:p-4">
          <div className="rounded-xl bg-surface-subtle border border-surface-border px-3.5 py-3 space-y-2.5">
            <div className="flex items-center justify-between gap-3">
              <div className="min-w-0 flex-1 space-y-1">
                <div className="inline-flex items-center gap-1.5 font-mono font-bold text-xs text-gray-900 dark:text-white min-w-0 max-w-full">
                  <Package className="w-4 h-4 text-amber-600 dark:text-amber-400 shrink-0" />
                  <span className="truncate">
                    v{hasUpdate ? latestAppVersion : localVersion} • {deviceAbi}
                  </span>
                </div>
                {versionSubtitle && (
                  <div
                    className={`text-[11px] leading-snug ${
                      isUpdateError
                        ? "text-[#e11d48] dark:text-[#f6465d]"
                        : "text-gray-500 dark:text-gray-400"
                    }`}
                  >
                    {versionSubtitle}
                  </div>
                )}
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
                      : native || canInAppDownload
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
        </div>
      </section>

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
        isOwner={isOwner}
        alertsEnabled={alertsEnabled}
        alertStatus={alertStatus}
        onToggleNativeAlerts={() => void handleToggleNativeAlerts()}
        onOpenBatterySettings={(mode) => void handleOpenBatterySettings(mode)}
      />

      {isOwner && (
        <DiagnosticsSheet
          open={activeSheet === "diagnostics"}
          onClose={() => setActiveSheet(null)}
          native={native}
          diagSummary={diagSummary}
          exportingDiag={exportingDiag}
          onExportDiagnostics={() => void handleExportDiagnostics()}
        />
      )}

      <MyDevicesSheet
        open={activeSheet === "device"}
        onClose={() => setActiveSheet(null)}
      />

      {isOwner && (
        <MembersSheet
          open={activeSheet === "members"}
          onClose={() => setActiveSheet(null)}
        />
      )}

      <PluginsSheet
        open={activeSheet === "plugins"}
        onClose={() => setActiveSheet(null)}
        isOwner={isOwner}
      />
    </div>
  );
}
