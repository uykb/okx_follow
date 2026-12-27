import { useRef, useState } from "react";
import { RefreshCw } from "lucide-react";
import { triggerHapticImpact } from "@/lib/native";

const TRIGGER_THRESHOLD_PX = 64;
const MAX_PULL_PX = 96;

interface PullToRefreshProps {
  onRefresh: () => Promise<unknown>;
  children: React.ReactNode;
}

function hasScrolledAncestor(target: EventTarget | null): boolean {
  let node: HTMLElement | null = target instanceof HTMLElement ? target : null;
  while (node && node !== document.body && node !== document.documentElement) {
    if (node.scrollHeight > node.clientHeight + 1 && node.scrollTop > 0) {
      return true;
    }
    node = node.parentElement;
  }
  return false;
}

function shouldIgnoreTarget(target: EventTarget | null): boolean {
  if (!(target instanceof Element)) return false;
  if (target.closest('[data-no-ptr="true"]')) return true;
  if (target.closest('[role="dialog"]')) return true;
  if (hasScrolledAncestor(target)) return true;
  return false;
}

export function PullToRefresh({ onRefresh, children }: PullToRefreshProps) {
  const [pullPx, setPullPx] = useState(0);
  const [refreshing, setRefreshing] = useState(false);

  const startXRef = useRef<number | null>(null);
  const startYRef = useRef<number | null>(null);
  const pullPxRef = useRef(0);
  const thresholdHitRef = useRef(false);
  const refreshingRef = useRef(false);

  const resetGesture = () => {
    startXRef.current = null;
    startYRef.current = null;
    pullPxRef.current = 0;
    thresholdHitRef.current = false;
    setPullPx(0);
  };

  const handleTouchStart = (e: React.TouchEvent<HTMLDivElement>) => {
    if (refreshingRef.current) return;
    if (e.touches.length !== 1) return;
    if (window.scrollY > 0) return;
    if (shouldIgnoreTarget(e.target)) return;

    startXRef.current = e.touches[0].clientX;
    startYRef.current = e.touches[0].clientY;
    thresholdHitRef.current = false;
  };

  const handleTouchMove = (e: React.TouchEvent<HTMLDivElement>) => {
    if (startYRef.current === null || refreshingRef.current) return;
    if (window.scrollY > 0) {
      resetGesture();
      return;
    }

    const deltaX = startXRef.current !== null ? e.touches[0].clientX - startXRef.current : 0;
    const deltaY = e.touches[0].clientY - startYRef.current;
    if (pullPxRef.current === 0 && Math.abs(deltaX) > Math.abs(deltaY) && Math.abs(deltaX) > 6) {
      resetGesture();
      return;
    }
    if (deltaY <= 0) {
      if (pullPxRef.current !== 0) {
        pullPxRef.current = 0;
        thresholdHitRef.current = false;
        setPullPx(0);
      }
      return;
    }

    const damped = Math.min(MAX_PULL_PX, deltaY * 0.48);
    pullPxRef.current = damped;
    setPullPx(damped);

    if (damped >= TRIGGER_THRESHOLD_PX && !thresholdHitRef.current) {
      thresholdHitRef.current = true;
      void triggerHapticImpact("light");
    } else if (damped < TRIGGER_THRESHOLD_PX && thresholdHitRef.current) {
      thresholdHitRef.current = false;
    }
  };

  const handleTouchEnd = () => {
    if (startYRef.current === null || refreshingRef.current) return;
    const triggered = pullPxRef.current >= TRIGGER_THRESHOLD_PX;
    startYRef.current = null;

    if (!triggered) {
      pullPxRef.current = 0;
      thresholdHitRef.current = false;
      setPullPx(0);
      return;
    }

    refreshingRef.current = true;
    setRefreshing(true);
    setPullPx(52);
    pullPxRef.current = 52;
    thresholdHitRef.current = false;

    void Promise.resolve(onRefresh())
      .catch(() => {
        // ignore refresh errors; individual queries handle error state
      })
      .finally(() => {
        refreshingRef.current = false;
        setRefreshing(false);
        pullPxRef.current = 0;
        setPullPx(0);
      });
  };

  const progress = Math.min(1, pullPx / TRIGGER_THRESHOLD_PX);
  const showIndicator = pullPx > 6 || refreshing;
  const ready = pullPx >= TRIGGER_THRESHOLD_PX;

  return (
    <div
      className="relative"
      onTouchStart={handleTouchStart}
      onTouchMove={handleTouchMove}
      onTouchEnd={handleTouchEnd}
      onTouchCancel={resetGesture}
    >
      <div
        aria-hidden={!showIndicator}
        className="pointer-events-none flex items-center justify-center overflow-hidden transition-[height,opacity] duration-150"
        style={{
          height: showIndicator ? `${Math.round(pullPx)}px` : "0px",
          opacity: showIndicator ? Math.max(0.25, progress) : 0,
        }}
      >
        <div className="glass-pill inline-flex items-center gap-1.5 px-3 py-1.5 rounded-full bg-surface border border-surface-border shadow-sm text-[11px] font-semibold text-gray-600 dark:text-gray-200">
          <RefreshCw
            className={`w-3.5 h-3.5 transition-transform ${
              refreshing ? "animate-spin text-[#00c076]" : ""
            }`}
            style={
              !refreshing
                ? { transform: `rotate(${Math.round(progress * 270)}deg)` }
                : undefined
            }
          />
          <span>{refreshing ? "正在刷新..." : ready ? "松开立即刷新" : "下拉刷新"}</span>
        </div>
      </div>

      {children}
    </div>
  );
}
