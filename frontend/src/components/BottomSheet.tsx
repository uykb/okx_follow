import { useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { X } from "lucide-react";
import { registerBackHandler } from "@/lib/backStack";

let openSheetCount = 0;
let savedBodyOverflow = "";

interface BottomSheetProps {
  open: boolean;
  onClose: () => void;
  title?: string;
  subtitle?: string;
  disabled?: boolean;
  maxWidthClass?: string;
  footer?: React.ReactNode;
  children: React.ReactNode;
}

export function BottomSheet({
  open,
  onClose,
  title,
  subtitle,
  disabled = false,
  maxWidthClass = "sm:max-w-md",
  footer,
  children,
}: BottomSheetProps) {
  const onCloseRef = useRef(onClose);
  const disabledRef = useRef(disabled);
  onCloseRef.current = onClose;
  disabledRef.current = disabled;

  const dragStartYRef = useRef<number | null>(null);
  const dragStartTimeRef = useRef(0);
  const [dragY, setDragY] = useState(0);
  const [dragging, setDragging] = useState(false);

  useEffect(() => {
    if (!open) {
      setDragY(0);
      setDragging(false);
      dragStartYRef.current = null;
      return;
    }

    const unregisterBack = registerBackHandler(() => {
      if (!disabledRef.current) {
        onCloseRef.current();
      }
      return true;
    });

    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape" && !disabledRef.current) {
        onCloseRef.current();
      }
    };

    if (openSheetCount === 0) {
      savedBodyOverflow = document.body.style.overflow;
      document.body.style.overflow = "hidden";
    }
    openSheetCount += 1;
    window.addEventListener("keydown", onKeyDown);

    return () => {
      openSheetCount = Math.max(0, openSheetCount - 1);
      if (openSheetCount === 0) {
        document.body.style.overflow = savedBodyOverflow;
      }
      window.removeEventListener("keydown", onKeyDown);
      unregisterBack();
    };
  }, [open]);

  if (!open) return null;

  const handleDragStart = (e: React.PointerEvent<HTMLDivElement>) => {
    if (disabled) return;
    dragStartYRef.current = e.clientY;
    dragStartTimeRef.current = performance.now();
    setDragging(true);
    e.currentTarget.setPointerCapture(e.pointerId);
  };

  const handleDragMove = (e: React.PointerEvent<HTMLDivElement>) => {
    if (dragStartYRef.current === null || disabled) return;
    const delta = Math.max(0, e.clientY - dragStartYRef.current);
    setDragY(delta);
  };

  const handleDragEnd = (e: React.PointerEvent<HTMLDivElement>) => {
    if (dragStartYRef.current === null) return;
    if (e.currentTarget.hasPointerCapture(e.pointerId)) {
      e.currentTarget.releasePointerCapture(e.pointerId);
    }
    const delta = Math.max(0, e.clientY - dragStartYRef.current);
    const elapsed = Math.max(1, performance.now() - dragStartTimeRef.current);
    const velocity = delta / elapsed;
    dragStartYRef.current = null;
    setDragging(false);

    if (!disabled && (delta >= 80 || (velocity > 0.55 && delta >= 36))) {
      setDragY(0);
      onClose();
    } else {
      setDragY(0);
    }
  };

  const handleDragCancel = (e: React.PointerEvent<HTMLDivElement>) => {
    if (dragStartYRef.current === null) return;
    if (e.currentTarget.hasPointerCapture(e.pointerId)) {
      e.currentTarget.releasePointerCapture(e.pointerId);
    }
    dragStartYRef.current = null;
    setDragging(false);
    setDragY(0);
  };

  return createPortal(
    <div
      className="fixed inset-0 z-[60] flex items-end sm:items-center justify-center bg-black/55 backdrop-blur-[2px] sm:p-4"
      onClick={() => {
        if (!disabled) onClose();
      }}
      role="dialog"
      aria-modal="true"
      aria-label={title || "操作面板"}
    >
      <div
        style={dragY > 0 || dragging ? { transform: `translateY(${dragY}px)` } : undefined}
        className={`glass-panel w-full ${maxWidthClass} rounded-t-3xl sm:rounded-2xl max-h-[88dvh] flex flex-col overflow-hidden animate-sheet-in sm:animate-modal-in pb-[env(safe-area-inset-bottom)] sm:pb-0 ${
          dragging ? "" : "transition-transform duration-200 ease-out"
        }`}
        onClick={(e) => e.stopPropagation()}
      >
        {/* Drag Handle (mobile) */}
        <div
          className="sm:hidden flex justify-center pt-3 pb-2 shrink-0 touch-none cursor-grab active:cursor-grabbing"
          aria-hidden="true"
          onPointerDown={handleDragStart}
          onPointerMove={handleDragMove}
          onPointerUp={handleDragEnd}
          onPointerCancel={handleDragCancel}
        >
          <span className="w-10 h-1 rounded-full bg-gray-300 dark:bg-white/20" />
        </div>

        {(title || subtitle) && (
          <div className="flex items-start justify-between gap-3 px-5 pt-1 sm:pt-5 pb-3 border-b border-surface-border shrink-0">
            <div className="min-w-0">
              {title && (
                <h2 className="text-base font-bold text-gray-900 dark:text-white leading-snug">
                  {title}
                </h2>
              )}
              {subtitle && (
                <p className="text-xs text-gray-500 dark:text-gray-400 mt-0.5 leading-relaxed">
                  {subtitle}
                </p>
              )}
            </div>
            <button
              type="button"
              disabled={disabled}
              onClick={onClose}
              aria-label="关闭"
              className="p-1.5 -mr-1.5 -mt-0.5 rounded-lg text-gray-400 hover:text-gray-700 dark:hover:text-gray-200 hover:bg-surface-hover transition-colors disabled:opacity-40 shrink-0"
            >
              <X className="w-5 h-5" />
            </button>
          </div>
        )}

        <div className="flex-1 min-h-0 px-5 py-4 overflow-y-auto overscroll-contain">
          {children}
        </div>

        {footer && (
          <div className="px-5 py-3 border-t border-surface-border bg-surface/60 shrink-0">
            {footer}
          </div>
        )}
      </div>
    </div>,
    document.body
  );
}
