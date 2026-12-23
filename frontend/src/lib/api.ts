import {
  AuditLog,
  CopyRuleConfig,
  CopyRuleUpdatePayload,
  CopyTradeOrder,
  CopyTradePendingOrder,
  CopyTradePosition,
  CopyTradeStatus,
  MartinDashboardState,
  MartinKlineBar,
  MetricsSummary,
  NotificationEvent,
  PageResult,
  RiskStatus,
  Trader,
  TraderCreatePayload,
  TraderPositionsData,
  TraderUpdatePayload,
} from "@/types";

async function request<T>(path: string, options?: RequestInit): Promise<T> {
  const response = await fetch(path, {
    ...options,
    credentials: "include",
    headers: {
      "Content-Type": "application/json",
      ...options?.headers,
    },
  });

  if (
    response.status === 401 &&
    window.location.pathname !== "/login" &&
    !path.startsWith("/api/auth/")
  ) {
    window.location.href = `/login?from=${encodeURIComponent(window.location.pathname)}`;
    throw new Error("未登录或会话已过期");
  }

  const json: any = await response.json();
  if (json && json.code === undefined) {
    if (!response.ok) {
      throw new Error(`Request failed with status ${response.status}`);
    }
    return json as T;
  }

  if (!response.ok || json.code !== 0) {
    throw new Error(json.msg || `Request failed with status ${response.status}`);
  }
  return json.data !== undefined ? json.data : (json as T);
}

export const api = {
  checkHealth: () => request<{ status: string }>("/health"),

  checkAuth: () => request<{ authenticated: boolean }>("/api/auth/me"),

  login: (password: string) =>
    request<{ authenticated: boolean }>("/api/auth/login", {
      method: "POST",
      body: JSON.stringify({ password }),
    }),

  logout: () =>
    request<{ authenticated: boolean }>("/api/auth/logout", {
      method: "POST",
    }),

  getTraders: (params?: { is_active?: boolean; page?: number; page_size?: number }) => {
    const sp = new URLSearchParams();
    if (params?.is_active !== undefined) sp.append("is_active", String(params.is_active));
    if (params?.page) sp.append("page", String(params.page));
    if (params?.page_size) sp.append("page_size", String(params.page_size));
    const q = sp.toString();
    return request<PageResult<Trader>>(`/api/v1/traders${q ? `?${q}` : ""}`);
  },

  createTrader: (payload: TraderCreatePayload) =>
    request<Trader>("/api/v1/traders", {
      method: "POST",
      body: JSON.stringify(payload),
    }),

  updateTrader: (id: number, payload: TraderUpdatePayload) =>
    request<Trader>(`/api/v1/traders/${id}`, {
      method: "PATCH",
      body: JSON.stringify(payload),
    }),

  deleteTrader: (id: number) =>
    request<{ deleted: boolean; id: number }>(`/api/v1/traders/${id}`, {
      method: "DELETE",
    }),

  getTraderPositions: (traderId: number, status = "open") =>
    request<TraderPositionsData>(`/api/v1/traders/${traderId}/positions?status=${status}`),

  syncTrader: (traderId: number) =>
    request<{ synced: boolean; changes_detected: number; notified: boolean }>(
      `/api/v1/traders/${traderId}/sync`,
      { method: "POST" }
    ),

  getNotifications: (params?: {
    trader_id?: number;
    notify_status?: string;
    page?: number;
    page_size?: number;
  }) => {
    const sp = new URLSearchParams();
    if (params?.trader_id) sp.append("trader_id", String(params.trader_id));
    if (params?.notify_status) sp.append("notify_status", params.notify_status);
    if (params?.page) sp.append("page", String(params.page));
    if (params?.page_size) sp.append("page_size", String(params.page_size));
    const q = sp.toString();
    return request<PageResult<NotificationEvent>>(`/api/v1/notifications${q ? `?${q}` : ""}`);
  },

  testTelegram: () =>
    request<{ status: string; message: string }>("/api/v1/notifications/test-tg", {
      method: "POST",
    }),

  getCopyTradeStatus: () => request<CopyTradeStatus>("/api/v1/copytrade/status"),

  getCopyTradePositions: (params?: { status?: string; page?: number; page_size?: number }) => {
    const sp = new URLSearchParams();
    if (params?.status) sp.append("status", params.status);
    if (params?.page) sp.append("page", String(params.page));
    if (params?.page_size) sp.append("page_size", String(params.page_size));
    const q = sp.toString();
    return request<PageResult<CopyTradePosition>>(
      `/api/v1/copytrade/positions${q ? `?${q}` : ""}`
    );
  },

  getCopyTradeOrders: (params?: { status?: string; page?: number; page_size?: number }) => {
    const sp = new URLSearchParams();
    if (params?.status) sp.append("status", params.status);
    if (params?.page) sp.append("page", String(params.page));
    if (params?.page_size) sp.append("page_size", String(params.page_size));
    const q = sp.toString();
    return request<PageResult<CopyTradeOrder>>(`/api/v1/copytrade/orders${q ? `?${q}` : ""}`);
  },

  getCopyTradePendingOrders: (params?: { status?: string; page?: number; page_size?: number }) => {
    const sp = new URLSearchParams();
    if (params?.status) sp.append("status", params.status);
    if (params?.page) sp.append("page", String(params.page));
    if (params?.page_size) sp.append("page_size", String(params.page_size));
    const q = sp.toString();
    return request<PageResult<CopyTradePendingOrder>>(
      `/api/v1/copytrade/pending-orders${q ? `?${q}` : ""}`
    );
  },

  getAuditLogs: (params?: { action?: string; actor?: string; page?: number; page_size?: number }) => {
    const sp = new URLSearchParams();
    if (params?.action) sp.append("action", params.action);
    if (params?.actor) sp.append("actor", params.actor);
    if (params?.page) sp.append("page", String(params.page));
    if (params?.page_size) sp.append("page_size", String(params.page_size));
    const q = sp.toString();
    return request<PageResult<AuditLog>>(`/api/v1/audit-logs${q ? `?${q}` : ""}`);
  },

  getRiskStatus: () => request<RiskStatus>("/api/v1/copytrade/risk"),

  pauseCopyTrade: () =>
    request<{ manual_paused: boolean }>("/api/v1/copytrade/risk/pause", {
      method: "POST",
    }),

  resumeCopyTrade: () =>
    request<{ manual_paused: boolean }>("/api/v1/copytrade/risk/resume", {
      method: "POST",
    }),

  resetRiskCircuit: () =>
    request<{ circuit_broken: boolean }>("/api/v1/copytrade/risk/reset-circuit", {
      method: "POST",
    }),

  emergencyClose: (symbol?: string) =>
    request<{ closed: any[]; failed: any[] }>("/api/v1/copytrade/emergency-close", {
      method: "POST",
      body: JSON.stringify(symbol ? { symbol } : {}),
    }),

  getCopyTradeRules: () => request<CopyRuleConfig>("/api/v1/copytrade/rules"),

  updateCopyTradeRules: (payload: CopyRuleUpdatePayload) =>
    request<CopyRuleConfig>("/api/v1/copytrade/rules", {
      method: "PUT",
      body: JSON.stringify(payload),
    }),

  getMetricsSummary: () => request<MetricsSummary>("/api/v1/metrics/summary"),

  getMartinState: () => request<MartinDashboardState>("/api/v1/martin/state"),

  getMartinKlines: (interval = "1h", limit = 200) =>
    request<MartinKlineBar[]>(
      `/api/v1/martin/klines?interval=${encodeURIComponent(interval)}&limit=${limit}`
    ),

  pauseMartin: () =>
    request<{ paused: boolean }>("/api/v1/martin/pause", {
      method: "POST",
    }),

  resumeMartin: () =>
    request<{ paused: boolean }>("/api/v1/martin/resume", {
      method: "POST",
    }),

  emergencyCloseMartin: () =>
    request<{
      symbol: string;
      cancelled_orders: number;
      closed_qty: string;
      close_price: string;
      paused: boolean;
    }>("/api/v1/martin/emergency-close", {
      method: "POST",
    }),
};
