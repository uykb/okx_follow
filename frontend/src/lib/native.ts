import { Capacitor } from "@capacitor/core";
import { Haptics, ImpactStyle } from "@capacitor/haptics";
import { Preferences } from "@capacitor/preferences";
import { StatusBar, Style } from "@capacitor/status-bar";

const API_BASE_KEY = "okx_api_base";
const AUTH_TOKEN_KEY = "okx_auth_token";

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
    await StatusBar.setOverlaysWebView({ overlay: false });
    await StatusBar.setStyle({ style: theme === "dark" ? Style.Dark : Style.Light });
    await StatusBar.setBackgroundColor({ color: theme === "dark" ? "#0b0e11" : "#f7f8fa" });
  } catch {
    // ignore on unsupported WebViews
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
