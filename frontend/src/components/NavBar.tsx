import { Link, useLocation, useNavigate } from "react-router-dom";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { api } from "@/lib/api";
import { canAccessMartin } from "@/lib/role";
import { useSseAwareInterval } from "@/lib/useStateDeltaSync";
import { useTheme } from "@/lib/theme";
import { triggerHapticImpact } from "@/lib/native";
import {
  getHistoryIdx,
  getRouteLabel,
  getSettingsReturnTarget,
  isSettingsPath,
  rememberNonSettingsRoute,
  resolveSettingsExitAction,
  restoreReturnScrollY,
  saveReturnScrollY,
} from "@/lib/settingsNav";
import { emitIsland } from "@/components/motion/DynamicIsland";
import { useSpringIndicator } from "@/components/motion/useSpringIndicator";
import appIconUrl from "@/assets/app-icon.png";
import {
  Activity,
  ArrowLeft,
  Bell,
  Bot,
  Grid3x3,
  LayoutDashboard,
  Moon,
  RefreshCw,
  Settings,
  Sun,
} from "lucide-react";
import { useEffect, useRef, useState } from "react";

export function NavBar() {
  const location = useLocation();
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const { theme, toggleTheme } = useTheme();
  const [isRefreshing, setIsRefreshing] = useState(false);
  const [keyboardOpen, setKeyboardOpen] = useState(false);
  const exitPendingRef = useRef(false);

  const isSettings = isSettingsPath(location.pathname);

  useEffect(() => {
    exitPendingRef.current = false;
  }, [location.pathname]);

  useEffect(() => {
    const vv = window.visualViewport;
    if (!vv) return;
    const baseHeight = window.innerHeight;
    const check = () => {
      const el = document.activeElement;
      const isInputFocused =
        el instanceof HTMLElement &&
        (el.tagName === "INPUT" || el.tagName === "TEXTAREA" || el.isContentEditable);
      setKeyboardOpen(isInputFocused && baseHeight - vv.height > 150);
    };
    vv.addEventListener("resize", check);
    window.addEventListener("focusin", check);
    window.addEventListener("focusout", check);
    return () => {
      vv.removeEventListener("resize", check);
      window.removeEventListener("focusin", check);
      window.removeEventListener("focusout", check);
    };
  }, []);

  const isLogin = location.pathname === "/login";
  const healthInterval = useSseAwareInterval({
    enabled: !isLogin,
    fallbackMs: 10_000,
    connectedMs: 60_000,
  });
  const alertsBadgeInterval = useSseAwareInterval({
    enabled: !isLogin,
    fallbackMs: 10_000,
    connectedMs: false,
  });

  const { isSuccess } = useQuery({
    queryKey: ["health"],
    queryFn: api.checkHealth,
    refetchInterval: healthInterval,
    retry: false,
    enabled: !isLogin,
  });

  const { data: copytradeStatus } = useQuery({
    queryKey: ["copytradeStatus"],
    queryFn: api.getCopyTradeStatus,
    staleTime: 10000,
    retry: false,
    enabled: !isLogin,
  });

  const { data: meData } = useQuery({
    queryKey: ["auth", "me"],
    queryFn: api.checkAuth,
    staleTime: 60_000,
    retry: false,
    enabled: !isLogin,
  });
  const showMartin = canAccessMartin(meData);

  const { data: martinState } = useQuery({
    queryKey: ["martinState"],
    queryFn: () => api.getMartinState(),
    staleTime: 10000,
    retry: false,
    enabled: !isLogin && showMartin,
  });

  const { data: alertsData } = useQuery({
    queryKey: ["appAlerts", "badge"],
    queryFn: () => api.getAppAlerts({ since_id: 0, limit: 1 }),
    refetchInterval: alertsBadgeInterval,
    staleTime: 5000,
    retry: false,
    enabled: !isLogin,
  });

  const unreadCount = alertsData?.unread_count ?? 0;

  const activeNavHref =
    [
      { href: "/", matchPaths: ["/"] },
      { href: "/positions", matchPaths: ["/positions", "/traders", "/logs", "/analytics", "/signals"] },
      { href: "/copytrade", matchPaths: ["/copytrade"] },
      ...(showMartin ? [{ href: "/martin", matchPaths: ["/martin"] }] : []),
    ].find((item) => item.matchPaths.includes(location.pathname))?.href ?? "";

  const navLayoutKey = `${showMartin ? 4 : 3}:${keyboardOpen ? 0 : 1}:${isLogin ? 0 : 1}`;
  const desktopSpring = useSpringIndicator<HTMLElement>(activeNavHref, navLayoutKey);
  const mobileSpring = useSpringIndicator<HTMLElement>(activeNavHref, navLayoutKey);

  if (isLogin) {
    return null;
  }

  type DotStatus = "active" | "paused" | null;
  const copytradeDot: DotStatus = !copytradeStatus
    ? null
    : copytradeStatus.manual_paused || copytradeStatus.circuit_broken
    ? "paused"
    : copytradeStatus.enabled
    ? "active"
    : null;

  const martinDot: DotStatus = !martinState
    ? null
    : martinState.paused
    ? "paused"
    : martinState.running
    ? "active"
    : null;

  const navLinks: Array<{
    href: string;
    desktopLabel: string;
    mobileLabel: string;
    icon: typeof LayoutDashboard;
    matchPaths: string[];
    dot: DotStatus;
  }> = [
    {
      href: "/",
      desktopLabel: "总览",
      mobileLabel: "总览",
      icon: LayoutDashboard,
      matchPaths: ["/"],
      dot: null,
    },
    {
      href: "/positions",
      desktopLabel: "信号中心",
      mobileLabel: "信号",
      icon: Activity,
      matchPaths: ["/positions", "/traders", "/logs", "/analytics", "/signals"],
      dot: null,
    },
    {
      href: "/copytrade",
      desktopLabel: "自动跟单",
      mobileLabel: "跟单",
      icon: Bot,
      matchPaths: ["/copytrade"],
      dot: copytradeDot,
    },
    ...(showMartin
      ? [
          {
            href: "/martin",
            desktopLabel: "马丁策略",
            mobileLabel: "马丁",
            icon: Grid3x3,
            matchPaths: ["/martin"],
            dot: martinDot,
          },
        ]
      : []),
  ];

  const isItemActive = (paths: string[]) => paths.includes(location.pathname);

  const handleManualRefresh = async () => {
    setIsRefreshing(true);
    await queryClient.invalidateQueries();
    emitIsland({ message: "全局数据已刷新", tone: "success", durationMs: 1800 });
    setTimeout(() => setIsRefreshing(false), 500);
  };

  const handleToggleTheme = () => {
    const nextLabel = theme === "dark" ? "已切换浅色主题" : "已切换深色主题";
    toggleTheme();
    emitIsland({ message: nextLabel, tone: "info", durationMs: 1500 });
  };

  const returnTarget = getSettingsReturnTarget(location.state);
  const returnLabel = getRouteLabel(returnTarget);

  const prefetchSettings = () => {
    if (!isSettings) {
      void import("@/pages/SettingsPage");
    }
  };

  const handleBrandOrBackClick = () => {
    void triggerHapticImpact("light");
    if (isSettings) {
      if (exitPendingRef.current) return;
      exitPendingRef.current = true;
      const action = resolveSettingsExitAction({
        locationState: location.state,
        historyIdx: getHistoryIdx(),
      });
      if (action.type === "pop") {
        navigate(-1);
      } else {
        navigate(action.to, { replace: true });
      }
      restoreReturnScrollY();
      return;
    }

    const currentRoute = `${location.pathname}${location.search}`;
    rememberNonSettingsRoute(location.pathname, location.search);
    saveReturnScrollY(window.scrollY);
    navigate("/settings", {
      state: { from: currentRoute, fromSettingsToggle: true },
    });
  };

  return (
    <>
      <header className="border-b border-surface-border bg-surface/85 backdrop-blur-xl sticky top-0 z-50 shadow-sm transition-colors pt-[env(safe-area-inset-top)]">
        <div className="max-w-7xl mx-auto px-3 sm:px-6 lg:px-8 h-14 sm:h-16 flex items-center justify-between gap-2">
          <div className="flex items-center space-x-4 sm:space-x-8 min-w-0">
            <button
              type="button"
              onClick={handleBrandOrBackClick}
              onMouseEnter={prefetchSettings}
              onTouchStart={prefetchSettings}
              aria-label={isSettings ? `返回${returnLabel}` : "打开设置中心"}
              title={isSettings ? `返回${returnLabel}` : "设置中心"}
              className="-ml-1.5 px-1.5 py-1 rounded-xl flex items-center gap-2.5 sm:gap-3 min-w-0 group hover:bg-surface-hover/80 active:scale-[0.97] transition-all duration-150 focus:outline-none focus-visible:ring-2 focus-visible:ring-black/20 dark:focus-visible:ring-white/25"
            >
              <span className="relative w-7 h-7 sm:w-8 sm:h-8 shrink-0">
                <img
                  src={appIconUrl}
                  alt="CoinSent"
                  className={`absolute inset-0 w-full h-full rounded-lg object-cover shadow ring-1 ring-black/10 dark:ring-white/15 motion-nav-morph ${
                    !isSettings
                      ? "opacity-100 scale-100 rotate-0 group-hover:scale-105"
                      : "opacity-0 scale-75 -rotate-12 pointer-events-none"
                  }`}
                />
                <span
                  aria-hidden={!isSettings}
                  className={`absolute inset-0 w-full h-full rounded-lg border border-surface-border bg-surface-subtle text-gray-900 dark:text-white shadow-2xs flex items-center justify-center motion-nav-morph group-hover:bg-black group-hover:text-white group-hover:border-black dark:group-hover:bg-white dark:group-hover:text-black dark:group-hover:border-white ${
                    isSettings
                      ? "opacity-100 scale-100 translate-x-0"
                      : "opacity-0 scale-75 translate-x-1.5 pointer-events-none"
                  }`}
                >
                  <ArrowLeft
                    className="w-4 h-4 transition-transform duration-150 group-hover:-translate-x-0.5"
                    strokeWidth={2.25}
                  />
                </span>
              </span>

              <span className="grid items-center min-w-0">
                <span
                  aria-hidden={isSettings}
                  className={`col-start-1 row-start-1 flex items-center gap-1.5 min-w-0 motion-nav-morph ${
                    !isSettings
                      ? "opacity-100 translate-x-0"
                      : "opacity-0 -translate-x-2 pointer-events-none select-none"
                  }`}
                >
                  <span className="font-extrabold text-gray-900 dark:text-white tracking-tight text-sm sm:text-base truncate">
                    CoinSent
                  </span>
                  <Settings className="w-3.5 h-3.5 text-gray-400 dark:text-gray-500 group-hover:text-gray-700 dark:group-hover:text-gray-200 group-hover:rotate-45 transition-all duration-300 shrink-0" />
                </span>
                <span
                  aria-hidden={!isSettings}
                  className={`col-start-1 row-start-1 flex items-center gap-1.5 min-w-0 motion-nav-morph ${
                    isSettings
                      ? "opacity-100 translate-x-0"
                      : "opacity-0 translate-x-2 pointer-events-none select-none"
                  }`}
                >
                  <span className="font-bold text-gray-900 dark:text-white tracking-tight text-sm sm:text-base shrink-0">
                    返回
                  </span>
                  <span className="px-1.5 py-0.5 rounded-md bg-surface-subtle border border-surface-border text-[11px] font-semibold text-gray-500 dark:text-gray-400 leading-none truncate max-w-[68px] sm:max-w-[96px]">
                    {returnLabel}
                  </span>
                </span>
              </span>
            </button>

            <nav
              ref={desktopSpring.containerRef}
              aria-label="桌面主导航"
              className="relative hidden md:flex items-center p-1 rounded-xl bg-surface-subtle border border-surface-border/80 gap-0.5"
            >
              {desktopSpring.ready && (
                <span
                  aria-hidden="true"
                  style={desktopSpring.indicatorStyle}
                  className={`pointer-events-none absolute top-0 left-0 rounded-lg bg-black dark:bg-white shadow-sm ${
                    desktopSpring.animate ? "motion-spring-pill" : ""
                  }`}
                />
              )}
              {navLinks.map((item) => {
                const Icon = item.icon;
                const isActive = isItemActive(item.matchPaths);
                return (
                  <Link
                    key={item.href}
                    ref={desktopSpring.registerItem(item.href)}
                    to={item.href}
                    className={`relative z-10 flex items-center space-x-2 px-3 py-1.5 rounded-lg text-sm transition-colors ${
                      isActive
                        ? desktopSpring.ready
                          ? "text-white dark:text-black font-semibold"
                          : "bg-black text-white dark:bg-white dark:text-black font-semibold shadow-sm"
                        : "text-gray-600 dark:text-gray-400 hover:text-black dark:hover:text-white hover:bg-surface-hover/60 font-medium"
                    }`}
                  >
                    <span className="relative inline-flex items-center">
                      <Icon className="w-4 h-4" />
                      {item.dot && (
                        <span
                          className={`absolute -top-0.5 -right-1 w-1.5 h-1.5 rounded-full ${
                            item.dot === "active"
                              ? "bg-[#00c076] shadow-[0_0_5px_#00c076]"
                              : "bg-amber-400"
                          }`}
                        />
                      )}
                    </span>
                    <span>{item.desktopLabel}</span>
                  </Link>
                );
              })}
            </nav>
          </div>

          <div className="flex items-center space-x-2 text-xs shrink-0">
            <div
              className={`flex items-center space-x-1.5 px-2.5 py-1 rounded-full border text-[11px] font-mono font-bold ${
                isSuccess
                  ? "bg-[#eafaf3] border-[#b7ecd6] text-[#008a52] dark:bg-[#00c076]/15 dark:border-[#00c076]/30 dark:text-[#00c076]"
                  : "bg-[#fef1f2] border-[#fed4d8] text-[#f6465d] dark:bg-[#f6465d]/15 dark:border-[#f6465d]/30 dark:text-[#f6465d]"
              }`}
              title={isSuccess ? "实盘运行中 · ENGINE ONLINE" : "ENGINE OFFLINE"}
            >
              <span
                className={`w-2 h-2 rounded-full ${
                  isSuccess
                    ? "bg-crypto-long animate-pulse shadow-[0_0_6px_#00c076]"
                    : "bg-crypto-short"
                }`}
              />
              <span>{isSuccess ? "LIVE" : "OFFLINE"}</span>
            </div>

            <Link
              to="/alerts"
              aria-label={unreadCount > 0 ? `提醒中心（${unreadCount} 条未读）` : "提醒中心"}
              title="提醒中心"
              className={`relative p-1.5 rounded-lg border transition-colors flex items-center justify-center ${
                location.pathname === "/alerts"
                  ? "border-black bg-black text-white dark:border-white dark:bg-white dark:text-black"
                  : "border-surface-border hover:bg-surface-hover text-gray-600 dark:text-gray-300 hover:text-black dark:hover:text-white"
              }`}
            >
              <Bell className="w-4 h-4 sm:w-3.5 sm:h-3.5" />
              {unreadCount > 0 && (
                <span className="absolute -top-1.5 -right-1.5 min-w-[16px] h-4 px-1 rounded-full bg-[#f6465d] text-white text-[9px] font-mono font-bold leading-none flex items-center justify-center ring-2 ring-surface">
                  {unreadCount > 99 ? "99+" : unreadCount}
                </span>
              )}
            </Link>

            <button
              onClick={handleToggleTheme}
              className="flex p-1.5 rounded-lg border border-surface-border hover:bg-surface-hover text-gray-600 dark:text-gray-300 hover:text-black dark:hover:text-white transition-colors items-center justify-center"
              title={theme === "dark" ? "切换为浅色风格" : "切换为深色风格"}
              aria-label="切换主题风格"
            >
              {theme === "dark" ? (
                <Sun className="w-4 h-4 sm:w-3.5 sm:h-3.5 text-amber-400" />
              ) : (
                <Moon className="w-4 h-4 sm:w-3.5 sm:h-3.5" />
              )}
            </button>

            <button
              onClick={handleManualRefresh}
              disabled={isRefreshing}
              className="hidden md:flex p-1.5 rounded-lg border border-surface-border hover:bg-surface-hover text-gray-600 dark:text-gray-300 hover:text-black dark:hover:text-white transition-colors items-center justify-center"
              title="即刻刷新全局数据"
              aria-label="刷新全局数据"
            >
              <RefreshCw
                className={`w-3.5 h-3.5 ${
                  isRefreshing ? "animate-spin text-black dark:text-white" : ""
                }`}
              />
            </button>
          </div>
        </div>
      </header>

      {!keyboardOpen && (
      <div
        aria-hidden={isSettings}
        className={`md:hidden fixed bottom-0 left-0 right-0 z-50 pointer-events-none px-2.5 pb-[max(0.75rem,env(safe-area-inset-bottom))] pt-2 transition-all duration-250 ease-[cubic-bezier(0.22,1,0.36,1)] ${
          isSettings ? "translate-y-24 opacity-0" : "translate-y-0 opacity-100"
        }`}
      >
        <nav
          ref={mobileSpring.containerRef}
          aria-label="主导航"
          className={`relative mx-auto max-w-md bg-surface/90 dark:bg-[#14171c]/90 backdrop-blur-xl border border-surface-border/90 dark:border-white/10 rounded-2xl shadow-[0_8px_32px_rgba(0,0,0,0.12)] dark:shadow-[0_10px_36px_rgba(0,0,0,0.48)] p-1.5 grid ${
            showMartin ? "grid-cols-4" : "grid-cols-3"
          } gap-0.5 ${isSettings ? "pointer-events-none" : "pointer-events-auto"}`}
        >
          {mobileSpring.ready && (
            <span
              aria-hidden="true"
              style={mobileSpring.indicatorStyle}
              className={`pointer-events-none absolute top-0 left-0 rounded-xl bg-black dark:bg-white shadow-sm ${
                mobileSpring.animate ? "motion-spring-pill" : ""
              }`}
            />
          )}
          {navLinks.map((item) => {
            const Icon = item.icon;
            const isActive = isItemActive(item.matchPaths);
            return (
              <Link
                key={item.href}
                ref={mobileSpring.registerItem(item.href)}
                to={item.href}
                tabIndex={isSettings ? -1 : undefined}
                aria-current={isActive ? "page" : undefined}
                className={`relative z-10 flex flex-col items-center justify-center py-1.5 px-1 rounded-xl transition-colors duration-200 select-none active:scale-95 ${
                  isActive
                    ? mobileSpring.ready
                      ? "text-white dark:text-black"
                      : "bg-black text-white dark:bg-white dark:text-black shadow-sm"
                    : "text-gray-500 dark:text-gray-400 hover:text-gray-900 dark:hover:text-gray-200"
                }`}
              >
                <span className="relative inline-flex items-center justify-center">
                  <Icon className="w-[18px] h-[18px]" strokeWidth={isActive ? 2.25 : 1.9} />
                  {item.dot && (
                    <span
                      className={`absolute -top-0.5 -right-1.5 w-1.5 h-1.5 rounded-full ring-2 ${
                        isActive ? "ring-black dark:ring-white" : "ring-surface"
                      } ${
                        item.dot === "active"
                          ? "bg-[#00c076] shadow-[0_0_5px_#00c076]"
                          : "bg-amber-400"
                      }`}
                    />
                  )}
                </span>
                <span className="text-[11px] leading-none mt-1 font-semibold tracking-tight">
                  {item.mobileLabel}
                </span>
              </Link>
            );
          })}
        </nav>
      </div>
      )}
    </>
  );
}
