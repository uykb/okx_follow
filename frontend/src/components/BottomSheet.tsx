import { useEffect, useRef } from "react";
import { X } from "lucide-react";
import { registerBackHandler } from "@/lib/backStack";

interface BottomSheetProps {
  open: boolean;
  onClose: () => void;
  title?: string;
  subtitle?: string;
  disabled?: boolean;
  maxWidthClass?: string;
  children: React.ReactNode;
}

export function BottomSheet({
  open,
  onClose,
  title,
  subtitle,
  disabled = false,
  maxWidthClass = "sm:max-w-md",
  children,
}: BottomSheetProps) {
  const onCloseRef = useRef(onClose);
  const disabledRef = useRef(disabled);
  onCloseRef.current = onClose;
  disabledRef.current = disabled;

  useEffect(() => {
    if (!open) return;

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

    const prevOverflow = document.body.style.overflow;
    document.body.style.overflow = "hidden";
    window.addEventListener("keydown", onKeyDown);

    return () => {
      document.body.style.overflow = prevOverflow;
      window.removeEventListener("keydown", onKeyDown);
      unregisterBack();
    };
  }, [open]);

  if (!open) return null;

  return (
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
        className={`glass-panel w-full ${maxWidthClass} rounded-t-3xl sm:rounded-2xl max-h-[88dvh] flex flex-col overflow-hidden animate-sheet-in sm:animate-modal-in pb-[env(safe-area-inset-bottom)] sm:pb-0`}
        onClick={(e) => e.stopPropagation()}
      >
        {/* Drag Handle (mobile) */}
        <div className="sm:hidden flex justify-center pt-2.5 pb-1 shrink-0" aria-hidden="true">
          <span className="w-10 h-1 rounded-full bg-gray-300 dark:bg-white/20" />
        </div>

        {(title || subtitle) && (
          <div className="flex items-start justify-between gap-3 px-5 pt-2 sm:pt-5 pb-3 border-b border-surface-border shrink-0">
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

        <div className="px-5 py-4 overflow-y-auto overscroll-contain">{children}</div>
      </div>
    </div>
  );
}
