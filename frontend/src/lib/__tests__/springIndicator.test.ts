import { describe, expect, it } from "vitest";
import { readIndicatorMetrics } from "@/components/motion/useSpringIndicator";

function fakeElement(rect: {
  offsetLeft: number;
  offsetTop: number;
  offsetWidth: number;
  offsetHeight: number;
}): HTMLElement {
  return rect as unknown as HTMLElement;
}

describe("readIndicatorMetrics", () => {
  it("returns null for missing elements", () => {
    expect(readIndicatorMetrics(null)).toBeNull();
    expect(readIndicatorMetrics(undefined)).toBeNull();
  });

  it("returns null for hidden or zero-sized elements", () => {
    expect(
      readIndicatorMetrics(
        fakeElement({ offsetLeft: 10, offsetTop: 4, offsetWidth: 0, offsetHeight: 40 })
      )
    ).toBeNull();
    expect(
      readIndicatorMetrics(
        fakeElement({ offsetLeft: 10, offsetTop: 4, offsetWidth: 80, offsetHeight: 0 })
      )
    ).toBeNull();
  });

  it("returns exact metrics for visible elements", () => {
    expect(
      readIndicatorMetrics(
        fakeElement({ offsetLeft: 196, offsetTop: 6, offsetWidth: 94, offsetHeight: 44 })
      )
    ).toEqual({
      left: 196,
      top: 6,
      width: 94,
      height: 44,
    });
  });
});
