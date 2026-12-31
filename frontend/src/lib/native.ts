import { Capacitor, registerPlugin, type PluginListenerHandle } from "@capacitor/core";
import { Haptics, ImpactStyle } from "@capacitor/haptics";
import { Preferences } from "@capacitor/preferences";

export interface AlertServiceStatus {
  enabled: boolean;
  running: boolean;
  permissionGranted: boolean;
  lastAlertId: number;
  lastHttpCode: number;
  lastError: string;
  ignoringBatteryOptimizations: boolean;
}

export interface SecurityPrefs {
  biometricAvailable: boolean;
  biometricEnabled: boolean;
  privacyScreenEnabled: boolean;
}

export interface AppInfo {
  versionName: string;
  versionCode: number;
  packageName: string;
  abi?: string;
  ignoringBatteryOptimizations: boolean;
}

export interface BiometricAuthResult {
  authenticated: boolean;
  reason?: string;
}

export interface DiagnosticsSummaryResult {
  summary: string;
  crashCount: number;
  logLines: number;
}

export interface ExportDiagnosticsResult {
  exported: boolean;
  summary: string;
}

export interface ApkInstallResult {
  started: boolean;
  needsInstallPermission?: boolean;
  error?: string;
}

export interface ApkDownloadProgress {
  stage: "downloading" | "verifying" | "installing" | "error";
  downloadedBytes: number;
  totalBytes: number;
  percent: number;
  message?: string;
}

interface AlertBridgePlugin {
  setSystemBarTheme(options: { dark: boolean }): Promise<{ ok: boolean }>;
  saveSecureToken(options: { token: string }): Promise<{ ok: boolean }>;
  getSecureToken(): Promise<{ token: string | null }>;
  clearSecureToken(): Promise<{ ok: boolean }>;
  getDevicePublicKey(): Promise<{ publicKey: string }>;
  signDeviceChallenge(options: {
    challenge: string;
  }): Promise<{ publicKey: string; signature: string }>;
  deleteDeviceKey(): Promise<{ ok: boolean }>;
  startAlertService(options: {
    apiBase: string;
    token: string;
  }): Promise<{ running: boolean; permissionGranted?: boolean }>;
  stopAlertService(): Promise<{ running: boolean }>;
  getAlertStatus(): Promise<AlertServiceStatus>;
  setPrivacyScreen(options: { enabled: boolean }): Promise<{ enabled: boolean }>;
  getSecurityPrefs(): Promise<SecurityPrefs>;
  setBiometricLock(options: { enabled: boolean }): Promise<{ enabled: boolean }>;
  authenticateBiometric(options: {
    title?: string;
    subtitle?: string;
  }): Promise<BiometricAuthResult>;
  getAppInfo(): Promise<AppInfo>;
  openBatterySettings(options?: {
    mode?: "request" | "app_details";
  }): Promise<{
    ok: boolean;
    usedDirectDialog?: boolean;
    ignoringBatteryOptimizations?: boolean;
  }>;
  consumePendingRoute(): Promise<{ route: string | null }>;
  getDiagnosticsSummary(): Promise<DiagnosticsSummaryResult>;
  exportDiagnostics(): Promise<ExportDiagnosticsResult>;
  downloadAndInstallApk(options: {
    apkUrl: string;
    expectedSha256?: string;
    authToken?: string;
    expectedSizeBytes?: number;
  }): Promise<ApkInstallResult>;
  openExternalUrl(options: { url: string }): Promise<{ opened: boolean }>;
  readClipboard(): Promise<{ text: string }>;
  addListener(
    eventName: "deepLink",
    listenerFunc: (event: { route: string }) => void
  ): Promise<PluginListenerHandle>;
  addListener(
    eventName: "authExpired",
    listenerFunc: () => void
  ): Promise<PluginListenerHandle>;
  addListener(
    eventName: "apkDownloadProgress",
    listenerFunc: (event: ApkDownloadProgress) => void
  ): Promise<PluginListenerHandle>;
}

const AlertBridge = registerPlugin<AlertBridgePlugin>("AlertBridge");

const API_BASE_KEY = "okx_api_base";
const AUTH_TOKEN_KEY = "okx_auth_token";
const ALERTS_ENABLED_KEY = "okx_native_alerts_enabled";
const AUTO_CHECK_UPDATE_KEY = "okx_auto_check_update";
const DEVICE_ID_KEY = "okx_device_id";

export const WEB_APP_VERSION =
  (import.meta.env.VITE_APP_VERSION as string | undefined) || "0.9.10";

let cachedApiBase: string = normalizeApiBase(import.meta.env.VITE_API_BASE || "");
let cachedAuthToken: string | null = null;
let cachedDeviceId: string | null = null;
let cachedAppVersion: string = WEB_APP_VERSION;

export function isNativeApp(): boolean {
  try {
    return Capacitor.isNativePlatform();
  } catch {
    return false;
  }
}

export function getAppPlatform(): string {
  if (!isNativeApp()) return "web";
  try {
    return Capacitor.getPlatform() || "android";
  } catch {
    return "android";
  }
}

export function normalizeApiBase(raw: string): string {
  return raw.trim().replace(/\/+$/, "");
}

function generateDeviceId(): string {
  try {
    if (typeof crypto !== "undefined" && typeof crypto.randomUUID === "function") {
      return crypto.randomUUID();
    }
  } catch {
    // ignore randomUUID errors
  }
  return `dev-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 10)}`;
}

export function getOrCreateDeviceId(): string {
  if (cachedDeviceId) return cachedDeviceId;
  const generated = generateDeviceId();
  cachedDeviceId = generated;
  if (isNativeApp()) {
    void Preferences.set({ key: DEVICE_ID_KEY, value: generated }).catch(() => {});
  } else {
    try {
      localStorage.setItem(DEVICE_ID_KEY, generated);
    } catch {
      // ignore storage errors
    }
  }
  return generated;
}

export function getNativePlatform(): "ios" | "android" | "web" {
  if (!isNativeApp()) return "web";
  try {
    const p = Capacitor.getPlatform();
    if (p === "ios") return "ios";
    if (p === "android") return "android";
    return "android";
  } catch {
    return "android";
  }
}

export function getDeviceName(): string {
  const ua = typeof navigator !== "undefined" ? navigator.userAgent || "" : "";
  if (isNativeApp()) {
    if (getNativePlatform() === "ios") {
      return /iPad/i.test(ua) ? "iPad (App)" : "iPhone (App)";
    }
    const androidModelMatch = ua.match(/Android\s+[\d.]+;\s*([^;)]+?)(?:\s+Build\/|\))/i);
    if (androidModelMatch?.[1]) {
      const model = androidModelMatch[1].replace(/[^\x20-\x7E]/g, "").trim();
      if (model && model.toLowerCase() !== "wv") {
        return `${model} (App)`.slice(0, 64);
      }
    }
    return "Android App";
  }
  if (/iPhone/i.test(ua)) return "iPhone Web";
  if (/iPad/i.test(ua)) return "iPad Web";
  if (/Android/i.test(ua)) return "Android Web";
  if (/Windows/i.test(ua)) return "Windows Browser";
  if (/Macintosh|Mac OS X/i.test(ua)) return "macOS Browser";
  if (/Linux/i.test(ua)) return "Linux Browser";
  return "Web Browser";
}

export function getCachedAppVersion(): string {
  return cachedAppVersion;
}

export async function hydrateNativeStorage(): Promise<void> {
  const envDefault = normalizeApiBase(import.meta.env.VITE_API_BASE || "");
  try {
    if (isNativeApp()) {
      const [baseRes, legacyTokenRes, deviceRes] = await Promise.all([
        Preferences.get({ key: API_BASE_KEY }),
        Preferences.get({ key: AUTH_TOKEN_KEY }),
        Preferences.get({ key: DEVICE_ID_KEY }),
      ]);
      cachedApiBase = normalizeApiBase(baseRes.value || envDefault);

      if (deviceRes.value?.trim()) {
        cachedDeviceId = deviceRes.value.trim();
      } else {
        const created = generateDeviceId();
        cachedDeviceId = created;
        await Preferences.set({ key: DEVICE_ID_KEY, value: created }).catch(() => {});
      }

      // Secure token store is primary on native; transparently migrate legacy Preferences token.
      const legacyToken = legacyTokenRes.value?.trim() || null;
      let secureLoaded = false;
      try {
        const secureRes = await AlertBridge.getSecureToken();
        const secureToken = secureRes?.token?.trim() || null;
        if (secureToken) {
          cachedAuthToken = secureToken;
          secureLoaded = true;
          if (legacyToken) {
            await Preferences.remove({ key: AUTH_TOKEN_KEY }).catch(() => {});
          }
        } else if (legacyToken) {
          await AlertBridge.saveSecureToken({ token: legacyToken });
          await Preferences.remove({ key: AUTH_TOKEN_KEY }).catch(() => {});
          cachedAuthToken = legacyToken;
          secureLoaded = true;
        } else {
          cachedAuthToken = null;
          secureLoaded = true;
        }
      } catch {
        secureLoaded = false;
      }

      if (!secureLoaded) {
        cachedAuthToken = legacyToken;
      }

      try {
        const info = await AlertBridge.getAppInfo();
        if (info?.versionName) {
          cachedAppVersion = info.versionName;
        }
      } catch {
        // ignore if plugin method unavailable
      }
      return;
    }

    const localBase = localStorage.getItem(API_BASE_KEY);
    const localToken = localStorage.getItem(AUTH_TOKEN_KEY);
    const localDevice = localStorage.getItem(DEVICE_ID_KEY);
    cachedApiBase = normalizeApiBase(localBase || envDefault);
    cachedAuthToken = localToken?.trim() || null;
    if (localDevice?.trim()) {
      cachedDeviceId = localDevice.trim();
    } else {
      const created = generateDeviceId();
      cachedDeviceId = created;
      localStorage.setItem(DEVICE_ID_KEY, created);
    }
  } catch {
    cachedApiBase = envDefault;
  }
}

export function getStoredApiBase(): string {
  return cachedApiBase;
}

export async function setStoredApiBase(url: string): Promise<void> {
  const normalized = normalizeApiBase(url);
  cachedApiBase = normalized;
  try {
    if (isNativeApp()) {
      if (normalized) {
        await Preferences.set({ key: API_BASE_KEY, value: normalized });
      } else {
        await Preferences.remove({ key: API_BASE_KEY });
      }
      return;
    }
    if (normalized) {
      localStorage.setItem(API_BASE_KEY, normalized);
    } else {
      localStorage.removeItem(API_BASE_KEY);
    }
  } catch {
    // ignore storage errors
  }
}

export function getStoredAuthToken(): string | null {
  return cachedAuthToken;
}

export async function setStoredAuthToken(token: string | null): Promise<void> {
  const cleaned = token?.trim() || null;
  cachedAuthToken = cleaned;
  try {
    if (isNativeApp()) {
      let secureSaved = false;
      try {
        if (cleaned) {
          await AlertBridge.saveSecureToken({ token: cleaned });
        } else {
          await AlertBridge.clearSecureToken();
        }
        secureSaved = true;
      } catch {
        secureSaved = false;
      }

      if (secureSaved) {
        await Preferences.remove({ key: AUTH_TOKEN_KEY }).catch(() => {});
      } else if (cleaned) {
        await Preferences.set({ key: AUTH_TOKEN_KEY, value: cleaned });
      } else {
        await Preferences.remove({ key: AUTH_TOKEN_KEY });
      }
      return;
    }
    if (cleaned) {
      localStorage.setItem(AUTH_TOKEN_KEY, cleaned);
    } else {
      localStorage.removeItem(AUTH_TOKEN_KEY);
    }
  } catch {
    // ignore storage errors
  }
}

export async function syncNativeStatusBar(theme: "light" | "dark"): Promise<void> {
  if (!isNativeApp()) return;
  try {
    await AlertBridge.setSystemBarTheme({ dark: theme === "dark" });
  } catch {
    // ignore if native bridge is unavailable
  }
}

export async function getNativeAlertsEnabled(): Promise<boolean> {
  if (!isNativeApp()) return false;
  try {
    const res = await Preferences.get({ key: ALERTS_ENABLED_KEY });
    if (res.value === null || res.value === undefined) return true;
    return res.value !== "false";
  } catch {
    return true;
  }
}

export async function setNativeAlertsEnabled(enabled: boolean): Promise<void> {
  if (!isNativeApp()) return;
  try {
    await Preferences.set({ key: ALERTS_ENABLED_KEY, value: enabled ? "true" : "false" });
  } catch {
    // ignore storage errors
  }
}

export async function startNativeAlertService(): Promise<{
  running: boolean;
  permissionGranted?: boolean;
}> {
  if (!isNativeApp()) return { running: false };
  const apiBase = getStoredApiBase();
  const token = getStoredAuthToken();
  if (!apiBase || !token) return { running: false };
  try {
    return await AlertBridge.startAlertService({ apiBase, token });
  } catch {
    return { running: false };
  }
}

export async function stopNativeAlertService(): Promise<void> {
  if (!isNativeApp()) return;
  try {
    await AlertBridge.stopAlertService();
  } catch {
    // ignore bridge errors
  }
}

export async function getAlertServiceStatus(): Promise<AlertServiceStatus> {
  const fallback: AlertServiceStatus = {
    enabled: false,
    running: false,
    permissionGranted: false,
    lastAlertId: 0,
    lastHttpCode: 0,
    lastError: "",
    ignoringBatteryOptimizations: false,
  };
  if (!isNativeApp()) return fallback;
  try {
    const status = await AlertBridge.getAlertStatus();
    return {
      ...fallback,
      ...status,
    };
  } catch {
    return {
      ...fallback,
      lastError: "原生提醒服务桥接不可用",
    };
  }
}

export async function getAppInfo(): Promise<AppInfo> {
  const fallback: AppInfo = {
    versionName: cachedAppVersion || WEB_APP_VERSION,
    versionCode: 0,
    packageName: isNativeApp() ? "com.uykb.okxsentinel" : "web",
    ignoringBatteryOptimizations: false,
  };
  if (!isNativeApp()) return fallback;
  try {
    const info = await AlertBridge.getAppInfo();
    if (info?.versionName) {
      cachedAppVersion = info.versionName;
    }
    return { ...fallback, ...info };
  } catch {
    return fallback;
  }
}

export async function getSecurityPrefs(): Promise<SecurityPrefs> {
  const fallback: SecurityPrefs = {
    biometricAvailable: false,
    biometricEnabled: false,
    privacyScreenEnabled: false,
  };
  if (!isNativeApp()) return fallback;
  try {
    const prefs = await AlertBridge.getSecurityPrefs();
    return { ...fallback, ...prefs };
  } catch {
    return fallback;
  }
}

export async function setBiometricLock(enabled: boolean): Promise<{ enabled: boolean }> {
  if (!isNativeApp()) return { enabled: false };
  try {
    return await AlertBridge.setBiometricLock({ enabled });
  } catch {
    return { enabled: false };
  }
}

export async function setPrivacyScreen(enabled: boolean): Promise<{ enabled: boolean }> {
  if (!isNativeApp()) return { enabled: false };
  try {
    return await AlertBridge.setPrivacyScreen({ enabled });
  } catch {
    return { enabled: false };
  }
}

export async function authenticateBiometric(options?: {
  title?: string;
  subtitle?: string;
}): Promise<BiometricAuthResult> {
  if (!isNativeApp()) {
    return { authenticated: true, reason: "web" };
  }
  try {
    return await AlertBridge.authenticateBiometric({
      title: options?.title || "身份验证",
      subtitle: options?.subtitle || "请验证生物识别以继续操作",
    });
  } catch (err: any) {
    return { authenticated: false, reason: err?.message || "生物识别校验失败" };
  }
}

export async function confirmBiometricIfEnabled(
  title: string,
  subtitle: string
): Promise<BiometricAuthResult> {
  if (!isNativeApp()) {
    return { authenticated: true, reason: "web" };
  }
  const prefs = await getSecurityPrefs();
  if (!prefs.biometricEnabled || !prefs.biometricAvailable) {
    return { authenticated: true, reason: "disabled" };
  }
  return authenticateBiometric({ title, subtitle });
}

export async function openBatterySettings(
  mode: "request" | "app_details" = "request"
): Promise<{
  ok: boolean;
  usedDirectDialog?: boolean;
  ignoringBatteryOptimizations?: boolean;
}> {
  if (!isNativeApp()) return { ok: false };
  try {
    return await AlertBridge.openBatterySettings({ mode });
  } catch {
    return { ok: false };
  }
}

export async function consumePendingRoute(): Promise<string | null> {
  if (!isNativeApp()) return null;
  try {
    const res = await AlertBridge.consumePendingRoute();
    const route = res?.route?.trim();
    return route || null;
  } catch {
    return null;
  }
}

export function onNativeDeepLink(cb: (route: string) => void): () => void {
  if (!isNativeApp()) return () => {};
  let disposed = false;
  let listenerHandle: PluginListenerHandle | null = null;

  AlertBridge.addListener("deepLink", (event) => {
    const route = event?.route?.trim();
    if (!disposed && route) {
      cb(route);
    }
  })
    .then((handle) => {
      if (disposed) {
        void handle.remove();
      } else {
        listenerHandle = handle;
      }
    })
    .catch(() => {
      // ignore if native listener unavailable
    });

  return () => {
    disposed = true;
    if (listenerHandle) {
      void listenerHandle.remove();
      listenerHandle = null;
    }
  };
}

export async function triggerHapticImpact(
  style: "light" | "medium" | "heavy" = "medium"
): Promise<void> {
  if (!isNativeApp()) return;
  try {
    const impact =
      style === "heavy"
        ? ImpactStyle.Heavy
        : style === "light"
        ? ImpactStyle.Light
        : ImpactStyle.Medium;
    await Haptics.impact({ style: impact });
  } catch {
    // ignore haptic errors
  }
}

export async function getDiagnosticsSummary(): Promise<DiagnosticsSummaryResult> {
  if (!isNativeApp()) {
    return { summary: "Web 环境无原生崩溃日志", crashCount: 0, logLines: 0 };
  }
  try {
    return await AlertBridge.getDiagnosticsSummary();
  } catch {
    return { summary: "原生诊断桥接不可用", crashCount: 0, logLines: 0 };
  }
}

export async function exportDiagnostics(): Promise<ExportDiagnosticsResult> {
  if (!isNativeApp()) {
    return { exported: false, summary: "仅 Android App 支持导出原生诊断日志" };
  }
  try {
    return await AlertBridge.exportDiagnostics();
  } catch (err: any) {
    return { exported: false, summary: err?.message || "导出诊断日志失败" };
  }
}

export async function downloadAndInstallApk(options: {
  apkUrl: string;
  expectedSha256?: string;
  authToken?: string;
  expectedSizeBytes?: number;
}): Promise<ApkInstallResult> {
  if (!isNativeApp()) {
    return { started: false, error: "仅 Android App 支持应用内下载安装" };
  }
  try {
    return await AlertBridge.downloadAndInstallApk(options);
  } catch (err: any) {
    return { started: false, error: err?.message || "启动 APK 下载失败" };
  }
}

export function onApkDownloadProgress(cb: (progress: ApkDownloadProgress) => void): () => void {
  if (!isNativeApp()) return () => {};
  let disposed = false;
  let listenerHandle: PluginListenerHandle | null = null;

  AlertBridge.addListener("apkDownloadProgress", (event) => {
    if (!disposed && event) {
      cb(event);
    }
  })
    .then((handle) => {
      if (disposed) {
        void handle.remove();
      } else {
        listenerHandle = handle;
      }
    })
    .catch(() => {
      // ignore if native listener unavailable
    });

  return () => {
    disposed = true;
    if (listenerHandle) {
      void listenerHandle.remove();
      listenerHandle = null;
    }
  };
}

export async function getAutoCheckUpdateEnabled(): Promise<boolean> {
  if (isNativeApp()) {
    try {
      const { value } = await Preferences.get({ key: AUTO_CHECK_UPDATE_KEY });
      if (value === null || value === undefined || value === "") return true;
      return value === "1" || value === "true";
    } catch {
      return true;
    }
  }
  try {
    const raw = window.localStorage.getItem(AUTO_CHECK_UPDATE_KEY);
    if (raw === null || raw === "") return true;
    return raw === "1" || raw === "true";
  } catch {
    return true;
  }
}

export async function setAutoCheckUpdateEnabled(enabled: boolean): Promise<void> {
  const str = enabled ? "1" : "0";
  if (isNativeApp()) {
    try {
      await Preferences.set({ key: AUTO_CHECK_UPDATE_KEY, value: str });
    } catch {
      // ignore
    }
  }
  try {
    window.localStorage.setItem(AUTO_CHECK_UPDATE_KEY, str);
  } catch {
    // ignore
  }
}

export function onNativeAuthExpired(cb: () => void): () => void {
  if (!isNativeApp()) return () => {};
  let disposed = false;
  let listenerHandle: PluginListenerHandle | null = null;

  AlertBridge.addListener("authExpired", () => {
    if (!disposed) {
      cb();
    }
  })
    .then((handle) => {
      if (disposed) {
        void handle.remove();
      } else {
        listenerHandle = handle;
      }
    })
    .catch(() => {
      // ignore if native listener unavailable
    });

  return () => {
    disposed = true;
    if (listenerHandle) {
      void listenerHandle.remove();
      listenerHandle = null;
    }
  };
}

export async function openTrollStoreInstall(ipaUrl: string): Promise<boolean> {
  const trimmed = ipaUrl.trim();
  if (!trimmed) return false;
  const trollUrl = trimmed.startsWith("apple-magnifier://")
    ? trimmed
    : `apple-magnifier://install?url=${encodeURIComponent(trimmed)}`;
  if (isNativeApp()) {
    try {
      const res = await AlertBridge.openExternalUrl({ url: trollUrl });
      return Boolean(res?.opened);
    } catch {
      return false;
    }
  }
  window.open(trollUrl, "_blank", "noopener,noreferrer");
  return true;
}

export async function openExternalUrl(url: string): Promise<void> {
  const trimmed = url.trim();
  if (!trimmed) return;
  if (isNativeApp()) {
    try {
      await AlertBridge.openExternalUrl({ url: trimmed });
      return;
    } catch {
      // fallback to window.open below
    }
  }
  window.open(trimmed, "_blank", "noopener,noreferrer");
}

export async function readClipboardText(): Promise<string> {
  if (isNativeApp()) {
    const res = await AlertBridge.readClipboard();
    return res?.text ?? "";
  }
  if (navigator.clipboard?.readText) {
    return (await navigator.clipboard.readText()) ?? "";
  }
  throw new Error("UNSUPPORTED");
}

export async function getNativeDevicePublicKey(): Promise<string> {
  const res = await AlertBridge.getDevicePublicKey();
  if (!res?.publicKey) {
    throw new Error("未能获取设备公钥");
  }
  return res.publicKey;
}

export async function signNativeDeviceChallenge(
  challenge: string
): Promise<{ publicKey: string; signature: string }> {
  const res = await AlertBridge.signDeviceChallenge({ challenge });
  if (!res?.publicKey || !res?.signature) {
    throw new Error("设备签名失败");
  }
  return res;
}

export async function deleteNativeDeviceKey(): Promise<void> {
  await AlertBridge.deleteDeviceKey();
}
