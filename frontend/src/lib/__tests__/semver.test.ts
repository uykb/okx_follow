import { describe, expect, it } from "vitest";
import { compareSemver } from "@/lib/semver";

describe("compareSemver", () => {
  it("compares standard major.minor.patch versions numerically", () => {
    expect(compareSemver("1.0.0", "1.0.0")).toBe(0);
    expect(compareSemver("2.0.0", "1.9.9")).toBeGreaterThan(0);
    expect(compareSemver("1.10.0", "1.2.0")).toBeGreaterThan(0);
    expect(compareSemver("1.2.3", "1.2.4")).toBeLessThan(0);
  });

  it("handles leading v/V prefixes and surrounding whitespace", () => {
    expect(compareSemver("v1.2.3", "1.2.3")).toBe(0);
    expect(compareSemver("V2.0.0", "v1.9.9")).toBeGreaterThan(0);
    expect(compareSemver("  v0.7.2  ", "0.7.1")).toBeGreaterThan(0);
  });

  it("ignores prerelease suffixes after hyphen", () => {
    expect(compareSemver("1.2.3-beta.1", "1.2.3")).toBe(0);
    expect(compareSemver("v1.3.0-rc.1", "1.2.9")).toBeGreaterThan(0);
    expect(compareSemver("1.2.0-alpha", "1.2.1-alpha")).toBeLessThan(0);
  });

  it("compares versions with unequal segment counts by zero-padding", () => {
    expect(compareSemver("1.2", "1.2.0")).toBe(0);
    expect(compareSemver("1.2.0.0", "1.2")).toBe(0);
    expect(compareSemver("1.2.1", "1.2")).toBeGreaterThan(0);
    expect(compareSemver("1.2", "1.2.1")).toBeLessThan(0);
  });

  it("handles invalid or empty inputs gracefully", () => {
    expect(compareSemver("", "0.0.0")).toBe(0);
    expect(compareSemver("invalid", "0.0.0")).toBe(0);
    expect(compareSemver("1.0.0", "invalid")).toBeGreaterThan(0);
    expect(compareSemver("v", "0.1.0")).toBeLessThan(0);
    expect(compareSemver("1.abc.3", "1.0.3")).toBe(0);
    expect(compareSemver(undefined as unknown as string, "0.0.0")).toBe(0);
  });
});
