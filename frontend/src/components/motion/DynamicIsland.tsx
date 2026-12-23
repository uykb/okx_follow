import { useEffect, useRef, useState } from "react";

export type IslandTone = "success" | "warning" | "error" | "info";

export interface IslandPayload {
  message: string;
  tone?: IslandTone;
  durationMs?: number;
}

type Listener = (payload: IslandPayload) => void;
const listeners = new Set<Listener>();

export function emitIsland(payload: IslandPayload) {
  listeners.forEach((fn) => fn(payload));
}

const TONE_DOT: Record<IslandTone, string> = {
  success: "bg-[#00c076] shadow-[0_0_8px_#00c076]",
  warning: "bg-amber-400 shadow-[0_0_8px_#fbbf24]",
  error: "bg-[#f6465d] shadow-[0_0_8px_#f6465d]",
  info: "bg-sky-400 shadow-[0_0_8px_#38bdf8]",
};

export function DynamicIsland() {
  const [active, setActive] = useState<(IslandPayload & { id: number }) | null>(null);
  const [exiting, setExiting] = useState(false);

  const hideTimerRef = useRef<number | null>(null);
  const clearTimerRef = useRef<number | null>(null);
  const seqRef = useRef(0);

  const clearTimers = () => {
    if (hideTimerRef.current !== null) {
      window.clearTimeout(hideTimerRef.current);
      hideTimerRef.current = null;
    }
    if (clearTimerRef.current !== null) {
      window.clearTimeout(clearTimerRef.current);
      clearTimerRef.current = null;
    }
  };

  const dismiss = () => {
    clearTimers();
    setExiting(true);
    clearTimerRef.current = window.setTimeout(() => {
      setActive(null);
      setExiting(false);
    }, 200);
  };

  useEffect(() => {
    const onEmit: Listener = (payload) => {
      clearTimers();
      setExiting(false);
      seqRef.current += 1;
      setActive({ ...payload, id: seqRef.current });

      const duration = payload.durationMs ?? 2400;
      hideTimerRef.current = window.setTimeout(() => {
        setExiting(true);
        clearTimerRef.current = window.setTimeout(() => {
          setActive(null);
          setExiting(false);
        }, 200);
      }, duration);
    };

    listeners.add(onEmit);
    return () => {
      listeners.delete(onEmit);
      clearTimers();
    };
  }, []);

  if (!active) return null;

  const tone: IslandTone = active.tone ?? "info";

  return (
    <div
      role="status"
      aria-live="polite"
      className="fixed top-2.5 sm:top-3 left-1/2 -translate-x-1/2 z-[70] pointer-events-none px-3 w-full max-w-sm flex justify-center"
    >
      <button
        key={active.id}
        type="button"
        onClick={dismiss}
        title="点击收起提示"
        className={`pointer-events-auto inline-flex items-center gap-2 px-3.5 py-2 rounded-full bg-[#111318]/95 dark:bg-[#1a1f28]/95 text-white border border-white/15 shadow-[0_12px_36px_rgba(0,0,0,0.34)] backdrop-blur-xl text-xs font-medium max-w-full cursor-pointer ${
          exiting ? "motion-island-exit" : "motion-island-enter"
        }`}
      >
        <span className={`w-2 h-2 rounded-full shrink-0 animate-pulse ${TONE_DOT[tone]}`} />
        <span className="truncate">{active.message}</span>
      </button>
    </div>
  );
}
