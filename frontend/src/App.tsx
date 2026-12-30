import { lazy, Suspense, useCallback, useEffect, useRef, useState } from "react";
import {
  BrowserRouter,
  HashRouter,
  Navigate,
  Outlet,
  Route,
  Routes,
  useLocation,
  useNavigate,
} from "react-router-dom";
import { QueryClientProvider, useQuery, useQueryClient } from "@tanstack/react-query";
import { App as CapApp } from "@capacitor/app";
import { AlertTriangle, Fingerprint, RefreshCw, ShieldCheck, WifiOff } from "lucide-react";
import { api, ApiError } from "@/lib/api";
import {
  canAccessMartin,
  shouldShowGlobalPauseBanner,
  shouldShowPairingBanner,
} from "@/lib/role";
import { handleBackStack } from "@/lib/backStack";
import {
  getHistoryIdx,
  isSettingsPath,
  rememberNonSettingsRoute,
  resolveSettingsExitAction,
  restoreReturnScrollY,
} from "@/lib/settingsNav";
import { useStateDeltaSync } from "@/lib/useStateDeltaSync";
import { formatGMT8Time } from "@/lib/date";
import {
  authenticateBiometric,
  consumePendingRoute,
  getAppInfo,
  getAutoCheckUpdateEnabled,
  getNativeAlertsEnabled,
  getSecurityPrefs,
  getStoredApiBase,
  getStoredAuthToken,
  isNativeApp,
  onNativeAuthExpired,
  onNativeDeepLink,
  setStoredAuthToken,
  startNativeAlertService,
  stopNativeAlertService,
  WEB_APP_VERSION,
} from "@/lib/native";
import { clearQueryCache, getLastSyncedAt } from "@/lib/queryCache";
import { queryClient } from "@/lib/queryClient";
import { compareSemver } from "@/lib/semver";
import { ThemeProvider } from "@/lib/theme";
import { ErrorBoundary } from "@/components/ErrorBoundary";
import { NavBar } from "@/components/NavBar";
import { PullToRefresh } from "@/components/PullToRefresh";
import { SignalsShell } from "@/components/SignalsShell";
import { DynamicIsland, emitIsland } from "@/components/motion/DynamicIsland";
import { LoginPage } from "@/pages/LoginPage";
import { DashboardPage } from "@/pages/DashboardPage";

const TradersPage = lazy(() =>
  import("@/pages/TradersPage").then((m) => ({ default: m.TradersPage }))
);
const PositionsPage = lazy(() =>
  import("@/pages/PositionsPage").then((m) => ({ default: m.PositionsPage }))
);
const CopyTradePage = lazy(() =>
  import("@/pages/CopyTradePage").then((m) => ({ default: m.CopyTradePage }))
);
const LogsPage = lazy(() =>
  import("@/pages/LogsPage").then((m) => ({ default: m.LogsPage }))
);
const AlertsPage = lazy(() =>
  import("@/pages/AlertsPage").then((m) => ({ default: m.AlertsPage }))
);
const SettingsPage = lazy(() =>
  import("@/pages/SettingsPage").then((m) => ({ default: m.SettingsPage }))
);
const MartinPage = lazy(() =>
  import("@/pages/MartinPage").then((m) => ({ default: m.MartinPage }))
);
const AnalyticsPage = lazy(() =>
  import("@/pages/AnalyticsPage").then((m) => ({ default: m.AnalyticsPage }))
);

function RouteLoadingFallback() {
  return (
    <div className="min-h-[40vh] flex items-center justify-center text-sm text-gray-500 dark:text-gray-400">
      页面加载中...
    </div>
  );
}

const BIOMETRIC_BG_THRESHOLD_MS = 60_000;

function isUnauthorizedError(err: unknown): boolean {
  return err instanceof ApiError && err.status === 401;
}

function normalizeDeepLinkRoute(raw: string): string | null {
  const trimmed = raw.trim();
  if (!trimmed) return null;
  if (trimmed.startsWith("/")) return trimmed;
  try {
    const u = new URL(trimmed);
    const path = u.hash?.startsWith("#/") ? u.hash.slice(1) : u.pathname;
    return path.startsWith("/") ? path : null;
  } catch {
    return null;
  }
}

function OfflineBanner({
  message,
  onRetry,
  isRetrying,
}: {
  message: string;
  onRetry: () => void;
  isRetrying: boolean;
}) {
  const lastSynced = getLastSyncedAt();
  return (
    <div className="mb-3 sm:mb-4 rounded-xl border border-amber-300/80 dark:border-amber-500/35 bg-amber-50/95 dark:bg-amber-500/12 px-3.5 py-2.5 flex items-center justify-between gap-3 text-xs text-amber-900 dark:text-amber-200 shadow-xs">
      <div className="flex items-center gap-2 min-w-0">
        <WifiOff className="w-4 h-4 shrink-0 text-amber-600 dark:text-amber-400" />
        <div className="min-w-0">
          <div className="font-semibold truncate">{message}</div>
          {lastSynced && (
            <div className="text-[11px] font-mono opacity-80">
              显示缓存 · 上次同步 {formatGMT8Time(lastSynced, "--:--:--")}
            </div>
          )}
        </div>
      </div>
      <button
        type="button"
        disabled={isRetrying}
        onClick={onRetry}
        className="inline-flex items-center gap-1 px-2.5 py-1.5 rounded-lg bg-amber-600 hover:bg-amber-700 text-white font-semibold shrink-0 transition-colors disabled:opacity-50"
      >
        <RefreshCw className={`w-3 h-3 ${isRetrying ? "animate-spin" : ""}`} />
        <span>重试</span>
      </button>
    </div>
  );
}

function AuthGuard() {
  const location = useLocation();
  const qc = useQueryClient();
  const hasToken = Boolean(getStoredAuthToken());
  const enrolledRef = useRef(false);
  const { data, error, isLoading, isError, isFetching, refetch } = useQuery({
    queryKey: ["auth", "me"],
    queryFn: api.checkAuth,
    retry: (failureCount, err) => {
      if (isUnauthorizedError(err)) return false;
      return failureCount < 1;
    },
    staleTime: 60_000,
    refetchOnReconnect: true,
  });

  useEffect(() => {
    if (!data?.authenticated || !data?.enrollment_required || enrolledRef.current) {
      return;
    }
    enrolledRef.current = true;
    api
      .enrollCurrentDevice()
      .then(() => {
        emitIsland({ message: "已自动升级为硬件密钥认证", tone: "success" });
        void qc.invalidateQueries({ queryKey: ["auth", "me"] });
      })
      .catch(() => {
        enrolledRef.current = false;
      });
  }, [data?.authenticated, data?.enrollment_required, qc]);

  if (isLoading) {
    // If we have a native token and cached data, keep UI responsive instead of blanking out
    if (hasToken && getLastSyncedAt()) {
      return (
        <>
          <OfflineBanner
            message="正在连接服务器并校验会话..."
            onRetry={() => void refetch()}
            isRetrying={isFetching}
          />
          <Outlet />
        </>
      );
    }
    return (
      <div className="min-h-[60vh] flex items-center justify-center text-sm text-gray-500 dark:text-gray-400">
        正在校验访问权限...
      </div>
    );
  }

  if (isError) {
    if (
      isUnauthorizedError(error) ||
      (error instanceof ApiError && error.code === 50301)
    ) {
      const from =
        location.pathname !== "/" ? `?from=${encodeURIComponent(location.pathname)}` : "";
      return <Navigate to={`/login${from}`} replace />;
    }

    // Network / timeout / 5xx waking error: do NOT kick valid users back to /login
    if (hasToken || !isNativeApp()) {
      const msg =
        error instanceof ApiError && error.status && error.status >= 500
          ? `后端服务唤醒中或异常 (HTTP ${error.status})`
          : error instanceof Error && error.message
          ? error.message
          : "暂时无法连接服务器";
      return (
        <>
          <OfflineBanner
            message={msg}
            onRetry={() => void refetch()}
            isRetrying={isFetching}
          />
          <Outlet />
        </>
      );
    }

    const from = location.pathname !== "/" ? `?from=${encodeURIComponent(location.pathname)}` : "";
    return <Navigate to={`/login${from}`} replace />;
  }

  if (!data?.authenticated) {
    const from = location.pathname !== "/" ? `?from=${encodeURIComponent(location.pathname)}` : "";
    return <Navigate to={`/login${from}`} replace />;
  }

  return (
    <>
      {shouldShowPairingBanner(data) && (
        <div className="mb-3 sm:mb-4 rounded-xl border border-amber-300/80 dark:border-amber-500/35 bg-amber-50/95 dark:bg-amber-500/12 px-3.5 py-2.5 flex items-center gap-2 text-xs text-amber-900 dark:text-amber-200 shadow-xs">
          <AlertTriangle className="w-4 h-4 shrink-0 text-amber-600 dark:text-amber-400" />
          <span className="font-semibold">
            检测到服务端 PAIRING_MODE 仍开启，配对完成后请及时移除
          </span>
        </div>
      )}
      {shouldShowGlobalPauseBanner(data) && (
        <div className="mb-3 sm:mb-4 rounded-xl border border-[#fed4d8] dark:border-[#f6465d]/35 bg-[#fef1f2] dark:bg-[#f6465d]/12 px-3.5 py-2.5 flex items-center gap-2 text-xs text-[#e11d48] dark:text-[#f6465d] shadow-xs">
          <AlertTriangle className="w-4 h-4 shrink-0" />
          <span className="font-semibold">
            全站暂停新开仓已生效
            {data.global_pause?.reason ? `：${data.global_pause.reason}` : ""}
            （减仓、平仓与本地止盈止损不受影响）
          </span>
        </div>
      )}
      <StateDeltaSyncMount />
      <Outlet />
    </>
  );
}

function StateDeltaSyncMount() {
  useStateDeltaSync(true);
  return null;
}

function BiometricLockOverlay({
  onUnlock,
  busy,
  error,
}: {
  onUnlock: () => void;
  busy: boolean;
  error: string | null;
}) {
  return (
    <div className="fixed inset-0 z-[100] bg-background/95 backdrop-blur-xl flex flex-col items-center justify-center px-6 text-center">
      <div className="glass-panel rounded-3xl p-8 w-full max-w-xs flex flex-col items-center space-y-5">
        <div className="w-16 h-16 rounded-2xl bg-black dark:bg-white text-white dark:text-black flex items-center justify-center shadow-lg">
          <ShieldCheck className="w-8 h-8" />
        </div>
        <div className="space-y-1">
          <h2 className="text-lg font-extrabold text-gray-900 dark:text-white">应用已锁定</h2>
          <p className="text-xs text-gray-500 dark:text-gray-400">
            请验证生物识别以继续查看 CoinSent
          </p>
        </div>
        {error && (
          <p className="text-xs text-[#e11d48] dark:text-[#f6465d] bg-[#fef1f2] dark:bg-[#f6465d]/15 border border-[#fed4d8] dark:border-[#f6465d]/30 rounded-xl px-3 py-2 w-full">
            {error}
          </p>
        )}
        <button
          type="button"
          disabled={busy}
          onClick={onUnlock}
          className="w-full py-2.5 px-4 rounded-xl bg-black hover:bg-neutral-800 dark:bg-white dark:hover:bg-gray-200 text-white dark:text-black text-sm font-bold inline-flex items-center justify-center gap-2 transition-colors disabled:opacity-50"
        >
          <Fingerprint className={`w-4 h-4 ${busy ? "animate-pulse" : ""}`} />
          <span>{busy ? "验证中..." : "立即解锁"}</span>
        </button>
      </div>
    </div>
  );
}

function NativeLifecycleBridge() {
  const navigate = useNavigate();
  const location = useLocation();
  const qc = useQueryClient();
  const lastBackPressRef = useRef<number>(0);
  const bgTimestampRef = useRef<number | null>(null);
  const locationPathRef = useRef(location.pathname);
  locationPathRef.current = location.pathname;
  const locationStateRef = useRef(location.state);
  locationStateRef.current = location.state;

  useEffect(() => {
    rememberNonSettingsRoute(location.pathname, location.search);
  }, [location.pathname, location.search]);

  const [locked, setLocked] = useState(false);
  const [unlocking, setUnlocking] = useState(false);
  const [lockError, setLockError] = useState<string | null>(null);
  const coldCheckDoneRef = useRef(false);
  const updateCheckDoneRef = useRef(false);

  const attemptUnlock = useCallback(async () => {
    setUnlocking(true);
    setLockError(null);
    const res = await authenticateBiometric({
      title: "解锁 CoinSent",
      subtitle: "验证身份以继续访问",
    });
    setUnlocking(false);
    if (res.authenticated) {
      setLocked(false);
      setLockError(null);
    } else {
      setLockError(res.reason || "验证未通过，请重试");
    }
  }, []);

  useEffect(() => {
    const onUnauthorized = () => {
      void stopNativeAlertService();
      void clearQueryCache();
      qc.clear();
      setLocked(false);
      if (locationPathRef.current !== "/login") {
        navigate("/login", { replace: true });
      }
    };
    window.addEventListener("okx:unauthorized", onUnauthorized);
    return () => window.removeEventListener("okx:unauthorized", onUnauthorized);
  }, [navigate, qc]);

  const alertServiceStartedRef = useRef(false);

  useEffect(() => {
    if (!isNativeApp()) return;
    return onNativeAuthExpired(() => {
      alertServiceStartedRef.current = false;
      void setStoredAuthToken(null).finally(() => {
        window.dispatchEvent(new Event("okx:unauthorized"));
      });
    });
  }, []);

  useEffect(() => {
    if (!isNativeApp()) return;
    if (location.pathname === "/login") {
      alertServiceStartedRef.current = false;
      return;
    }
    if (alertServiceStartedRef.current) return;
    let cancelled = false;
    (async () => {
      const apiBase = getStoredApiBase();
      const token = getStoredAuthToken();
      if (!apiBase || !token) return;
      const enabled = await getNativeAlertsEnabled();
      if (enabled && !cancelled) {
        alertServiceStartedRef.current = true;
        await startNativeAlertService();
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [location.pathname]);

  // Cold-start silent update check (native only, respects toggle)
  useEffect(() => {
    if (!isNativeApp() || updateCheckDoneRef.current) return;
    if (location.pathname === "/login" || !getStoredAuthToken()) return;
    updateCheckDoneRef.current = true;
    let cancelled = false;
    const timer = window.setTimeout(async () => {
      try {
        const autoCheck = await getAutoCheckUpdateEnabled();
        if (!autoCheck || cancelled) return;
        const [localInfo, remote] = await Promise.all([
          getAppInfo(),
          api.checkAppUpdate(false),
        ]);
        if (cancelled || !remote?.version) return;
        const localVersion = localInfo.versionName || WEB_APP_VERSION;
        if (compareSemver(remote.version, localVersion) > 0) {
          emitIsland({
            message: `发现新版本 v${remote.version}，前往设置页一键更新`,
            tone: "info",
            durationMs: 4500,
          });
        }
      } catch {
        // silent background check
      }
    }, 3000);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [location.pathname]);

  // Cold-start biometric lock check
  useEffect(() => {
    if (!isNativeApp() || coldCheckDoneRef.current) return;
    coldCheckDoneRef.current = true;
    if (locationPathRef.current === "/login" || !getStoredAuthToken()) return;
    let cancelled = false;
    (async () => {
      const prefs = await getSecurityPrefs();
      if (!cancelled && prefs.biometricEnabled && prefs.biometricAvailable) {
        setLocked(true);
        void attemptUnlock();
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [attemptUnlock]);

  // Deep links (cold start pending route + live event listener)
  useEffect(() => {
    if (!isNativeApp()) return;
    let disposed = false;

    const handleRoute = (raw: string) => {
      const target = normalizeDeepLinkRoute(raw);
      if (!target || disposed) return;
      if (target !== locationPathRef.current) {
        navigate(target);
      }
    };

    void consumePendingRoute().then((route) => {
      if (route) handleRoute(route);
    });

    const unsubDeepLink = onNativeDeepLink(handleRoute);

    return () => {
      disposed = true;
      unsubDeepLink();
    };
  }, [navigate]);

  // Hardware back button & app background/foreground lifecycle
  useEffect(() => {
    if (!isNativeApp()) return;
    let disposed = false;

    const backSub = CapApp.addListener("backButton", () => {
      if (handleBackStack()) {
        return;
      }
      const path = locationPathRef.current;
      if (path === "/" || path === "/login") {
        const now = Date.now();
        if (now - lastBackPressRef.current < 2000) {
          void CapApp.exitApp();
        } else {
          lastBackPressRef.current = now;
          emitIsland({ message: "再按一次返回键退出应用", tone: "info", durationMs: 1800 });
        }
      } else if (isSettingsPath(path)) {
        const action = resolveSettingsExitAction({
          locationState: locationStateRef.current,
          historyIdx: getHistoryIdx(),
        });
        if (action.type === "pop") {
          navigate(-1);
        } else {
          navigate(action.to, { replace: true });
        }
        restoreReturnScrollY();
      } else if (
        [
          "/positions",
          "/traders",
          "/logs",
          "/analytics",
          "/copytrade",
          "/martin",
          "/alerts",
        ].includes(path)
      ) {
        navigate("/", { replace: true });
      } else {
        navigate(-1);
      }
    });

    const stateSub = CapApp.addListener("appStateChange", ({ isActive }) => {
      if (disposed) return;
      if (!isActive) {
        bgTimestampRef.current = Date.now();
        return;
      }

      const bgAt = bgTimestampRef.current;
      bgTimestampRef.current = null;
      void qc.invalidateQueries();

      if (locationPathRef.current !== "/login" && getStoredAuthToken()) {
        void getNativeAlertsEnabled().then((enabled) => {
          if (enabled && !disposed) {
            void startNativeAlertService();
          }
        });
      }

      if (
        bgAt &&
        Date.now() - bgAt >= BIOMETRIC_BG_THRESHOLD_MS &&
        locationPathRef.current !== "/login" &&
        getStoredAuthToken()
      ) {
        void getSecurityPrefs().then((prefs) => {
          if (!disposed && prefs.biometricEnabled && prefs.biometricAvailable) {
            setLocked(true);
            void attemptUnlock();
          }
        });
      }
    });

    return () => {
      disposed = true;
      void backSub.then((h) => h.remove());
      void stateSub.then((h) => h.remove());
    };
  }, [attemptUnlock, navigate, qc]);

  if (locked) {
    return (
      <BiometricLockOverlay
        onUnlock={() => void attemptUnlock()}
        busy={unlocking}
        error={lockError}
      />
    );
  }

  return null;
}

function OwnerOnlyGuard() {
  const { data, isLoading } = useQuery({
    queryKey: ["auth", "me"],
    queryFn: api.checkAuth,
    staleTime: 60_000,
  });

  if (isLoading) {
    return null;
  }

  if (!canAccessMartin(data)) {
    return <Navigate to="/" replace />;
  }

  return <Outlet />;
}

function AppRoutesShell() {
  const location = useLocation();
  const isLogin = location.pathname === "/login";
  const isSettings = isSettingsPath(location.pathname);

  if (isLogin) {
    return (
      <main className="min-h-dvh">
        <Routes>
          <Route path="/login" element={<LoginPage />} />
          <Route path="*" element={<Navigate to="/login" replace />} />
        </Routes>
      </main>
    );
  }

  return (
    <main
      className={`max-w-7xl mx-auto px-3 sm:px-6 lg:px-8 pt-4 sm:pt-8 ${
        isSettings ? "pb-10 md:pb-12" : "pb-28 md:pb-12"
      }`}
    >
      <PullToRefresh
        onRefresh={() => queryClient.invalidateQueries({ refetchType: "active" })}
      >
        <Suspense fallback={<RouteLoadingFallback />}>
          <Routes>
            <Route path="/login" element={<LoginPage />} />
            <Route element={<AuthGuard />}>
              <Route path="/" element={<DashboardPage />} />
              <Route path="/signals" element={<Navigate to="/positions" replace />} />
              <Route element={<SignalsShell />}>
                <Route path="/traders" element={<TradersPage />} />
                <Route path="/positions" element={<PositionsPage />} />
                <Route path="/logs" element={<LogsPage />} />
                <Route path="/analytics" element={<AnalyticsPage />} />
              </Route>
              <Route path="/copytrade" element={<CopyTradePage />} />
              <Route path="/alerts" element={<AlertsPage />} />
              <Route path="/settings" element={<SettingsPage />} />
              <Route element={<OwnerOnlyGuard />}>
                <Route path="/martin" element={<MartinPage />} />
              </Route>
            </Route>
            <Route path="*" element={<Navigate to="/" replace />} />
          </Routes>
        </Suspense>
      </PullToRefresh>
    </main>
  );
}

export default function App() {
  const Router = isNativeApp() ? HashRouter : BrowserRouter;

  return (
    <ErrorBoundary>
      <ThemeProvider>
        <QueryClientProvider client={queryClient}>
          <Router>
            <NativeLifecycleBridge />
            <div className="min-h-dvh bg-background text-gray-900 dark:text-gray-100 transition-colors">
              <DynamicIsland />
              <NavBar />
              <AppRoutesShell />
            </div>
          </Router>
        </QueryClientProvider>
      </ThemeProvider>
    </ErrorBoundary>
  );
}
