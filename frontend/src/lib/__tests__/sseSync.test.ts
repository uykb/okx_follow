import { describe, expect, it } from "vitest";
import { computeSseAwareInterval } from "../useStateDeltaSync";

describe("computeSseAwareInterval", () => {
  it("disables polling when app is inactive or query is disabled", () => {
    expect(
      computeSseAwareInterval({
        appActive: false,
        sseStatus: "degraded",
        fallbackMs: 3000,
        connectedMs: 30000,
      })
    ).toBe(false);

    expect(
      computeSseAwareInterval({
        appActive: true,
        enabled: false,
        sseStatus: "degraded",
        fallbackMs: 3000,
        connectedMs: 30000,
      })
    ).toBe(false);
  });

  it("uses connectedMs or false when SSE is connected", () => {
    expect(
      computeSseAwareInterval({
        appActive: true,
        sseStatus: "connected",
        fallbackMs: 5000,
        connectedMs: false,
      })
    ).toBe(false);

    expect(
      computeSseAwareInterval({
        appActive: true,
        sseStatus: "connected",
        fallbackMs: 5000,
      })
    ).toBe(false);

    expect(
      computeSseAwareInterval({
        appActive: true,
        sseStatus: "connected",
        fallbackMs: 3000,
        connectedMs: 45000,
      })
    ).toBe(45000);
  });

  it("falls back to fast polling when SSE is idle, connecting, or degraded", () => {
    for (const sseStatus of ["idle", "connecting", "degraded"] as const) {
      expect(
        computeSseAwareInterval({
          appActive: true,
          sseStatus,
          fallbackMs: 3000,
          connectedMs: false,
        })
      ).toBe(3000);
    }
  });
});
