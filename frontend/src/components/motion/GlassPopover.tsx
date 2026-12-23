import { useEffect, useRef, useState } from "react";

interface GlassPopoverProps {
  trigger: React.ReactNode;
  content: React.ReactNode;
  align?: "start" | "center" | "end";
  side?: "top" | "bottom";
  ariaLabel?: string;
  className?: string;
  panelClassName?: string;
}

export function GlassPopover({
  trigger,
  content,
  align = "end",
  side = "bottom",
  ariaLabel,
  className = "",
  panelClassName = "",
}: GlassPopoverProps) {
  const [open, setOpen] = useState(false);
  const rootRef = useRef<HTMLDivElement | null>(null);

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

  const alignCls =
    align === "start"
      ? "left-0"
      : align === "center"
      ? "left-1/2 -translate-x-1/2"
      : "right-0";

  const sideCls = side === "top" ? "bottom-full mb-1.5" : "top-full mt-1.5";

  return (
    <div ref={rootRef} className={`relative inline-flex ${className}`}>
      <button
        type="button"
        aria-expanded={open}
        aria-label={ariaLabel}
        onClick={(e) => {
          e.stopPropagation();
          setOpen((prev) => !prev);
        }}
        className="inline-flex items-center focus:outline-none focus-visible:ring-2 focus-visible:ring-black/20 dark:focus-visible:ring-white/25 rounded-lg"
      >
        {trigger}
      </button>

      {open && (
        <div
          role="dialog"
          onClick={(e) => e.stopPropagation()}
          className={`glass-panel animate-modal-in absolute z-40 min-w-[210px] max-w-[min(86vw,320px)] rounded-xl p-3 text-left text-xs text-gray-700 dark:text-gray-200 ${sideCls} ${alignCls} ${panelClassName}`}
        >
          {content}
        </div>
      )}
    </div>
  );
}
