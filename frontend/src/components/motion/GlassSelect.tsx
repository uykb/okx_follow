import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { Check, ChevronDown } from "lucide-react";

export interface GlassSelectOption {
  value: string | number;
  label: string;
  meta?: string;
  disabled?: boolean;
}

interface GlassSelectProps {
  value: string | number;
  options: GlassSelectOption[];
  onChange: (value: string) => void;
  ariaLabel?: string;
  placeholder?: string;
  className?: string;
  size?: "default" | "sm";
  triggerClassName?: string;
}

export function GlassSelect({
  value,
  options,
  onChange,
  ariaLabel,
  placeholder = "请选择...",
  className = "",
  size = "default",
  triggerClassName = "",
}: GlassSelectProps) {
  const [open, setOpen] = useState(false);
  const rootRef = useRef<HTMLDivElement | null>(null);
  const listboxRef = useRef<HTMLDivElement | null>(null);
  const [pos, setPos] = useState<{
    left: number;
    top?: number;
    bottom?: number;
    minWidth: number;
  } | null>(null);

  const selected = options.find((opt) => String(opt.value) === String(value));

  const updatePosition = useCallback(() => {
    const el = rootRef.current;
    if (!el) return;
    const rect = el.getBoundingClientRect();
    const openUp = window.innerHeight - rect.bottom < 220 && rect.top > 220;
    const maxW = Math.min(window.innerWidth * 0.88, 320);
    const minWidth = Math.min(rect.width, maxW);
    const left = Math.max(8, Math.min(rect.left, window.innerWidth - minWidth - 8));
    setPos(
      openUp
        ? { left, bottom: window.innerHeight - rect.top + 6, minWidth }
        : { left, top: rect.bottom + 6, minWidth }
    );
  }, []);

  useLayoutEffect(() => {
    if (!open) {
      setPos(null);
      return;
    }
    updatePosition();
  }, [open, updatePosition]);

  useEffect(() => {
    if (!open) return;

    const handlePointerDown = (e: PointerEvent) => {
      const target = e.target as Node;
      if (rootRef.current?.contains(target)) return;
      if (listboxRef.current?.contains(target)) return;
      setOpen(false);
    };

    const handleKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        setOpen(false);
      }
    };

    const handleScroll = (e: Event) => {
      if (listboxRef.current && e.target instanceof Node && listboxRef.current.contains(e.target)) {
        return;
      }
      setOpen(false);
    };

    const handleResize = () => updatePosition();

    document.addEventListener("pointerdown", handlePointerDown);
    window.addEventListener("keydown", handleKeyDown);
    window.addEventListener("resize", handleResize);
    window.addEventListener("scroll", handleScroll, true);
    return () => {
      document.removeEventListener("pointerdown", handlePointerDown);
      window.removeEventListener("keydown", handleKeyDown);
      window.removeEventListener("resize", handleResize);
      window.removeEventListener("scroll", handleScroll, true);
    };
  }, [open, updatePosition]);

  const sizeCls =
    size === "sm"
      ? "h-8 px-2.5 rounded-lg text-xs font-medium bg-surface border border-surface-border"
      : "glass-surface px-3 py-2 rounded-xl text-xs md:text-sm font-semibold";

  return (
    <div ref={rootRef} className={`relative ${className}`}>
      <button
        type="button"
        aria-haspopup="listbox"
        aria-expanded={open}
        aria-label={ariaLabel}
        onClick={() => setOpen((prev) => !prev)}
        className={`w-full inline-flex items-center justify-between gap-2 text-gray-900 dark:text-white hover:bg-surface-hover transition-colors focus:outline-none focus-visible:ring-2 focus-visible:ring-black/15 dark:focus-visible:ring-white/20 ${sizeCls} ${triggerClassName}`}
      >
        <span className="flex items-center gap-2 min-w-0 truncate">
          <span className="truncate">{selected ? selected.label : placeholder}</span>
          {selected?.meta && (
            <span className="px-1.5 py-0.5 rounded-md text-[10px] font-mono bg-surface-subtle border border-surface-border text-gray-500 dark:text-gray-400 shrink-0">
              {selected.meta}
            </span>
          )}
        </span>
        <ChevronDown
          className={`${size === "sm" ? "w-3.5 h-3.5" : "w-4 h-4"} text-gray-400 shrink-0 transition-transform duration-200 ${
            open ? "rotate-180" : ""
          }`}
        />
      </button>

      {open &&
        pos &&
        createPortal(
          <div
            ref={listboxRef}
            role="listbox"
            onClick={(e) => e.stopPropagation()}
            style={{
              position: "fixed",
              left: pos.left,
              top: pos.top,
              bottom: pos.bottom,
              minWidth: pos.minWidth,
            }}
            className="glass-panel animate-modal-in z-[80] w-max max-w-[min(88vw,320px)] max-h-60 overflow-y-auto rounded-xl p-1.5 space-y-0.5 shadow-xl"
          >
            {options.map((opt) => {
              const isSelected = String(opt.value) === String(value);
              return (
                <button
                  key={String(opt.value)}
                  type="button"
                  role="option"
                  aria-selected={isSelected}
                  disabled={opt.disabled}
                  onClick={() => {
                    if (opt.disabled) return;
                    onChange(String(opt.value));
                    setOpen(false);
                  }}
                  className={`w-full flex items-center justify-between gap-3 px-2.5 py-2 rounded-lg text-left text-xs font-medium transition-colors disabled:opacity-45 disabled:cursor-not-allowed ${
                    isSelected
                      ? "bg-black text-white dark:bg-white dark:text-black font-semibold"
                      : "text-gray-700 dark:text-gray-200 hover:bg-surface-hover"
                  }`}
                >
                  <span className="flex items-center gap-2 min-w-0">
                    <span className="truncate">{opt.label}</span>
                    {opt.meta && (
                      <span
                        className={`text-[10px] font-mono shrink-0 ${
                          isSelected
                            ? "text-white/75 dark:text-black/70"
                            : "text-gray-400 dark:text-gray-500"
                        }`}
                      >
                        {opt.meta}
                      </span>
                    )}
                  </span>
                  {isSelected && <Check className="w-3.5 h-3.5 shrink-0" />}
                </button>
              );
            })}
          </div>,
          document.body
        )}
    </div>
  );
}
