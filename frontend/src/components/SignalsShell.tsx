import { Link, Outlet, useLocation } from "react-router-dom";
import { useQuery } from "@tanstack/react-query";
import { api } from "@/lib/api";
import { useSpringIndicator } from "@/components/motion/useSpringIndicator";
import { BarChart3, Bell, LineChart, Users } from "lucide-react";

interface SignalsTab {
  href: string;
  label: string;
  icon: typeof LineChart;
  count?: number;
}

export function SignalsShell({ children }: { children?: React.ReactNode }) {
  const location = useLocation();
  const tabSpring = useSpringIndicator<HTMLDivElement>(location.pathname);

  const { data: tradersData } = useQuery({
    queryKey: ["traders"],
    queryFn: () => api.getTraders({ page: 1, page_size: 100 }),
    staleTime: 10000,
    retry: false,
  });

  const traders = tradersData?.items || [];
  const tradersCount = traders.length;
  const positionsCount = traders.reduce(
    (acc, cur) => acc + (cur.active_position_count || 0),
    0
  );

  const tabs: SignalsTab[] = [
    { href: "/positions", label: "持仓", icon: LineChart, count: positionsCount },
    { href: "/traders", label: "交易员", icon: Users, count: tradersCount },
    { href: "/logs", label: "推送", icon: Bell },
    { href: "/analytics", label: "归因", icon: BarChart3 },
  ];

  return (
    <div className="space-y-4 md:space-y-5">
      <div className="flex flex-col sm:flex-row sm:items-center sm:justify-between gap-2">
        <div
          ref={tabSpring.containerRef}
          role="tablist"
          aria-label="信号中心切换"
          className="relative inline-flex w-full sm:w-auto items-center p-1 rounded-2xl bg-surface border border-surface-border shadow-sm gap-1"
        >
          {tabSpring.ready && (
            <span
              aria-hidden="true"
              style={tabSpring.indicatorStyle}
              className={`pointer-events-none absolute top-0 left-0 rounded-xl bg-black dark:bg-white shadow-sm ${
                tabSpring.animate ? "motion-spring-pill" : ""
              }`}
            />
          )}
          {tabs.map((tab) => {
            const Icon = tab.icon;
            const isActive = location.pathname === tab.href;
            return (
              <Link
                key={tab.href}
                ref={tabSpring.registerItem(tab.href)}
                to={tab.href}
                role="tab"
                aria-selected={isActive}
                className={`relative z-10 flex-1 sm:flex-none inline-flex items-center justify-center gap-1 sm:gap-1.5 px-1.5 sm:px-4 py-2 rounded-xl text-xs sm:text-sm whitespace-nowrap min-w-0 transition-colors ${
                  isActive
                    ? tabSpring.ready
                      ? "text-white dark:text-black font-semibold"
                      : "bg-black text-white dark:bg-white dark:text-black font-semibold shadow-sm"
                    : "text-gray-600 dark:text-gray-400 hover:text-gray-900 dark:hover:text-white hover:bg-surface-hover/50 font-medium"
                }`}
              >
                <Icon className="w-3.5 h-3.5 shrink-0" />
                <span>{tab.label}</span>
                {typeof tab.count === "number" && tab.count > 0 && (
                  <span
                    className={`px-1 sm:px-1.5 py-0.5 rounded-full text-[10px] font-mono font-bold leading-none shrink-0 ${
                      isActive
                        ? "bg-white/20 text-white dark:bg-black/15 dark:text-black"
                        : "bg-surface-hover text-gray-600 dark:text-gray-300"
                    }`}
                  >
                    {tab.count}
                  </span>
                )}
              </Link>
            );
          })}
        </div>
      </div>

      {children ?? <Outlet />}
    </div>
  );
}
