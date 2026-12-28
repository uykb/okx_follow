import { useEffect, useRef, useSyncExternalStore } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { openAuthorizedSseStream } from "@/lib/api";
import { useAppActive } from "@/lib/appVisibility";
import { DELTA_TOPIC_QUERY_KEYS, queryKeys } from "@/lib/queryKeys";

export type SseStatus = "idle" | "connecting" | "connected" | "degraded";

let currentSseStatus: SseStatus = "idle";
const statusListeners = new Set<() => void>();

export function getSseStatus(): SseStatus {
  return currentSseStatus;
}

export function subscribeSseStatus(listener: () => void): () => void {
  statusListeners.add(listener);
  return () => {
    statusListeners.delete(listener);
  };
}

function setSseStatus(next: SseStatus) {
  if (currentSseStatus === next) return;
  currentSseStatus = next;
  for (const listener of statusListeners) {
    listener();
  }
}

export function useSseStatus(): SseStatus {
  return useSyncExternalStore(subscribeSseStatus, getSseStatus, () => "idle");
}

export interface SseAwareIntervalOptions {
  appActive: boolean;
  enabled?: boolean;
  sseStatus: SseStatus;
  /** Fast fallback polling interval (ms) when SSE is connecting or degraded */
  fallbackMs: number;
  /** Slow safety-net heartbeat (ms) when SSE is connected, or false to disable polling */
  connectedMs?: number | false;
}

export function computeSseAwareInterval(opts: SseAwareIntervalOptions): number | false {
  if (!opts.appActive || opts.enabled === false) return false;
  if (opts.sseStatus === "connected") {
    return opts.connectedMs === undefined ? false : opts.connectedMs;
  }
  return opts.fallbackMs;
}

export function useSseAwareInterval(
  options: Omit<SseAwareIntervalOptions, "appActive" | "sseStatus">
): number | false {
  const appActive = useAppActive();
  const sseStatus = useSseStatus();
  return computeSseAwareInterval({
    ...options,
    appActive,
    sseStatus,
  });
}

export function useStateDeltaSync(enabled: boolean) {
  const appActive = useAppActive();
  const qc = useQueryClient();
  const timersRef = useRef<Record<string, number>>({});

  useEffect(() => {
    if (!enabled || !appActive) {
      setSseStatus("idle");
      return;
    }

    const controller = new AbortController();
    let disposed = false;
    let backoffMs = 2000;
    let hadDisconnect = false;

    const scheduleInvalidate = (topic: string) => {
      if (timersRef.current[topic]) return;
      timersRef.current[topic] = window.setTimeout(() => {
        delete timersRef.current[topic];
        if (topic === "all") {
          void qc.invalidateQueries({ refetchType: "active" });
          return;
        }
        const keys = DELTA_TOPIC_QUERY_KEYS[topic] || [queryKeys.appSnapshot];
        for (const k of keys) {
          void qc.invalidateQueries({ queryKey: k, refetchType: "active" });
        }
      }, 250);
    };

    const run = async () => {
      while (!disposed && !controller.signal.aborted) {
        setSseStatus(hadDisconnect ? "degraded" : "connecting");
        try {
          await openAuthorizedSseStream("/api/v1/alerts/stream?include_deltas=true", {
            signal: controller.signal,
            onOpen: () => {
              backoffMs = 2000;
              setSseStatus("connected");
              if (hadDisconnect) {
                hadDisconnect = false;
                scheduleInvalidate("all");
              }
            },
            onEvent: (event, data) => {
              if (event === "alert") {
                scheduleInvalidate("alert");
                return;
              }
              if (event === "state_delta") {
                try {
                  const parsed = JSON.parse(data) as { topic?: string };
                  if (parsed?.topic) {
                    scheduleInvalidate(parsed.topic);
                  }
                } catch {
                  // ignore malformed frame
                }
              }
            },
          });
        } catch {
          if (disposed || controller.signal.aborted) break;
        }
        if (disposed || controller.signal.aborted) break;
        hadDisconnect = true;
        setSseStatus("degraded");
        await new Promise((r) => window.setTimeout(r, backoffMs));
        backoffMs = Math.min(backoffMs * 2, 15000);
      }
    };

    void run();

    return () => {
      disposed = true;
      controller.abort();
      setSseStatus("idle");
      for (const id of Object.values(timersRef.current)) {
        window.clearTimeout(id);
      }
      timersRef.current = {};
    };
  }, [enabled, appActive, qc]);
}
