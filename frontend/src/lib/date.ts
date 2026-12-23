export const GMT8_TIMEZONE = "Asia/Shanghai";

export function parseToDate(input?: string | number | Date | null): Date | null {
  if (input === undefined || input === null || input === "") return null;
  if (input instanceof Date) return isNaN(input.getTime()) ? null : input;

  if (typeof input === "number") {
    const ts = input < 10000000000 ? input * 1000 : input;
    const d = new Date(ts);
    return isNaN(d.getTime()) ? null : d;
  }

  if (typeof input === "string") {
    const trimmed = input.trim();
    if (!trimmed) return null;
    if (/^\d+$/.test(trimmed)) {
      const num = parseInt(trimmed, 10);
      const ts = num < 10000000000 ? num * 1000 : num;
      const d = new Date(ts);
      return isNaN(d.getTime()) ? null : d;
    }
    const isoStr =
      trimmed.endsWith("Z") ||
      trimmed.includes("+") ||
      (trimmed.includes("-") && trimmed.lastIndexOf("-") > 7)
        ? trimmed
        : `${trimmed}Z`;
    const d = new Date(isoStr);
    return isNaN(d.getTime()) ? null : d;
  }

  return null;
}

export function formatGMT8DateTime(
  input?: string | number | Date | null,
  fallback = "-"
): string {
  const d = parseToDate(input);
  if (!d) return fallback;

  try {
    const formatter = new Intl.DateTimeFormat("zh-CN", {
      timeZone: GMT8_TIMEZONE,
      year: "numeric",
      month: "2-digit",
      day: "2-digit",
      hour: "2-digit",
      minute: "2-digit",
      second: "2-digit",
      hour12: false,
    });
    const parts = formatter.formatToParts(d);
    const getPart = (type: string) => parts.find((p) => p.type === type)?.value || "";
    return `${getPart("year")}-${getPart("month")}-${getPart("day")} ${getPart("hour")}:${getPart("minute")}:${getPart("second")}`;
  } catch {
    return fallback;
  }
}

export function formatGMT8Time(
  input?: string | number | Date | null,
  fallback = "待触发"
): string {
  const d = parseToDate(input);
  if (!d) return fallback;

  try {
    const formatter = new Intl.DateTimeFormat("zh-CN", {
      timeZone: GMT8_TIMEZONE,
      hour: "2-digit",
      minute: "2-digit",
      second: "2-digit",
      hour12: false,
    });
    return formatter.format(d);
  } catch {
    return fallback;
  }
}

export function formatGMT8ShortDate(
  input?: string | number | Date | null,
  fallback = "-"
): string {
  const d = parseToDate(input);
  if (!d) return fallback;

  try {
    const formatter = new Intl.DateTimeFormat("zh-CN", {
      timeZone: GMT8_TIMEZONE,
      month: "2-digit",
      day: "2-digit",
      hour: "2-digit",
      minute: "2-digit",
      hour12: false,
    });
    const parts = formatter.formatToParts(d);
    const getPart = (type: string) => parts.find((p) => p.type === type)?.value || "";
    return `${getPart("month")}/${getPart("day")} ${getPart("hour")}:${getPart("minute")}`;
  } catch {
    return fallback;
  }
}
