import { describe, expect, it, vi } from "vitest";
import {
  canAccessMartin,
  canViewOwnerSettings,
  isOwnerUser,
  resolveInitialLoginMode,
  shouldShowGlobalPauseBanner,
  shouldShowPairingBanner,
} from "@/lib/role";
import { clearQueryCache } from "@/lib/queryCache";

describe("multi-user role & banner helpers", () => {
  it("identifies owner via is_owner flag or role fallback", () => {
    expect(isOwnerUser({ authenticated: true, is_owner: true, role: "member" })).toBe(true);
    expect(isOwnerUser({ authenticated: true, role: "owner" })).toBe(true);
    expect(isOwnerUser({ authenticated: true, is_owner: false, role: "member" })).toBe(false);
    expect(isOwnerUser(null)).toBe(false);
    expect(canViewOwnerSettings({ authenticated: true, is_owner: true })).toBe(true);
    expect(canViewOwnerSettings({ authenticated: true, is_owner: false })).toBe(false);
    expect(canAccessMartin({ authenticated: true, is_owner: true })).toBe(true);
    expect(canAccessMartin({ authenticated: true, role: "owner" })).toBe(true);
    expect(canAccessMartin({ authenticated: true, is_owner: false, role: "member" })).toBe(false);
    expect(canAccessMartin(null)).toBe(false);
  });

  it("shows PAIRING_MODE banner strictly for owner", () => {
    expect(
      shouldShowPairingBanner({
        authenticated: true,
        is_owner: true,
        pairing_mode_env_active: true,
      })
    ).toBe(true);
    expect(
      shouldShowPairingBanner({
        authenticated: true,
        is_owner: false,
        role: "member",
        pairing_mode_env_active: true,
      })
    ).toBe(false);
    expect(
      shouldShowPairingBanner({
        authenticated: true,
        is_owner: true,
        pairing_mode_env_active: false,
      })
    ).toBe(false);
  });

  it("shows Global Pause banner for all authenticated users when paused", () => {
    expect(
      shouldShowGlobalPauseBanner({
        authenticated: true,
        is_owner: false,
        global_pause: { paused: true, reason: "maintenance" },
      })
    ).toBe(true);
    expect(
      shouldShowGlobalPauseBanner({
        authenticated: true,
        is_owner: true,
        global_pause: { paused: false },
      })
    ).toBe(false);
  });

  it("resolves login mode from minimized /health response", () => {
    expect(resolveInitialLoginMode({ status: "ok", pairing_open: true })).toBe("pairing");
    expect(resolveInitialLoginMode({ status: "ok", boot_mode: "setup_required" })).toBe(
      "pairing"
    );
    expect(resolveInitialLoginMode({ status: "ok", boot_mode: "ready" })).toBe("enrollment");
    expect(resolveInitialLoginMode({ status: "ok" })).toBe("enrollment");
    expect(resolveInitialLoginMode(null)).toBe("enrollment");
  });

  it("clearQueryCache removes persisted query cache key on sign out", async () => {
    const store = new Map<string, string>([["okx_query_cache_v1", "{\"cached\":true}"]]);
    const mockStorage = {
      getItem: (k: string) => store.get(k) ?? null,
      setItem: (k: string, v: string) => {
        store.set(k, v);
      },
      removeItem: (k: string) => {
        store.delete(k);
      },
    };
    vi.stubGlobal("localStorage", mockStorage);
    vi.stubGlobal("window", { localStorage: mockStorage });
    try {
      await clearQueryCache();
      expect(store.has("okx_query_cache_v1")).toBe(false);
    } finally {
      vi.unstubAllGlobals();
    }
  });
});
