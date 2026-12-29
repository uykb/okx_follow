import {
  AdminUserCard,
  AdminUsersListResponse,
  AlertPreferences,
  AnalyticsOverview,
  AppAlertsResponse,
  AppSnapshot,
  AppUpdateInfo,
  AuthMeResponse,
  CopyRuleConfig,
  CopyRuleUpdatePayload,
  CopyTradeOrder,
  CopyTradePendingOrder,
  CopyTradePosition,
  CopyTradeStatus,
  DeadOutboxJob,
  EnrollmentCodeResponse,
  ExchangeTestResponse,
  ExecutionVenuesResponse,
  FeaturedTraderItem,
  FundingRadarSnapshot,
  GlobalPauseState,
  HealthResponse,
  MartinBacktestRequest,
  MartinBacktestResult,
  MartinDashboardState,
  MartinKlineBar,
  MartinSlotConfig,
  MartinSlotSummary,
  MyCopyTradeStrategy,
  MyCredentialsPatch,
  MyCredentialsResponse,
  NotificationEvent,
  PageResult,
  PluginItem,
  PluginUpdatePayload,
  PriceAlertItem,
  R2BackupStatus,
  R2SnapshotsResponse,
  RiskStatus,
  RuntimeConfigResponse,
  RuntimeConfigUpdatePayload,
  RuntimeSettings,
  SystemDiagnostics,
  Trader,
  TraderCopyRule,
  TraderCreatePayload,
  TraderPositionsData,
  TraderScoreCard,
  TraderUpdatePayload,
  TrustedDeviceInfo,
  TrustedDeviceStatusResponse,
  UserDeviceItem,
  UserDevicesResponse,
} from "@/types";

import {
  getAppPlatform,
  getCachedAppVersion,
  getDeviceName,
  getNativeAlertsEnabled,
  getOrCreateDeviceId,
  getStoredApiBase,
  getStoredAuthToken,
  isNativeApp,
  normalizeApiBase,
  setStoredAuthToken,
  startNativeAlertService,
  stopNativeAlertService,
} from "@/lib/native";
import { deleteDeviceKey, signDeviceChallenge } from "@/lib/deviceKey";
import { clearQueryCache } from "@/lib/queryCache";

const DEFAULT_TIMEOUT_MS = 15_000;

export class ApiError extends Error {
  status?: number;
  code?: number;
  isNetworkError: boolean;

  constructor(
    message: string,
    opts?: { status?: number; code?: number; isNetworkError?: boolean }
  ) {
    super(message);
    this.name = "ApiError";
    this.status = opts?.status;
    this.code = opts?.code;
    this.isNetworkError = Boolean(opts?.isNetworkError);
  }
}

export function buildApiUrl(path: string): string {
  if (/^https?:\/\//i.test(path)) return path;
  const base = getStoredApiBase();
  return base ? `${base}${path}` : path;
}

function buildDeviceHeaders(): Record<string, string> {
  return {
    "X-Device-Id": getOrCreateDeviceId(),
    "X-Device-Name": getDeviceName(),
    "X-App-Platform": getAppPlatform(),
    "X-App-Version": getCachedAppVersion(),
  };
}

let inFlightRenewal: Promise<boolean> | null = null;

async function syncTokenToNativeServiceIfEnabled(): Promise<void> {
  if (!isNativeApp()) return;
  try {
    const enabled = await getNativeAlertsEnabled();
    if (enabled) {
      await startNativeAlertService();
    }
  } catch {
    // ignore background sync failures
  }
}

async function performChallengeAndSign(): Promise<{
  public_key: string;
  challenge: string;
  signature: string;
  device_id: string;
  device_name: string;
  platform: string;
  app_version: string;
}> {
  const chData = await request<{ challenge: string; expires_in_sec: number }>(
    "/api/auth/challenge",
    { method: "POST" },
    true
  );
  const { publicKey, signature } = await signDeviceChallenge(chData.challenge);
  return {
    public_key: publicKey,
    challenge: chData.challenge,
    signature,
    device_id: getOrCreateDeviceId(),
    device_name: getDeviceName(),
    platform: getAppPlatform(),
    app_version: getCachedAppVersion(),
  };
}

export async function attemptSilentDeviceLogin(): Promise<boolean> {
  if (inFlightRenewal) {
    return inFlightRenewal;
  }
  inFlightRenewal = (async () => {
    try {
      const signed = await performChallengeAndSign();
      const data = await request<{
        authenticated: boolean;
        token?: string;
        expires_at?: string;
        device?: TrustedDeviceInfo | null;
      }>(
        "/api/auth/device-login",
        {
          method: "POST",
          body: JSON.stringify(signed),
        },
        true
      );
      if (data.token) {
        await setStoredAuthToken(data.token);
        void syncTokenToNativeServiceIfEnabled();
        return true;
      }
      return false;
    } catch {
      return false;
    } finally {
      inFlightRenewal = null;
    }
  })();
  return inFlightRenewal;
}

export async function openAuthorizedSseStream(
  path: string,
  opts: {
    onEvent: (event: string, data: string) => void;
    onOpen?: () => void;
    onError?: (err: unknown) => void;
    signal: AbortSignal;
  },
  _retried = false
): Promise<void> {
  const token = getStoredAuthToken();
  const headers: Record<string, string> = {
    Accept: "text/event-stream",
    "Cache-Control": "no-cache",
    ...buildDeviceHeaders(),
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
    if (!_retried && (await attemptSilentDeviceLogin())) {
      return openAuthorizedSseStream(path, opts, true);
    }
    void setStoredAuthToken(null);
    window.dispatchEvent(new CustomEvent("okx:unauthorized"));
    throw new ApiError("设备授权已失效，请重新配对", { status: 401, isNetworkError: false });
  }

  if (!response.ok || !response.body) {
    throw new ApiError(`SSE stream failed with HTTP ${response.status}`, {
      status: response.status,
      isNetworkError: response.status >= 500,
    });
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

async function request<T>(
  path: string,
  options?: RequestInit & { timeoutMs?: number },
  _retried = false
): Promise<T> {
  const { timeoutMs = DEFAULT_TIMEOUT_MS, ...fetchOptions } = options || {};
  const token = getStoredAuthToken();
  const headers: Record<string, string> = {
    "Content-Type": "application/json",
    ...buildDeviceHeaders(),
  };
  if (token) {
    headers.Authorization = `Bearer ${token}`;
  }

  const controller = new AbortController();
  let timedOut = false;
  const timeoutId = window.setTimeout(() => {
    timedOut = true;
    controller.abort();
  }, timeoutMs);

  const callerSignal = fetchOptions.signal;
  const onCallerAbort = () => controller.abort();
  if (callerSignal) {
    if (callerSignal.aborted) {
      controller.abort();
    } else {
      callerSignal.addEventListener("abort", onCallerAbort, { once: true });
    }
  }

  let response: Response;
  try {
    response = await fetch(buildApiUrl(path), {
      ...fetchOptions,
      signal: controller.signal,
      credentials: isNativeApp() ? "omit" : "include",
      headers: {
        ...headers,
        ...fetchOptions.headers,
      },
    });
  } catch (err: any) {
    if (timedOut) {
      throw new ApiError("请求超时，后端可能正在唤醒或网络不稳定", {
        isNetworkError: true,
      });
    }
    if (callerSignal?.aborted) {
      throw err;
    }
    throw new ApiError(err?.message || "网络连接失败，请检查网络或服务地址", {
      isNetworkError: true,
    });
  } finally {
    window.clearTimeout(timeoutId);
    if (callerSignal) {
      callerSignal.removeEventListener("abort", onCallerAbort);
    }
  }

  if (response.status === 401) {
    if (!path.startsWith("/api/auth/")) {
      if (!_retried && (await attemptSilentDeviceLogin())) {
        return request<T>(path, options, true);
      }
      void setStoredAuthToken(null);
      window.dispatchEvent(new CustomEvent("okx:unauthorized"));
    }
    throw new ApiError("未登录或会话已过期", {
      status: 401,
      isNetworkError: false,
    });
  }

  let json: any;
  try {
    json = await response.json();
  } catch {
    throw new ApiError(`服务响应异常 (HTTP ${response.status})`, {
      status: response.status,
      isNetworkError: response.status >= 500,
    });
  }

  if (json && json.code === undefined) {
    if (!response.ok) {
      throw new ApiError(
        json.detail || json.message || `Request failed with status ${response.status}`,
        {
          status: response.status,
          isNetworkError: response.status >= 500,
        }
      );
    }
    return json as T;
  }

  if (!response.ok || json.code !== 0) {
    throw new ApiError(json.msg || `Request failed with status ${response.status}`, {
      status: response.status,
      code: typeof json.code === "number" ? json.code : undefined,
      isNetworkError: response.status >= 500,
    });
  }
  return json.data !== undefined ? json.data : (json as T);
}

export const api = {
  checkHealth: () => request<HealthResponse>("/health"),

  pingHealthUrl: async (
    baseUrl: string
  ): Promise<{
    ok: boolean;
    latencyMs: number;
    publicIp?: string | null;
    data?: HealthResponse;
    error?: string;
  }> => {
    const cleaned = normalizeApiBase(baseUrl);
    const stored = normalizeApiBase(getStoredApiBase());
    const isSameServer =
      cleaned === stored ||
      (!stored &&
        typeof window !== "undefined" &&
        cleaned === normalizeApiBase(window.location.origin));
    const url = cleaned ? `${cleaned}/health` : "/health";
    const headers: Record<string, string> = { ...buildDeviceHeaders() };
    const token = getStoredAuthToken();
    if (isSameServer && token) {
      headers.Authorization = `Bearer ${token}`;
    }
    const started = performance.now();
    const controller = new AbortController();
    const timer = window.setTimeout(() => controller.abort(), 10_000);
    try {
      const res = await fetch(url, {
        method: "GET",
        signal: controller.signal,
        headers,
      });
      const latencyMs = Math.round(performance.now() - started);
      if (!res.ok) {
        return { ok: false, latencyMs, error: `HTTP ${res.status}` };
      }
      const data = (await res.json()) as HealthResponse;
      let publicIp = data.public_ip || data.data?.public_ip || null;
      if (!publicIp) {
        const fetchRefreshIp = async (hdrs: Record<string, string>): Promise<string | null> => {
          const ipController = new AbortController();
          const ipTimer = window.setTimeout(() => ipController.abort(), 8_000);
          try {
            const ipRes = await fetch(`${url}?refresh_ip=true`, {
              method: "GET",
              signal: ipController.signal,
              headers: hdrs,
            });
            if (ipRes.ok) {
              const ipData = (await ipRes.json()) as HealthResponse;
              return ipData.public_ip || ipData.data?.public_ip || null;
            }
            return null;
          } catch {
            // ignore secondary IP lookup errors so latency result stays clean
            return null;
          } finally {
            window.clearTimeout(ipTimer);
          }
        };
        publicIp = await fetchRefreshIp(headers);
        if (isSameServer && !publicIp) {
          const renewed = await attemptSilentDeviceLogin();
          const freshToken = getStoredAuthToken();
          if (renewed && freshToken) {
            publicIp = await fetchRefreshIp({
              ...buildDeviceHeaders(),
              Authorization: `Bearer ${freshToken}`,
            });
          }
        }
      }
      return { ok: true, latencyMs, publicIp, data };
    } catch (err: any) {
      const latencyMs = Math.round(performance.now() - started);
      return {
        ok: false,
        latencyMs,
        error: err?.name === "AbortError" ? "请求超时 (10s)" : err?.message || "无法连接服务器",
      };
    } finally {
      window.clearTimeout(timer);
    }
  },

  checkAuth: () => request<AuthMeResponse>("/api/auth/me"),

  pairDevice: async (pairingCode: string) => {
    const signed = await performChallengeAndSign();
    const data = await request<{
      authenticated: boolean;
      username?: string;
      role?: string;
      token?: string;
      expires_at?: string;
      device?: TrustedDeviceInfo | null;
    }>(
      "/api/auth/pair",
      {
        method: "POST",
        body: JSON.stringify({
          pairing_code: pairingCode.trim().toUpperCase(),
          ...signed,
        }),
      },
      true
    );
    if (data.token) {
      await setStoredAuthToken(data.token);
      void syncTokenToNativeServiceIfEnabled();
    }
    return data;
  },

  deviceLogin: async () => {
    const signed = await performChallengeAndSign();
    const data = await request<{
      authenticated: boolean;
      username?: string;
      role?: string;
      token?: string;
      expires_at?: string;
      device?: TrustedDeviceInfo | null;
    }>(
      "/api/auth/device-login",
      {
        method: "POST",
        body: JSON.stringify(signed),
      },
      true
    );
    if (data.token) {
      await setStoredAuthToken(data.token);
      void syncTokenToNativeServiceIfEnabled();
    }
    return data;
  },

  getTrustedDevice: () => request<TrustedDeviceStatusResponse>("/api/v1/auth/device"),

  enrollCurrentDevice: async () => {
    const signed = await performChallengeAndSign();
    const data = await request<{
      enrolled: boolean;
      token?: string;
      expires_at?: string;
      device?: TrustedDeviceInfo | null;
    }>("/api/v1/auth/device/enroll", {
      method: "POST",
      body: JSON.stringify(signed),
    });
    if (data.token) {
      await setStoredAuthToken(data.token);
      void syncTokenToNativeServiceIfEnabled();
    }
    return data;
  },

  rotateDeviceSession: async () => {
    const data = await request<{
      rotated: boolean;
      token?: string;
      expires_at?: string;
    }>("/api/v1/auth/device/rotate", {
      method: "POST",
    });
    if (data.token) {
      await setStoredAuthToken(data.token);
      void syncTokenToNativeServiceIfEnabled();
    }
    return data;
  },

  unbindTrustedDevice: async () => {
    try {
      return await request<{ unbound: boolean }>("/api/v1/auth/device", {
        method: "DELETE",
      });
    } finally {
      await setStoredAuthToken(null);
      await deleteDeviceKey().catch(() => {});
      void stopNativeAlertService();
    }
  },

  enrollDevice: async (enrollmentCode: string) => {
    const signed = await performChallengeAndSign();
    const data = await request<{
      authenticated: boolean;
      user_id?: string;
      username?: string;
      display_name?: string;
      role?: string;
      is_owner?: boolean;
      token?: string;
      expires_at?: string;
      device_id?: string | null;
      device?: TrustedDeviceInfo | null;
    }>(
      "/api/auth/enroll-device",
      {
        method: "POST",
        body: JSON.stringify({
          enrollment_code: enrollmentCode.trim().toUpperCase(),
          ...signed,
        }),
      },
      true
    );
    if (data.token) {
      await setStoredAuthToken(data.token);
      void syncTokenToNativeServiceIfEnabled();
    }
    return data;
  },

  listMyDevices: () => request<UserDevicesResponse>("/api/v1/auth/devices"),

  createSelfLinkCode: () =>
    request<EnrollmentCodeResponse>("/api/v1/auth/devices/enrollment-code", {
      method: "POST",
    }),

  revokeMyDevice: (deviceId: string) =>
    request<{ revoked: boolean }>(`/api/v1/auth/devices/${encodeURIComponent(deviceId)}`, {
      method: "DELETE",
    }),

  logoutCurrentDevice: async (unbindDevice = false) => {
    try {
      return await request<{ logged_out?: boolean }>("/api/v1/auth/logout", {
        method: "POST",
        body: JSON.stringify({ unbind_device: unbindDevice }),
      });
    } finally {
      await setStoredAuthToken(null);
      await deleteDeviceKey().catch(() => {});
      void stopNativeAlertService();
      await clearQueryCache();
    }
  },

  getMyCredentials: () => request<MyCredentialsResponse>("/api/v1/me/credentials"),

  updateMyCredentials: (payload: MyCredentialsPatch) =>
    request<MyCredentialsResponse>("/api/v1/me/credentials", {
      method: "PUT",
      body: JSON.stringify(payload),
    }),

  testMyExchange: (payload: {
    okx_api_key?: string;
    okx_secret_key?: string;
    okx_passphrase?: string;
    okx_base_url?: string;
    binance_api_key?: string;
    binance_secret_key?: string;
    binance_futures_base_url?: string;
    hyperliquid_wallet_address?: string;
    hyperliquid_private_key?: string;
    hyperliquid_vault_address?: string;
    hyperliquid_exchange_url?: string;
    hyperliquid_info_url?: string;
  }) =>
    request<ExchangeTestResponse>("/api/v1/me/credentials/test-exchange", {
      method: "POST",
      body: JSON.stringify(payload),
    }),

  getMyCopyTradeStrategy: () =>
    request<MyCopyTradeStrategy>("/api/v1/me/copytrade/strategy"),

  updateMyCopyTradeStrategy: (payload: MyCopyTradeStrategy) =>
    request<MyCopyTradeStrategy>("/api/v1/me/copytrade/strategy", {
      method: "PUT",
      body: JSON.stringify(payload),
    }),

  getMyAlertPrefs: () => request<AlertPreferences>("/api/v1/me/alert-prefs"),

  updateMyAlertPrefs: (payload: AlertPreferences) =>
    request<AlertPreferences>("/api/v1/me/alert-prefs", {
      method: "PUT",
      body: JSON.stringify(payload),
    }),

  getMyPlugins: () => request<PluginItem[]>("/api/v1/me/plugins"),

  updateMyPlugin: (id: string, payload: PluginUpdatePayload) =>
    request<PluginItem>(`/api/v1/me/plugins/${encodeURIComponent(id)}`, {
      method: "PUT",
      body: JSON.stringify(payload),
    }),

  rotateMyWebhook: () =>
    request<{
      webhook_token: string;
      webhook_url_path: string;
      secret: string;
    }>("/api/v1/me/webhook/rotate", {
      method: "POST",
    }),

  getFeaturedTraders: () =>
    request<{ items: FeaturedTraderItem[] }>("/api/v1/traders/featured"),

  addFeaturedTrader: (traderId: number) =>
    request<{ trader_id: number; is_featured: boolean }>("/api/v1/admin/featured-traders", {
      method: "POST",
      body: JSON.stringify({ trader_id: traderId }),
    }),

  removeFeaturedTrader: (traderId: number) =>
    request<{ trader_id: number; is_featured: boolean }>(
      `/api/v1/admin/featured-traders/${traderId}`,
      { method: "DELETE" }
    ),

  listAdminUsers: () => request<AdminUsersListResponse>("/api/v1/admin/users"),

  createAdminMember: (payload: {
    display_name: string;
    quota_max_traders?: number | null;
    quota_max_martin_slots?: number | null;
    quota_max_price_alerts?: number | null;
    quota_max_devices?: number | null;
  }) =>
    request<{
      user: AdminUserCard;
      enrollment_code: string;
      purpose: string;
      expires_at: string;
    }>("/api/v1/admin/users", {
      method: "POST",
      body: JSON.stringify(payload),
    }),

  updateAdminMember: (
    userId: string,
    payload: {
      display_name?: string;
      quota_max_traders?: number | null;
      quota_max_martin_slots?: number | null;
      quota_max_price_alerts?: number | null;
      quota_max_devices?: number | null;
    }
  ) =>
    request<{ user: AdminUserCard }>(`/api/v1/admin/users/${encodeURIComponent(userId)}`, {
      method: "PATCH",
      body: JSON.stringify(payload),
    }),

  suspendAdminMember: (userId: string) =>
    request<{ suspended: boolean; user: AdminUserCard }>(
      `/api/v1/admin/users/${encodeURIComponent(userId)}/suspend`,
      { method: "POST" }
    ),

  resumeAdminMember: (userId: string) =>
    request<{ resumed: boolean; user: AdminUserCard }>(
      `/api/v1/admin/users/${encodeURIComponent(userId)}/resume`,
      { method: "POST" }
    ),

  deleteAdminMember: (userId: string) =>
    request<{ deleted: boolean }>(`/api/v1/admin/users/${encodeURIComponent(userId)}`, {
      method: "DELETE",
    }),

  issueAdminRecoveryCode: (userId: string) =>
    request<EnrollmentCodeResponse>(
      `/api/v1/admin/users/${encodeURIComponent(userId)}/recovery-code`,
      { method: "POST" }
    ),

  listAdminMemberDevices: (userId: string) =>
    request<{ devices: UserDeviceItem[] }>(
      `/api/v1/admin/users/${encodeURIComponent(userId)}/devices`
    ),

  revokeAdminMemberDevice: (userId: string, deviceId: string) =>
    request<{ revoked: boolean }>(
      `/api/v1/admin/users/${encodeURIComponent(userId)}/devices/${encodeURIComponent(deviceId)}`,
      { method: "DELETE" }
    ),

  getGlobalPause: () => request<GlobalPauseState>("/api/v1/admin/global-pause"),

  setGlobalPause: (paused: boolean, reason?: string) =>
    request<GlobalPauseState>("/api/v1/admin/global-pause", {
      method: "PUT",
      body: JSON.stringify({ paused, ...(reason !== undefined ? { reason } : {}) }),
    }),

  getPlatformPlugins: () => request<PluginItem[]>("/api/v1/system/plugins"),

  updatePlatformPlugin: (id: string, payload: PluginUpdatePayload) =>
    request<PluginItem>(`/api/v1/system/plugins/${encodeURIComponent(id)}`, {
      method: "PUT",
      body: JSON.stringify(payload),
    }),

  getAppAlerts: (params?: { since_id?: number; limit?: number }) => {
    const sp = new URLSearchParams();
    sp.append("since_id", String(params?.since_id ?? 0));
    sp.append("limit", String(params?.limit ?? 50));
    return request<AppAlertsResponse>(`/api/v1/alerts?${sp.toString()}`);
  },

  markAppAlertsRead: (upToId?: number) =>
    request<{ updated: number }>("/api/v1/alerts/read", {
      method: "POST",
      body: JSON.stringify(upToId !== undefined ? { up_to_id: upToId } : {}),
    }),

  ackAppAlert: (id: number) =>
    request<{ acked: boolean; id: number }>(`/api/v1/alerts/${id}/ack`, {
      method: "POST",
    }),

  deleteAppAlert: (id: number) =>
    request<{ deleted: boolean; id: number }>(`/api/v1/alerts/${id}`, {
      method: "DELETE",
    }),

  clearAppAlerts: (readOnly = false) =>
    request<{ deleted_count: number }>(
      `/api/v1/alerts${readOnly ? "?read_only=true" : ""}`,
      { method: "DELETE" }
    ),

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
      timeoutMs: 30_000,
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

  getRiskStatus: () => request<RiskStatus>("/api/v1/copytrade/risk"),

  getAppSnapshot: () => request<AppSnapshot>("/api/v1/app/snapshot"),

  getRuntimeSettings: () => request<RuntimeSettings>("/api/v1/settings"),

  updateRuntimeSettings: (payload: Partial<RuntimeSettings>) =>
    request<RuntimeSettings>("/api/v1/settings", {
      method: "PUT",
      body: JSON.stringify(payload),
    }),

  getSystemDiagnostics: () => request<SystemDiagnostics>("/api/v1/system/diagnostics"),

  checkAppUpdate: (force = false) =>
    request<AppUpdateInfo>(`/api/v1/system/app-update${force ? "?force=true" : ""}`),

  triggerManualBackup: (forceOverwrite = false) =>
    request<{ synced: boolean; r2_backup: R2BackupStatus | null }>(
      `/api/v1/system/backup${forceOverwrite ? "?force_overwrite=true" : ""}`,
      {
        method: "POST",
      }
    ),

  getSystemConfig: () => request<RuntimeConfigResponse>("/api/v1/system/config"),

  updateSystemConfig: (payload: RuntimeConfigUpdatePayload) =>
    request<RuntimeConfigResponse>("/api/v1/system/config", {
      method: "PUT",
      body: JSON.stringify(payload),
    }),

  testExchangeConfig: (payload: {
    okx_api_key?: string;
    okx_secret_key?: string;
    okx_passphrase?: string;
    okx_base_url?: string;
    binance_api_key?: string;
    binance_secret_key?: string;
    binance_futures_base_url?: string;
  }) =>
    request<ExchangeTestResponse>("/api/v1/system/config/test-exchange", {
      method: "POST",
      body: JSON.stringify(payload),
    }),

  getDeadOutboxJobs: () => request<DeadOutboxJob[]>("/api/v1/copytrade/jobs/dead"),

  retryOutboxJob: (id: number) =>
    request<{ retried: boolean; id: number }>(`/api/v1/copytrade/jobs/${id}/retry`, {
      method: "POST",
    }),

  dismissOutboxJob: (id: number) =>
    request<{ dismissed: boolean; id: number }>(`/api/v1/copytrade/jobs/${id}`, {
      method: "DELETE",
    }),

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

  setCopyTradeTarget: (traderId: number, enabled: boolean, autoEnableEngine?: boolean) =>
    request<{
      trader_id: number;
      unique_code: string;
      enabled: boolean;
      copytrade_enabled: boolean;
      target_trader_codes: string[];
    }>(`/api/v1/copytrade/targets/${traderId}`, {
      method: "PUT",
      body: JSON.stringify({
        enabled,
        ...(autoEnableEngine !== undefined ? { auto_enable_engine: autoEnableEngine } : {}),
      }),
    }),

  getTraderCopyRules: () => request<TraderCopyRule[]>("/api/v1/copytrade/trader-rules"),

  upsertTraderCopyRule: (traderId: number, payload: TraderCopyRule) =>
    request<TraderCopyRule>(`/api/v1/copytrade/trader-rules/${traderId}`, {
      method: "PUT",
      body: JSON.stringify(payload),
    }),

  deleteTraderCopyRule: (traderId: number) =>
    request<{ deleted: boolean; trader_id: number }>(
      `/api/v1/copytrade/trader-rules/${traderId}`,
      { method: "DELETE" }
    ),

  getMartinSlots: () => request<MartinSlotSummary[]>("/api/v1/martin/slots"),

  createMartinSlot: (cfg: MartinSlotConfig) =>
    request<MartinSlotSummary>("/api/v1/martin/slots", {
      method: "POST",
      body: JSON.stringify(cfg),
    }),

  updateMartinSlot: (slotId: string, cfg: MartinSlotConfig) =>
    request<MartinSlotSummary>(`/api/v1/martin/slots/${encodeURIComponent(slotId)}`, {
      method: "PUT",
      body: JSON.stringify(cfg),
    }),

  deleteMartinSlot: (slotId: string) =>
    request<{ deleted: boolean; slot_id: string }>(
      `/api/v1/martin/slots/${encodeURIComponent(slotId)}`,
      { method: "DELETE" }
    ),

  runMartinBacktest: (payload: MartinBacktestRequest) =>
    request<MartinBacktestResult>("/api/v1/martin/backtest", {
      method: "POST",
      body: JSON.stringify(payload),
    }),

  getMartinState: (slot?: string) =>
    request<MartinDashboardState>(
      slot
        ? `/api/v1/martin/state?slot=${encodeURIComponent(slot)}`
        : "/api/v1/martin/state"
    ),

  getMartinKlines: (interval = "1h", limit = 200, slot?: string) => {
    const qs = new URLSearchParams({ interval, limit: String(limit) });
    if (slot) qs.set("slot", slot);
    return request<MartinKlineBar[]>(`/api/v1/martin/klines?${qs.toString()}`);
  },

  pauseMartin: (slot?: string) =>
    request<{ paused: boolean }>(
      slot
        ? `/api/v1/martin/pause?slot=${encodeURIComponent(slot)}`
        : "/api/v1/martin/pause",
      { method: "POST" }
    ),

  resumeMartin: (slot?: string) =>
    request<{ paused: boolean }>(
      slot
        ? `/api/v1/martin/resume?slot=${encodeURIComponent(slot)}`
        : "/api/v1/martin/resume",
      { method: "POST" }
    ),

  emergencyCloseMartin: (slot?: string) =>
    request<{
      symbol: string;
      cancelled_orders: number;
      closed_qty: string;
      close_price: string;
      paused: boolean;
    }>(
      slot
        ? `/api/v1/martin/emergency-close?slot=${encodeURIComponent(slot)}`
        : "/api/v1/martin/emergency-close",
      { method: "POST" }
    ),

  getPlugins: () => request<PluginItem[]>("/api/v1/plugins"),

  updatePlugin: (id: string, payload: PluginUpdatePayload) =>
    request<PluginItem>(`/api/v1/plugins/${encodeURIComponent(id)}`, {
      method: "PUT",
      body: JSON.stringify(payload),
    }),

  getAnalyticsOverview: (days = 30) =>
    request<AnalyticsOverview>(`/api/v1/analytics/overview?days=${days}`),

  getTraderScores: (days = 30) =>
    request<TraderScoreCard[]>(`/api/v1/analytics/traders?days=${days}`),

  getPriceAlerts: (symbol?: string, includeTriggered = false) => {
    const qs = new URLSearchParams();
    if (symbol) qs.set("symbol", symbol);
    if (includeTriggered) qs.set("include_triggered", "true");
    const suffix = qs.toString() ? `?${qs.toString()}` : "";
    return request<PriceAlertItem[]>(`/api/v1/price-alerts${suffix}`);
  },

  createPriceAlert: (payload: {
    symbol: string;
    condition: "ABOVE" | "BELOW";
    target_price: string | number;
    note?: string;
  }) =>
    request<PriceAlertItem>("/api/v1/price-alerts", {
      method: "POST",
      body: JSON.stringify(payload),
    }),

  deletePriceAlert: (id: number) =>
    request<{ deleted: boolean; id: number }>(`/api/v1/price-alerts/${id}`, {
      method: "DELETE",
    }),

  getFundingRates: (limit = 12, thresholdPct?: number) => {
    const qs = new URLSearchParams({ limit: String(limit) });
    if (thresholdPct !== undefined) qs.set("threshold_pct", String(thresholdPct));
    return request<FundingRadarSnapshot>(`/api/v1/funding-rates?${qs.toString()}`);
  },

  getR2Snapshots: () => request<R2SnapshotsResponse>("/api/v1/system/backups"),

  rollbackR2Snapshot: (key: string) =>
    request<{
      rolled_back_key: string;
      restored_bytes: number;
      tables_restored: number;
      sha256: string;
    }>("/api/v1/system/backups/rollback", {
      method: "POST",
      body: JSON.stringify({ key }),
    }),

  getExecutionVenues: () => request<ExecutionVenuesResponse>("/api/v1/execution/venues"),
};
