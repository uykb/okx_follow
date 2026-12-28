import { useEffect, useRef } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { openAuthorizedSseStream } from "@/lib/api";
import { useAppActive } from "@/lib/appVisibility";

const TOPIC_QUERY_KEYS: Record<string, string[][]> = {
  copytrade: [
    ["copytradeStatus"],
    ["copytradePositions"],
    ["copytradeOrders"],
    ["copytradePendingOrders"],
    ["copytradeRisk"],
    ["traderCopyRules"],
    ["appSnapshot"],
  ],
  risk: [["copytradeRisk"], ["copytradeStatus"], ["appSnapshot"]],
  martin: [["martinState"], ["martinSlots"], ["appSnapshot"]],
  traders: [["traders"], ["positions"], ["analyticsTraders"], ["appSnapshot"]],
  price_alerts: [["priceAlerts"]],
  plugins: [["plugins"], ["executionVenues"], ["copytradeRisk"], ["traders"]],
};

export function useStateDeltaSync(enabled: boolean) {
  const appActive = useAppActive();
  const qc = useQueryClient();
  const timersRef = useRef<Record<string, number>>({});

  useEffect(() => {
    if (!enabled || !appActive) return;

    const controller = new AbortController();
    let disposed = false;
    let backoffMs = 2000;

    const scheduleInvalidate = (topic: string) => {
      if (timersRef.current[topic]) return;
      timersRef.current[topic] = window.setTimeout(() => {
        delete timersRef.current[topic];
        if (topic === "all") {
          void qc.invalidateQueries({ refetchType: "active" });
          return;
        }
        const keys = TOPIC_QUERY_KEYS[topic] || [["appSnapshot"]];
        for (const k of keys) {
          void qc.invalidateQueries({ queryKey: k, refetchType: "active" });
        }
      }, 250);
    };

    const run = async () => {
      while (!disposed && !controller.signal.aborted) {
        try {
          await openAuthorizedSseStream("/api/v1/alerts/stream?include_deltas=true", {
            signal: controller.signal,
            onOpen: () => {
              backoffMs = 2000;
            },
            onEvent: (event, data) => {
              if (event === "alert") {
                scheduleInvalidate("alert");
                void qc.invalidateQueries({ queryKey: ["appAlerts"], refetchType: "active" });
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
        await new Promise((r) => window.setTimeout(r, backoffMs));
        backoffMs = Math.min(backoffMs * 2, 15000);
      }
    };

    void run();

    return () => {
      disposed = true;
      controller.abort();
      for (const id of Object.values(timersRef.current)) {
        window.clearTimeout(id);
      }
      timersRef.current = {};
    };
  }, [enabled, appActive, qc]);
}
