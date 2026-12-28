import { describe, expect, it } from "vitest";
import {
  formatGMT8DateTime,
  formatGMT8ShortDate,
  formatGMT8Time,
  GMT8_TIMEZONE,
  parseToDate,
} from "@/lib/date";

describe("date helpers (GMT+8)", () => {
  it("uses Asia/Shanghai as the GMT+8 timezone", () => {
    expect(GMT8_TIMEZONE).toBe("Asia/Shanghai");
  });

  describe("parseToDate", () => {
    it("returns null for empty, nullish, or invalid values", () => {
      expect(parseToDate()).toBeNull();
      expect(parseToDate(null)).toBeNull();
      expect(parseToDate("")).toBeNull();
      expect(parseToDate("   ")).toBeNull();
      expect(parseToDate("not-a-date")).toBeNull();
      expect(parseToDate(new Date("invalid"))).toBeNull();
    });

    it("parses Date instances, Unix seconds, and Unix milliseconds", () => {
      const expectedMs = Date.UTC(2025, 0, 15, 16, 30, 45);
      expect(parseToDate(new Date(expectedMs))?.getTime()).toBe(expectedMs);
      expect(parseToDate(expectedMs / 1000)?.getTime()).toBe(expectedMs);
      expect(parseToDate(expectedMs)?.getTime()).toBe(expectedMs);
      expect(parseToDate(String(expectedMs / 1000))?.getTime()).toBe(expectedMs);
      expect(parseToDate(String(expectedMs))?.getTime()).toBe(expectedMs);
    });

    it("treats naive ISO strings without offset as UTC and respects explicit offsets", () => {
      expect(parseToDate("2025-01-15T16:30:45")?.toISOString()).toBe("2025-01-15T16:30:45.000Z");
      expect(parseToDate("2025-01-15T16:30:45Z")?.toISOString()).toBe("2025-01-15T16:30:45.000Z");
      expect(parseToDate("2025-01-15T18:30:45+02:00")?.toISOString()).toBe(
        "2025-01-15T16:30:45.000Z"
      );
      expect(parseToDate("2025-01-15T11:30:45-05:00")?.toISOString()).toBe(
        "2025-01-15T16:30:45.000Z"
      );
    });
  });

  describe("formatGMT8DateTime", () => {
    it("formats UTC timestamps in GMT+8 including date rollover", () => {
      expect(formatGMT8DateTime("2025-01-15T16:30:45Z")).toBe("2025-01-16 00:30:45");
      expect(formatGMT8DateTime("2025-12-31T20:05:09Z")).toBe("2026-01-01 04:05:09");
      expect(formatGMT8DateTime(Date.UTC(2025, 4, 1, 2, 3, 4) / 1000)).toBe("2025-05-01 10:03:04");
      expect(formatGMT8DateTime("2025-05-01T02:03:04")).toBe("2025-05-01 10:03:04");
    });

    it("returns default or custom fallback for invalid inputs", () => {
      expect(formatGMT8DateTime(null)).toBe("-");
      expect(formatGMT8DateTime("bad-input", "N/A")).toBe("N/A");
    });
  });

  describe("formatGMT8Time", () => {
    it("formats time of day in GMT+8 and falls back on invalid inputs", () => {
      expect(formatGMT8Time("2025-01-15T16:30:45Z")).toBe("00:30:45");
      expect(formatGMT8Time("2025-01-15T06:07:08Z")).toBe("14:07:08");
      expect(formatGMT8Time(undefined)).toBe("待触发");
      expect(formatGMT8Time("", "--:--")).toBe("--:--");
    });
  });

  describe("formatGMT8ShortDate", () => {
    it("formats MM/DD HH:mm in GMT+8 and falls back on invalid inputs", () => {
      expect(formatGMT8ShortDate("2025-01-15T16:30:45Z")).toBe("01/16 00:30");
      expect(formatGMT8ShortDate(null)).toBe("-");
      expect(formatGMT8ShortDate("invalid", "N/A")).toBe("N/A");
    });
  });
});
