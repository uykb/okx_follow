import { useCallback, useEffect, useState } from "react";
import { useNavigate } from "react-router-dom";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  Activity,
  BatteryWarning,
  Bell,
  CheckCircle2,
  EyeOff,
  Fingerprint,
  Info,
  LogOut,
  Moon,
  RefreshCw,
  Send,
  Server,
  Shield,
  Smartphone,
  Sun,
  Trash2,
  Wifi,
  XCircle,
} from "lucide-react";
import { api } from "@/lib/api";
import { formatGMT8DateTime } from "@/lib/date";
import {
  AlertServiceStatus,
  AppInfo,
  authenticateBiometric,
  getAlertServiceStatus,
  getAppInfo,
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
import { useTheme } from "@/lib/theme";
import { BottomSheet } from "@/components/BottomSheet";
import { emitIsland } from "@/components/motion/DynamicIsland";
import { MachinedToggle } from "@/components/motion/MachinedToggle";

export function SettingsPage() {
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const { theme, toggleTheme } = useTheme();
  const native = isNativeApp();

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
  const [confirmLogoutOthers, setConfirmLogoutOthers] = useState(false);

  const loadNativeState = useCallback(async () => {
    const [info] = await Promise.all([getAppInfo()]);
    setAppInfo(info);
    if (!native) return;
    const [enabled, status, sec] = await Promise.all([
      getNativeAlertsEnabled(),
      getAlertServiceStatus(),
      getSecurityPrefs(),
    ]);
    setAlertsEnabled(enabled);
    setAlertStatus(status);
    setSecurityPrefs(sec);
  }, [native]);

  useEffect(() => {
    void loadNativeState();
  }, [loadNativeState]);

  const { data: health } = useQuery({
    queryKey: ["health"],
    queryFn: api.checkHealth,
    refetchInterval: 10000,
    retry: false,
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

  const testTgMutation = useMutation({
    mutationFn: api.testTelegram,
    onSuccess: (res) => {
      emitIsland({ message: res.message || "已发送 Telegram 测试消息", tone: "success" });
    },
    onError: (err: Error) => {
      emitIsland({ message: `TG 测试失败: ${err.message}`, tone: "error", durationMs: 3200 });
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

  const handleOpenBatterySettings = async () => {
    const res = await openBatterySettings();
    if (!res.ok) {
      emitIsland({ message: "无法打开系统电池设置", tone: "warning" });
    }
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
      <section className="bg-surface rounded-2xl border border-surface-border shadow-sm p-4 sm:p-5 space-y-3.5">
        <div className="flex items-center justify-between gap-2">
          <div className="flex items-center gap-2">
            <Server className="w-4 h-4 text-gray-700 dark:text-gray-300" />
            <h2 className="text-sm font-bold text-gray-900 dark:text-white">服务器连接</h2>
          </div>
          {health?.status && (
            <span className="inline-flex items-center gap-1 px-2 py-0.5 rounded-full bg-[#eafaf3] text-[#008a52] dark:bg-[#00c076]/15 dark:text-[#00c076] text-[11px] font-mono font-semibold">
              <Wifi className="w-3 h-3" />
              <span>在线</span>
            </span>
          )}
        </div>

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
              { label: "Telegram 推送", ok: capabilities.telegram_configured },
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
      </section>

      {/* 2. Native Alert Service & Test Actions */}
      <section className="bg-surface rounded-2xl border border-surface-border shadow-sm p-4 sm:p-5 space-y-3.5">
        <div className="flex items-center justify-between gap-2">
          <div className="flex items-center gap-2">
            <Bell className="w-4 h-4 text-gray-700 dark:text-gray-300" />
            <h2 className="text-sm font-bold text-gray-900 dark:text-white">本机提醒服务</h2>
          </div>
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
            <div className="rounded-xl bg-surface-subtle border border-surface-border p-2.5 col-span-2 sm:col-span-2">
              <span className="text-[11px] text-gray-400 block">电池优化白名单</span>
              <div className="flex items-center justify-between gap-2 mt-0.5">
                <span
                  className={`font-semibold ${
                    alertStatus.ignoringBatteryOptimizations
                      ? "text-[#008a52] dark:text-[#00c076]"
                      : "text-amber-600 dark:text-amber-400"
                  }`}
                >
                  {alertStatus.ignoringBatteryOptimizations ? "已加入白名单" : "未忽略电池优化"}
                </span>
                <button
                  type="button"
                  onClick={() => void handleOpenBatterySettings()}
                  className="inline-flex items-center gap-1 text-[11px] font-semibold text-gray-700 dark:text-gray-200 underline underline-offset-2"
                >
                  <BatteryWarning className="w-3 h-3" />
                  <span>设置</span>
                </button>
              </div>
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
            className="inline-flex items-center gap-1.5 px-3 py-2 rounded-xl border border-surface-border bg-surface-subtle hover:bg-surface-hover text-xs font-semibold text-gray-800 dark:text-gray-100 transition-colors disabled:opacity-50"
          >
            <Bell className={`w-3.5 h-3.5 ${testAppAlertMutation.isPending ? "animate-pulse" : ""}`} />
            <span>{testAppAlertMutation.isPending ? "发送中..." : "测试本机提醒"}</span>
          </button>

          <button
            type="button"
            disabled={testTgMutation.isPending}
            onClick={() => testTgMutation.mutate()}
            className="inline-flex items-center gap-1.5 px-3 py-2 rounded-xl bg-black hover:bg-neutral-800 dark:bg-white dark:hover:bg-gray-200 text-white dark:text-black text-xs font-semibold transition-colors disabled:opacity-50"
          >
            <Send className={`w-3.5 h-3.5 ${testTgMutation.isPending ? "animate-pulse" : ""}`} />
            <span>{testTgMutation.isPending ? "发送中..." : "测试 TG"}</span>
          </button>
        </div>
      </section>

      {/* 3. Security & Privacy */}
      <section className="bg-surface rounded-2xl border border-surface-border shadow-sm p-4 sm:p-5 space-y-3">
        <div className="flex items-center gap-2">
          <Shield className="w-4 h-4 text-gray-700 dark:text-gray-300" />
          <h2 className="text-sm font-bold text-gray-900 dark:text-white">安全与隐私</h2>
        </div>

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
      </section>

      {/* 4. Logged-in Devices */}
      <section className="bg-surface rounded-2xl border border-surface-border shadow-sm p-4 sm:p-5 space-y-3">
        <div className="flex items-center justify-between gap-2">
          <div className="flex items-center gap-2">
            <Smartphone className="w-4 h-4 text-gray-700 dark:text-gray-300" />
            <h2 className="text-sm font-bold text-gray-900 dark:text-white">
              已登录设备 ({sessions.length})
            </h2>
          </div>
          {otherSessionsCount > 0 && (
            <button
              type="button"
              onClick={() => setConfirmLogoutOthers(true)}
              className="text-xs font-semibold text-[#e11d48] dark:text-[#f6465d] hover:underline"
            >
              下线其他设备
            </button>
          )}
        </div>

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
      </section>

      {/* 5. Appearance & Version Info */}
      <section className="bg-surface rounded-2xl border border-surface-border shadow-sm p-4 sm:p-5 space-y-3">
        <div className="flex items-center gap-2">
          <Info className="w-4 h-4 text-gray-700 dark:text-gray-300" />
          <h2 className="text-sm font-bold text-gray-900 dark:text-white">外观与版本</h2>
        </div>

        <div className="flex items-center justify-between py-2 border-b border-surface-border">
          <div className="flex items-center gap-2 text-xs font-semibold text-gray-900 dark:text-white">
            {theme === "dark" ? (
              <Moon className="w-4 h-4 text-indigo-400" />
            ) : (
              <Sun className="w-4 h-4 text-amber-500" />
            )}
            <span>{theme === "dark" ? "深色主题" : "浅色主题"}</span>
          </div>
          <button
            type="button"
            onClick={() => {
              toggleTheme();
              emitIsland({
                message: theme === "dark" ? "已切换浅色主题" : "已切换深色主题",
                tone: "info",
                durationMs: 1500,
              });
            }}
            className="px-3 py-1.5 rounded-lg border border-surface-border bg-surface-subtle hover:bg-surface-hover text-xs font-semibold text-gray-700 dark:text-gray-200 transition-colors"
          >
            切换为{theme === "dark" ? "浅色" : "深色"}
          </button>
        </div>

        <div className="grid grid-cols-2 gap-2.5 text-xs pt-1">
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
      </section>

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
