import { Capacitor, registerPlugin } from "@capacitor/core";
import { Haptics, ImpactStyle } from "@capacitor/haptics";
import { Preferences } from "@capacitor/preferences";
import { StatusBar, Style } from "@capacitor/status-bar";

interface AlertBridgePlugin {
  setSystemBarTheme(options: { dark: boolean }): Promise<{ ok: boolean }>;
  startAlertService(options: {
    apiBase: string;
    token: string;
  }): Promise<{ running: boolean; permissionGranted?: boolean }>;
  stopAlertService(): Promise<{ running: boolean }>;
  getAlertStatus(): Promise<{
    enabled: boolean;
    running: boolean;
    permissionGranted: boolean;
    lastAlertId: number;
  }>;
}

const AlertBridge = registerPlugin<AlertBridgePlugin>("AlertBridge");

const API_BASE_KEY = "okx_api_base";
const AUTH_TOKEN_KEY = "okx_auth_token";
const ALERTS_ENABLED_KEY = "okx_native_alerts_enabled";

let cachedApiBase: string = normalizeApiBase(import.meta.env.VITE_API_BASE || "");
let cachedAuthToken: string | null = null;

export function isNativeApp(): boolean {
  try {
    return Capacitor.isNativePlatform();
  } catch {
    return false;
  }
}

export function normalizeApiBase(raw: string): string {
  return raw.trim().replace(/\/+$/, "");
}

export async function hydrateNativeStorage(): Promise<void> {
  const envDefault = normalizeApiBase(import.meta.env.VITE_API_BASE || "");
  try {
    if (isNativeApp()) {
      const [baseRes, tokenRes] = await Promise.all([
        Preferences.get({ key: API_BASE_KEY }),
        Preferences.get({ key: AUTH_TOKEN_KEY }),
      ]);
      cachedApiBase = normalizeApiBase(baseRes.value || envDefault);
      cachedAuthToken = tokenRes.value?.trim() || null;
      return;
    }
    const localBase = localStorage.getItem(API_BASE_KEY);
    const localToken = localStorage.getItem(AUTH_TOKEN_KEY);
    cachedApiBase = normalizeApiBase(localBase || envDefault);
    cachedAuthToken = localToken?.trim() || null;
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
      if (cleaned) {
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
  try {
    await StatusBar.setOverlaysWebView({ overlay: false });
    await StatusBar.setStyle({ style: theme === "dark" ? Style.Dark : Style.Light });
    await StatusBar.setBackgroundColor({ color: theme === "dark" ? "#0b0e11" : "#f7f8fa" });
  } catch {
    // ignore on unsupported WebViews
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
