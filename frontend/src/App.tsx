import { lazy, Suspense } from "react";
import { BrowserRouter, Navigate, Outlet, Route, Routes, useLocation } from "react-router-dom";
import { QueryClient, QueryClientProvider, useQuery } from "@tanstack/react-query";
import { api } from "@/lib/api";
import { ThemeProvider } from "@/lib/theme";
import { NavBar } from "@/components/NavBar";
import { SignalsShell } from "@/components/SignalsShell";
import { DynamicIsland } from "@/components/motion/DynamicIsland";
import { LoginPage } from "@/pages/LoginPage";
import { DashboardPage } from "@/pages/DashboardPage";
import { TradersPage } from "@/pages/TradersPage";
import { PositionsPage } from "@/pages/PositionsPage";
import { CopyTradePage } from "@/pages/CopyTradePage";
import { LogsPage } from "@/pages/LogsPage";

const MartinPage = lazy(() =>
  import("@/pages/MartinPage").then((m) => ({ default: m.MartinPage }))
);

const queryClient = new QueryClient({
  defaultOptions: {
    queries: {
      staleTime: 1000,
      retry: 1,
      refetchOnWindowFocus: false,
    },
  },
});

function AuthGuard() {
  const location = useLocation();
  const { data, isLoading, isError } = useQuery({
    queryKey: ["auth", "me"],
    queryFn: api.checkAuth,
    retry: false,
    staleTime: 60_000,
  });

  if (isLoading) {
    return (
      <div className="min-h-[60vh] flex items-center justify-center text-sm text-gray-500 dark:text-gray-400">
        正在校验访问权限...
      </div>
    );
  }

  if (isError || !data?.authenticated) {
    const from = location.pathname !== "/" ? `?from=${encodeURIComponent(location.pathname)}` : "";
    return <Navigate to={`/login${from}`} replace />;
  }

  return <Outlet />;
}

export default function App() {
  return (
    <ThemeProvider>
      <QueryClientProvider client={queryClient}>
        <BrowserRouter>
          <div className="min-h-screen bg-background text-gray-900 dark:text-gray-100 transition-colors">
            <DynamicIsland />
            <NavBar />
            <main className="max-w-7xl mx-auto px-3 sm:px-6 lg:px-8 pt-4 sm:pt-8 pb-28 md:pb-12">
              <Routes>
                <Route path="/login" element={<LoginPage />} />
                <Route element={<AuthGuard />}>
                  <Route path="/" element={<DashboardPage />} />
                  <Route path="/signals" element={<Navigate to="/positions" replace />} />
                  <Route element={<SignalsShell />}>
                    <Route path="/traders" element={<TradersPage />} />
                    <Route path="/positions" element={<PositionsPage />} />
                    <Route path="/logs" element={<LogsPage />} />
                  </Route>
                  <Route path="/copytrade" element={<CopyTradePage />} />
                  <Route
                    path="/martin"
                    element={
                      <Suspense
                        fallback={
                          <div className="min-h-[40vh] flex items-center justify-center text-sm text-gray-500 dark:text-gray-400">
                            加载马丁策略中...
                          </div>
                        }
                      >
                        <MartinPage />
                      </Suspense>
                    }
                  />
                </Route>
                <Route path="*" element={<Navigate to="/" replace />} />
              </Routes>
            </main>
          </div>
        </BrowserRouter>
      </QueryClientProvider>
    </ThemeProvider>
  );
}
