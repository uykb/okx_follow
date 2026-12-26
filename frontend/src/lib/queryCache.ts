import type { QueryClient } from "@tanstack/react-query";
import { Preferences } from "@capacitor/preferences";
import { isNativeApp } from "@/lib/native";

const QUERY_CACHE_KEY = "okx_query_cache_v1";
const DEBOUNCE_MS = 800;
const MAX_ENTRY_BYTES = 250_000;

const PERSISTABLE_ROOT_KEYS = new Set([
  "traders",
  "copytradeStatus",
  "copytradeRisk",
  "copytradeRules",
  "copytradePositions",
  "copytradePendingOrders",
  "copytradeOrders",
  "martinState",
  "riskStatus",
  "appAlerts",
  "metrics",
  "metricsSummary",
  "recentEvents",
  "notifications",
]);

interface CachedQueryEntry {
  queryKey: unknown[];
  data: unknown;
  dataUpdatedAt: number;
}

interface QueryCacheSnapshot {
  version: 1;
  savedAt: number;
  entries: CachedQueryEntry[];
}

let lastSyncedAt: number | null = null;
let persistTimer: number | null = null;
let attachedUnsubscribe: (() => void) | null = null;

function isPersistableKey(queryKey: readonly unknown[]): boolean {
  const head = queryKey[0];
  return typeof head === "string" && PERSISTABLE_ROOT_KEYS.has(head);
}

async function readRawCache(): Promise<string | null> {
  try {
    if (isNativeApp()) {
      const res = await Preferences.get({ key: QUERY_CACHE_KEY });
      return res.value ?? null;
    }
    return localStorage.getItem(QUERY_CACHE_KEY);
  } catch {
    return null;
  }
}

async function writeRawCache(raw: string): Promise<void> {
  try {
    if (isNativeApp()) {
      await Preferences.set({ key: QUERY_CACHE_KEY, value: raw });
      return;
    }
    localStorage.setItem(QUERY_CACHE_KEY, raw);
  } catch {
    // ignore storage quota errors
  }
}

async function removeRawCache(): Promise<void> {
  try {
    if (isNativeApp()) {
      await Preferences.remove({ key: QUERY_CACHE_KEY });
      return;
    }
    localStorage.removeItem(QUERY_CACHE_KEY);
  } catch {
    // ignore storage errors
  }
}

function flushPersist(client: QueryClient): void {
  const queries = client.getQueryCache().getAll();
  const entries: CachedQueryEntry[] = [];
  let newestUpdatedAt = 0;

  for (const query of queries) {
    if (!isPersistableKey(query.queryKey)) continue;
    if (query.state.status !== "success" || query.state.data === undefined) continue;
    try {
      const serialized = JSON.stringify(query.state.data);
      if (serialized.length > MAX_ENTRY_BYTES) continue;
      const updatedAt = query.state.dataUpdatedAt || Date.now();
      if (updatedAt > newestUpdatedAt) newestUpdatedAt = updatedAt;
      entries.push({
        queryKey: [...query.queryKey],
        data: query.state.data,
        dataUpdatedAt: updatedAt,
      });
    } catch {
      // skip non-serializable entries
    }
  }

  if (entries.length === 0) return;

  const savedAt = newestUpdatedAt || Date.now();
  lastSyncedAt = savedAt;
  const snapshot: QueryCacheSnapshot = {
    version: 1,
    savedAt,
    entries,
  };
  try {
    void writeRawCache(JSON.stringify(snapshot));
  } catch {
    // ignore serialization errors
  }
}

function schedulePersist(client: QueryClient): void {
  if (persistTimer !== null) {
    window.clearTimeout(persistTimer);
  }
  persistTimer = window.setTimeout(() => {
    persistTimer = null;
    flushPersist(client);
  }, DEBOUNCE_MS);
}

export async function hydrateQueryCache(client: QueryClient): Promise<void> {
  const raw = await readRawCache();
  if (raw) {
    try {
      const parsed = JSON.parse(raw) as Partial<QueryCacheSnapshot>;
      if (parsed && parsed.version === 1 && Array.isArray(parsed.entries)) {
        for (const entry of parsed.entries) {
          if (!entry || !Array.isArray(entry.queryKey) || !isPersistableKey(entry.queryKey)) {
            continue;
          }
          client.setQueryData(entry.queryKey, entry.data, {
            updatedAt: typeof entry.dataUpdatedAt === "number" ? entry.dataUpdatedAt : Date.now(),
          });
        }
        if (typeof parsed.savedAt === "number" && parsed.savedAt > 0) {
          lastSyncedAt = parsed.savedAt;
        }
      }
    } catch {
      // ignore corrupted cache
    }
  }

  if (attachedUnsubscribe) {
    attachedUnsubscribe();
    attachedUnsubscribe = null;
  }

  attachedUnsubscribe = client.getQueryCache().subscribe((event) => {
    if (!event?.query) return;
    if (!isPersistableKey(event.query.queryKey)) return;
    if (event.type === "updated" && event.query.state.status === "success") {
      if (event.query.state.dataUpdatedAt > (lastSyncedAt ?? 0)) {
        lastSyncedAt = event.query.state.dataUpdatedAt;
      }
      schedulePersist(client);
    }
  });
}

export function getLastSyncedAt(): number | null {
  return lastSyncedAt;
}

export async function clearQueryCache(): Promise<void> {
  if (persistTimer !== null) {
    window.clearTimeout(persistTimer);
    persistTimer = null;
  }
  lastSyncedAt = null;
  await removeRawCache();
}
