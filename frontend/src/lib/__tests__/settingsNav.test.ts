import { beforeEach, describe, expect, it } from "vitest";
import {
  consumeReturnScrollY,
  DEFAULT_RETURN_PATH,
  getLastNonSettingsRoute,
  getRouteLabel,
  getSettingsReturnTarget,
  isReturnablePath,
  isSettingsPath,
  rememberNonSettingsRoute,
  resetSettingsNavStateForTest,
  resolveSettingsExitAction,
  saveReturnScrollY,
} from "@/lib/settingsNav";

describe("settingsNav helpers", () => {
  beforeEach(() => {
    resetSettingsNavStateForTest();
  });

  it("identifies settings paths correctly", () => {
    expect(isSettingsPath("/settings")).toBe(true);
    expect(isSettingsPath("/settings/")).toBe(true);
    expect(isSettingsPath("/settings/security")).toBe(true);
    expect(isSettingsPath("/")).toBe(false);
    expect(isSettingsPath("/positions")).toBe(false);
    expect(isSettingsPath("/settings-other")).toBe(false);
  });

  it("filters non-returnable paths", () => {
    expect(isReturnablePath("/")).toBe(true);
    expect(isReturnablePath("/copytrade?tab=orders")).toBe(true);
    expect(isReturnablePath("/positions#top")).toBe(true);
    expect(isReturnablePath("/settings")).toBe(false);
    expect(isReturnablePath("/settings/profile?x=1")).toBe(false);
    expect(isReturnablePath("/login")).toBe(false);
    expect(isReturnablePath("/login?from=/martin")).toBe(false);
    expect(isReturnablePath("")).toBe(false);
    expect(isReturnablePath("https://example.com")).toBe(false);
  });

  it("prioritizes location.state.from over remembered route and default", () => {
    expect(getLastNonSettingsRoute()).toBe(DEFAULT_RETURN_PATH);
    expect(getSettingsReturnTarget()).toBe(DEFAULT_RETURN_PATH);

    rememberNonSettingsRoute("/copytrade", "?tab=rules");
    expect(getLastNonSettingsRoute()).toBe("/copytrade?tab=rules");
    expect(getSettingsReturnTarget()).toBe("/copytrade?tab=rules");

    // Non-returnable routes should not overwrite the remembered route
    rememberNonSettingsRoute("/settings");
    rememberNonSettingsRoute("/login");
    expect(getLastNonSettingsRoute()).toBe("/copytrade?tab=rules");

    expect(getSettingsReturnTarget({ from: "/martin?slot=2" })).toBe("/martin?slot=2");
    expect(getSettingsReturnTarget({ from: "/login" })).toBe("/copytrade?tab=rules");
    expect(getSettingsReturnTarget({ from: "/settings" })).toBe("/copytrade?tab=rules");
  });

  it("resolves settings exit action as pop or replace fallback", () => {
    rememberNonSettingsRoute("/alerts");

    expect(
      resolveSettingsExitAction({
        locationState: { from: "/positions", fromSettingsToggle: true },
        historyIdx: 2,
      })
    ).toEqual({ type: "pop" });

    expect(
      resolveSettingsExitAction({
        locationState: { from: "/positions", fromSettingsToggle: true },
        historyIdx: 0,
      })
    ).toEqual({ type: "replace", to: "/positions" });

    expect(
      resolveSettingsExitAction({
        locationState: { from: "/positions", fromSettingsToggle: true },
        historyIdx: undefined,
      })
    ).toEqual({ type: "replace", to: "/positions" });

    expect(
      resolveSettingsExitAction({
        locationState: { from: "/traders" },
        historyIdx: 3,
      })
    ).toEqual({ type: "replace", to: "/traders" });

    expect(
      resolveSettingsExitAction({
        locationState: undefined,
        historyIdx: 1,
      })
    ).toEqual({ type: "replace", to: "/alerts" });
  });

  it("maps known routes to concise Chinese labels", () => {
    expect(getRouteLabel("/")).toBe("总览");
    expect(getRouteLabel("/positions")).toBe("信号");
    expect(getRouteLabel("/signals?tab=1")).toBe("信号");
    expect(getRouteLabel("/traders")).toBe("交易员");
    expect(getRouteLabel("/logs")).toBe("推送");
    expect(getRouteLabel("/analytics")).toBe("归因");
    expect(getRouteLabel("/copytrade")).toBe("跟单");
    expect(getRouteLabel("/martin?slot=1")).toBe("马丁");
    expect(getRouteLabel("/alerts#latest")).toBe("提醒");
    expect(getRouteLabel("/unknown")).toBe("首页");
  });

  it("clamps and consumes saved return scroll position once", () => {
    expect(consumeReturnScrollY()).toBeNull();

    saveReturnScrollY(245.7);
    expect(consumeReturnScrollY()).toBe(246);
    expect(consumeReturnScrollY()).toBeNull();

    saveReturnScrollY(-40);
    expect(consumeReturnScrollY()).toBe(0);

    saveReturnScrollY(Number.NaN);
    expect(consumeReturnScrollY()).toBe(0);
  });
});
