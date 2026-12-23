import { useEffect, useRef, useState } from "react";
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
}

export function GlassSelect({
  value,
  options,
  onChange,
  ariaLabel,
  placeholder = "请选择...",
  className = "",
}: GlassSelectProps) {
  const [open, setOpen] = useState(false);
  const rootRef = useRef<HTMLDivElement | null>(null);

  const selected = options.find((opt) => String(opt.value) === String(value));

  useEffect(() => {
    if (!open) return;

    const handlePointerDown = (e: PointerEvent) => {
      if (rootRef.current && !rootRef.current.contains(e.target as Node)) {
        setOpen(false);
      }
    };

    const handleKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        setOpen(false);
      }
    };

    document.addEventListener("pointerdown", handlePointerDown);
    window.addEventListener("keydown", handleKeyDown);
    return () => {
      document.removeEventListener("pointerdown", handlePointerDown);
      window.removeEventListener("keydown", handleKeyDown);
    };
  }, [open]);

  return (
    <div ref={rootRef} className={`relative ${className}`}>
      <button
        type="button"
        aria-haspopup="listbox"
        aria-expanded={open}
        aria-label={ariaLabel}
        onClick={() => setOpen((prev) => !prev)}
        className="glass-surface w-full inline-flex items-center justify-between gap-2 px-3 py-2 rounded-xl text-xs md:text-sm font-semibold text-gray-900 dark:text-white hover:bg-surface-hover transition-colors focus:outline-none focus-visible:ring-2 focus-visible:ring-black/15 dark:focus-visible:ring-white/20"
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
          className={`w-4 h-4 text-gray-400 shrink-0 transition-transform duration-200 ${
            open ? "rotate-180" : ""
          }`}
        />
      </button>

      {open && (
        <div
          role="listbox"
          className="glass-panel animate-modal-in absolute right-0 top-full mt-1.5 z-40 min-w-full w-max max-w-[min(88vw,320px)] max-h-60 overflow-y-auto rounded-xl p-1.5 space-y-0.5"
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
        </div>
      )}
    </div>
  );
}
