import type { ReactNode } from "react";

interface GlassAccordionProps {
  open: boolean;
  children: ReactNode;
  className?: string;
}

export function GlassAccordion({ open, children, className = "" }: GlassAccordionProps) {
  return (
    <div
      aria-hidden={!open}
      className={`grid motion-accordion ${
        open ? "grid-rows-[1fr] opacity-100" : "grid-rows-[0fr] opacity-0 pointer-events-none"
      } ${className}`}
    >
      <div className="overflow-hidden min-h-0">{children}</div>
    </div>
  );
}
