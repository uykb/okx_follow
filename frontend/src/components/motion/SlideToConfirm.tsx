import { useEffect, useRef, useState } from "react";
import { Check, ChevronsRight } from "lucide-react";
import { triggerHapticImpact } from "@/lib/native";

interface SlideToConfirmProps {
  label: string;
  confirmedLabel?: string;
  disabled?: boolean;
  isPending?: boolean;
  danger?: boolean;
  resetKey?: string | number;
  onConfirm: () => void;
}

const THUMB_WIDTH = 40;
const TRACK_INSET = 4;

export function SlideToConfirm({
  label,
  confirmedLabel = "已确认执行...",
  disabled = false,
  isPending = false,
  danger = false,
  resetKey,
  onConfirm,
}: SlideToConfirmProps) {
  const trackRef = useRef<HTMLDivElement | null>(null);
  const startClientXRef = useRef(0);
  const maxTravelRef = useRef(0);
  const prevPendingRef = useRef(isPending);

  const [dragging, setDragging] = useState(false);
  const [dragX, setDragX] = useState(0);
  const [confirmed, setConfirmed] = useState(false);

  const measureMaxTravel = () => {
    const el = trackRef.current;
    if (!el) return 0;
    const travel = Math.max(0, el.clientWidth - THUMB_WIDTH - TRACK_INSET * 2);
    maxTravelRef.current = travel;
    return travel;
  };

  useEffect(() => {
    setDragging(false);
    setDragX(0);
    setConfirmed(false);
  }, [resetKey]);

  useEffect(() => {
    if (prevPendingRef.current && !isPending) {
      setDragging(false);
      setDragX(0);
      setConfirmed(false);
    }
    prevPendingRef.current = isPending;
  }, [isPending]);

  useEffect(() => {
    if (disabled && !isPending) {
      setDragging(false);
      setDragX(0);
      setConfirmed(false);
    }
  }, [disabled, isPending]);

  useEffect(() => {
    const sync = () => {
      const travel = measureMaxTravel();
      if (confirmed || isPending) {
        setDragX(travel);
      }
    };
    sync();
    window.addEventListener("resize", sync);
    return () => window.removeEventListener("resize", sync);
  }, [confirmed, isPending]);

  const isLocked = disabled || isPending || confirmed;
  const maxTravel = maxTravelRef.current;
  const progress = maxTravel > 0 ? Math.min(1, Math.max(0, dragX / maxTravel)) : 0;

  const triggerConfirm = () => {
    const travel = measureMaxTravel();
    setDragging(false);
    setConfirmed(true);
    setDragX(travel);
    void triggerHapticImpact("heavy");
    onConfirm();
  };

  const handlePointerDown = (e: React.PointerEvent<HTMLDivElement>) => {
    if (isLocked) return;
    measureMaxTravel();
    startClientXRef.current = e.clientX - dragX;
    setDragging(true);
    e.currentTarget.setPointerCapture(e.pointerId);
  };

  const handlePointerMove = (e: React.PointerEvent<HTMLDivElement>) => {
    if (!dragging || isLocked) return;
    const travel = maxTravelRef.current || measureMaxTravel();
    const nextX = Math.min(travel, Math.max(0, e.clientX - startClientXRef.current));
    setDragX(nextX);
  };

  const finishDrag = (e: React.PointerEvent<HTMLDivElement>) => {
    if (!dragging) return;
    if (e.currentTarget.hasPointerCapture(e.pointerId)) {
      e.currentTarget.releasePointerCapture(e.pointerId);
    }
    const travel = maxTravelRef.current || measureMaxTravel();
    const ratio = travel > 0 ? dragX / travel : 0;
    if (ratio >= 0.86 && !disabled && !isPending) {
      triggerConfirm();
    } else {
      setDragging(false);
      setDragX(0);
    }
  };

  const handleKeyDown = (e: React.KeyboardEvent<HTMLDivElement>) => {
    if (isLocked) return;
    if (e.key === "Enter" || e.key === " ") {
      e.preventDefault();
      triggerConfirm();
    }
  };

  const trackCls = danger
    ? "border-[#fed4d8] dark:border-[#f6465d]/35 bg-[#fef1f2]/90 dark:bg-[#f6465d]/10"
    : "border-surface-border bg-surface-subtle";

  const fillCls = danger
    ? "bg-[#f6465d]/20 dark:bg-[#f6465d]/25"
    : "bg-black/10 dark:bg-white/15";

  const thumbCls = danger
    ? "bg-[#f6465d] hover:bg-[#e11d48] text-white shadow-[0_4px_14px_rgba(246,70,93,0.35)]"
    : "bg-black dark:bg-white text-white dark:text-black shadow-md";

  const textCls = danger
    ? "text-[#e11d48] dark:text-[#fda4af]"
    : "text-gray-700 dark:text-gray-200";

  return (
    <div
      ref={trackRef}
      role="button"
      tabIndex={disabled || isPending ? -1 : 0}
      aria-disabled={disabled || isPending}
      aria-label={label}
      onKeyDown={handleKeyDown}
      className={`relative h-11 w-full rounded-xl border overflow-hidden select-none touch-none transition-opacity focus:outline-none focus-visible:ring-2 focus-visible:ring-offset-1 focus-visible:ring-[#f6465d]/60 ${trackCls} ${
        disabled && !isPending ? "opacity-45 cursor-not-allowed" : ""
      }`}
    >
      <div
        className={`absolute inset-y-0 left-0 pointer-events-none ${fillCls} ${
          dragging ? "" : "transition-[width] duration-200 ease-out"
        }`}
        style={{
          width: confirmed || isPending ? "100%" : `${dragX + THUMB_WIDTH + TRACK_INSET}px`,
        }}
      />

      <div
        className={`relative z-10 h-full flex items-center justify-center px-12 text-xs font-bold tracking-tight pointer-events-none transition-opacity ${textCls}`}
        style={{
          opacity: confirmed || isPending ? 1 : Math.max(0.25, 1 - progress * 0.85),
        }}
      >
        <span className="truncate">{isPending || confirmed ? confirmedLabel : label}</span>
      </div>

      <div
        onPointerDown={handlePointerDown}
        onPointerMove={handlePointerMove}
        onPointerUp={finishDrag}
        onPointerCancel={finishDrag}
        style={{
          transform: `translate3d(${dragX}px, 0, 0)`,
        }}
        className={`absolute top-1 left-1 z-20 w-10 h-9 rounded-lg flex items-center justify-center ${thumbCls} ${
          dragging ? "" : "motion-slide-thumb"
        } ${isLocked ? "cursor-default" : "cursor-grab active:cursor-grabbing"}`}
      >
        {isPending ? (
          <span className="w-4 h-4 border-2 border-current/30 border-t-current rounded-full animate-spin" />
        ) : confirmed ? (
          <Check className="w-4 h-4" />
        ) : (
          <ChevronsRight className="w-4 h-4" />
        )}
      </div>
    </div>
  );
}
