import { useEffect, useState } from "react";
import { App as CapApp } from "@capacitor/app";
import type { PluginListenerHandle } from "@capacitor/core";
import { isNativeApp } from "@/lib/native";

export function useAppActive(): boolean {
  const [docVisible, setDocVisible] = useState(() =>
    typeof document === "undefined" ? true : !document.hidden
  );
  const [nativeActive, setNativeActive] = useState(true);

  useEffect(() => {
    const onVisibilityChange = () => {
      setDocVisible(!document.hidden);
    };
    document.addEventListener("visibilitychange", onVisibilityChange);

    let disposed = false;
    let handle: PluginListenerHandle | null = null;
    if (isNativeApp()) {
      void CapApp.addListener("appStateChange", ({ isActive }) => {
        if (!disposed) {
          setNativeActive(isActive);
        }
      })
        .then((h) => {
          if (disposed) {
            void h.remove();
          } else {
            handle = h;
          }
        })
        .catch(() => {
          // ignore listener errors on unsupported environments
        });
    }

    return () => {
      disposed = true;
      document.removeEventListener("visibilitychange", onVisibilityChange);
      if (handle) {
        void handle.remove();
      }
    };
  }, []);

  return docVisible && nativeActive;
}
