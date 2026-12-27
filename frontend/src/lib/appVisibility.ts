import { useSyncExternalStore } from "react";
import { App as CapApp } from "@capacitor/app";
import type { PluginListenerHandle } from "@capacitor/core";
import { isNativeApp } from "@/lib/native";

let docVisible = typeof document === "undefined" ? true : !document.hidden;
let nativeActive = true;
let initialized = false;
let nativeHandle: PluginListenerHandle | null = null;
const listeners = new Set<() => void>();

function notifyListeners() {
  for (const listener of listeners) {
    listener();
  }
}

function ensureInitialized() {
  if (initialized || typeof document === "undefined") return;
  initialized = true;

  document.addEventListener("visibilitychange", () => {
    const next = !document.hidden;
    if (next !== docVisible) {
      docVisible = next;
      notifyListeners();
    }
  });

  if (isNativeApp()) {
    void CapApp.addListener("appStateChange", ({ isActive }) => {
      if (isActive !== nativeActive) {
        nativeActive = isActive;
        notifyListeners();
      }
    })
      .then((h) => {
        nativeHandle = h;
      })
      .catch(() => {
        // ignore listener errors on unsupported environments
      });
  }
}

function subscribe(listener: () => void): () => void {
  ensureInitialized();
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

function getSnapshot(): boolean {
  ensureInitialized();
  return docVisible && nativeActive;
}

export function disposeAppActiveListenerForTests(): void {
  if (nativeHandle) {
    void nativeHandle.remove();
    nativeHandle = null;
  }
  initialized = false;
}

export function useAppActive(): boolean {
  return useSyncExternalStore(subscribe, getSnapshot, () => true);
}
