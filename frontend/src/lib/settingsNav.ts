export const SETTINGS_PATH = "/settings";
export const DEFAULT_RETURN_PATH = "/";

const RETURN_ROUTE_STORAGE_KEY = "coinsent:settings_return_route";

export interface SettingsNavState {
  from?: string;
  fromSettingsToggle?: boolean;
}

export type SettingsExitAction =
  | { type: "pop" }
  | { type: "replace"; to: string };

let lastNonSettingsRoute: string | null = null;
let savedReturnScrollY: number | null = null;

function extractPathname(route: string): string {
  const qIdx = route.indexOf("?");
  const hIdx = route.indexOf("#");
  let end = route.length;
  if (qIdx !== -1 && qIdx < end) end = qIdx;
  if (hIdx !== -1 && hIdx < end) end = hIdx;
  return route.slice(0, end);
}

export function isSettingsPath(pathname: string): boolean {
  return pathname === SETTINGS_PATH || pathname.startsWith(`${SETTINGS_PATH}/`);
}

export function isReturnablePath(route: string): boolean {
  const trimmed = route.trim();
  if (!trimmed.startsWith("/")) return false;
  const pathname = extractPathname(trimmed);
  if (isSettingsPath(pathname)) return false;
  if (pathname === "/login" || pathname.startsWith("/login/")) return false;
  return true;
}

export function rememberNonSettingsRoute(pathname: string, search = ""): void {
  if (!isReturnablePath(pathname)) return;
  const full = `${pathname}${search}`;
  lastNonSettingsRoute = full;
  try {
    if (typeof sessionStorage !== "undefined") {
      sessionStorage.setItem(RETURN_ROUTE_STORAGE_KEY, full);
    }
  } catch {
    // ignore storage errors
  }
}

export function getLastNonSettingsRoute(): string {
  if (lastNonSettingsRoute && isReturnablePath(lastNonSettingsRoute)) {
    return lastNonSettingsRoute;
  }
  try {
    if (typeof sessionStorage !== "undefined") {
      const stored = sessionStorage.getItem(RETURN_ROUTE_STORAGE_KEY);
      if (stored && isReturnablePath(stored)) {
        lastNonSettingsRoute = stored;
        return stored;
      }
    }
  } catch {
    // ignore storage errors
  }
  return DEFAULT_RETURN_PATH;
}

export function getSettingsReturnTarget(locationState?: unknown): string {
  const from = (locationState as SettingsNavState | null | undefined)?.from;
  if (typeof from === "string" && isReturnablePath(from)) {
    return from.trim();
  }
  return getLastNonSettingsRoute();
}

export function getRouteLabel(route: string): string {
  const pathname = extractPathname(route.trim());
  switch (pathname) {
    case "/":
      return "总览";
    case "/positions":
    case "/signals":
      return "信号";
    case "/traders":
      return "交易员";
    case "/logs":
      return "推送";
    case "/analytics":
      return "归因";
    case "/copytrade":
      return "跟单";
    case "/martin":
      return "马丁";
    case "/alerts":
      return "提醒";
    default:
      return "首页";
  }
}

export function getHistoryIdx(): number | undefined {
  if (typeof window === "undefined") return undefined;
  const idx = (window.history?.state as { idx?: unknown } | null | undefined)?.idx;
  return typeof idx === "number" ? idx : undefined;
}

export function resolveSettingsExitAction(options: {
  locationState?: unknown;
  historyIdx?: number;
}): SettingsExitAction {
  const state = options.locationState as SettingsNavState | null | undefined;
  if (
    state?.fromSettingsToggle === true &&
    typeof options.historyIdx === "number" &&
    options.historyIdx > 0
  ) {
    return { type: "pop" };
  }
  return { type: "replace", to: getSettingsReturnTarget(options.locationState) };
}

export function saveReturnScrollY(y: number): void {
  if (!Number.isFinite(y)) {
    savedReturnScrollY = 0;
    return;
  }
  savedReturnScrollY = Math.max(0, Math.round(y));
}

export function consumeReturnScrollY(): number | null {
  const value = savedReturnScrollY;
  savedReturnScrollY = null;
  return value;
}

export function restoreReturnScrollY(): void {
  const y = consumeReturnScrollY();
  if (y === null || typeof window === "undefined") return;
  requestAnimationFrame(() => {
    requestAnimationFrame(() => {
      window.scrollTo({ top: y, left: 0, behavior: "auto" });
    });
  });
}

export function resetSettingsNavStateForTest(): void {
  lastNonSettingsRoute = null;
  savedReturnScrollY = null;
  try {
    if (typeof sessionStorage !== "undefined") {
      sessionStorage.removeItem(RETURN_ROUTE_STORAGE_KEY);
    }
  } catch {
    // ignore storage errors
  }
}
