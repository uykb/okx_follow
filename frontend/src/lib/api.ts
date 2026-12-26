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

import {
  getStoredApiBase,
  getStoredAuthToken,
  isNativeApp,
  setStoredAuthToken,
  stopNativeAlertService,
} from "@/lib/native";

export function buildApiUrl(path: string): string {
  if (/^https?:\/\//i.test(path)) return path;
  const base = getStoredApiBase();
  return base ? `${base}${path}` : path;
}

export async function openAuthorizedSseStream(
  path: string,
  opts: {
    onEvent: (event: string, data: string) => void;
    onOpen?: () => void;
    onError?: (err: unknown) => void;
    signal: AbortSignal;
  }
): Promise<void> {
  const token = getStoredAuthToken();
  const headers: Record<string, string> = {
    Accept: "text/event-stream",
    "Cache-Control": "no-cache",
  };
  if (token) {
    headers.Authorization = `Bearer ${token}`;
  }

  const response = await fetch(buildApiUrl(path), {
    method: "GET",
    headers,
    credentials: isNativeApp() ? "omit" : "include",
    signal: opts.signal,
  });

  if (response.status === 401) {
    void setStoredAuthToken(null);
    window.dispatchEvent(new CustomEvent("okx:unauthorized"));
    throw new Error("未登录或会话已过期");
  }

  if (!response.ok || !response.body) {
    throw new Error(`SSE stream failed with HTTP ${response.status}`);
  }

  opts.onOpen?.();

  const reader = response.body.getReader();
  const decoder = new TextDecoder("utf-8");
  let buffer = "";

  try {
    while (!opts.signal.aborted) {
      const { value, done } = await reader.read();
      if (done) break;
      buffer += decoder.decode(value, { stream: true }).replace(/\r\n/g, "\n");

      let sepIdx = buffer.indexOf("\n\n");
      while (sepIdx !== -1) {
        const rawBlock = buffer.slice(0, sepIdx);
        buffer = buffer.slice(sepIdx + 2);

        let eventName = "message";
        const dataLines: string[] = [];
        for (const line of rawBlock.split("\n")) {
          if (!line || line.startsWith(":")) continue;
          if (line.startsWith("event:")) {
            eventName = line.slice(6).trim() || "message";
          } else if (line.startsWith("data:")) {
            dataLines.push(line.slice(5).trimStart());
          }
        }
        if (dataLines.length > 0) {
          opts.onEvent(eventName, dataLines.join("\n"));
        }

        sepIdx = buffer.indexOf("\n\n");
      }
    }
  } catch (err) {
    if (!opts.signal.aborted) {
      opts.onError?.(err);
      throw err;
    }
  } finally {
    try {
      await reader.cancel();
    } catch {
      // ignore cancel errors
    }
  }
}

async function request<T>(path: string, options?: RequestInit): Promise<T> {
  const token = getStoredAuthToken();
  const authHeaders: Record<string, string> = {};
  if (token) {
    authHeaders.Authorization = `Bearer ${token}`;
  }

  const response = await fetch(buildApiUrl(path), {
    ...options,
    credentials: isNativeApp() ? "omit" : "include",
    headers: {
      "Content-Type": "application/json",
      ...authHeaders,
      ...options?.headers,
    },
  });

  if (response.status === 401 && !path.startsWith("/api/auth/")) {
    void setStoredAuthToken(null);
    window.dispatchEvent(new CustomEvent("okx:unauthorized"));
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
  checkHealth: () => request<{ status: string; api_version?: string }>("/health"),

  checkAuth: () => request<{ authenticated: boolean }>("/api/auth/me"),

  login: async (password: string) => {
    const data = await request<{
      authenticated: boolean;
      token?: string;
      expires_at?: string;
    }>("/api/auth/login", {
      method: "POST",
      body: JSON.stringify({ password }),
    });
    if (data.token) {
      await setStoredAuthToken(data.token);
    }
    return data;
  },

  logout: async () => {
    try {
      return await request<{ authenticated: boolean }>("/api/auth/logout", {
        method: "POST",
      });
    } finally {
      await setStoredAuthToken(null);
      void stopNativeAlertService();
    }
  },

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

  testAppAlert: () =>
    request<{ status: string; message: string; alert?: unknown }>("/api/v1/alerts/test", {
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
