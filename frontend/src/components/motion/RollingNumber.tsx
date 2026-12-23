import { useEffect, useRef } from "react";

interface RollingNumberProps {
  value: number | null | undefined;
  format: (value: number) => string;
  fallback?: string;
  flashOnChange?: boolean;
  className?: string;
}

const DIGITS = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9];
const CELL_EM = 1.15;

function DigitRoller({ digit }: { digit: number }) {
  return (
    <span
      aria-hidden="true"
      className="inline-block overflow-hidden align-top select-none"
      style={{
        height: `${CELL_EM}em`,
        lineHeight: `${CELL_EM}em`,
      }}
    >
      <span
        className="flex flex-col motion-digit-roller"
        style={{
          height: `${CELL_EM * 10}em`,
          transform: `translate3d(0, -${digit * CELL_EM}em, 0)`,
        }}
      >
        {DIGITS.map((d) => (
          <span
            key={d}
            className="block shrink-0 text-center"
            style={{
              height: `${CELL_EM}em`,
              lineHeight: `${CELL_EM}em`,
            }}
          >
            {d}
          </span>
        ))}
      </span>
    </span>
  );
}

export function RollingNumber({
  value,
  format,
  fallback = "--",
  flashOnChange = false,
  className = "",
}: RollingNumberProps) {
  const isValid = value !== null && value !== undefined && Number.isFinite(value);
  const formatted = isValid ? format(value) : fallback;

  const spanRef = useRef<HTMLSpanElement | null>(null);
  const prevValueRef = useRef<number | null>(null);

  useEffect(() => {
    if (!isValid) {
      prevValueRef.current = null;
      return;
    }
    const prev = prevValueRef.current;
    prevValueRef.current = value;

    if (!flashOnChange || prev === null || prev === value) return;
    const el = spanRef.current;
    if (!el) return;

    const cls = value > prev ? "motion-delta-up" : "motion-delta-down";
    el.classList.remove("motion-delta-up", "motion-delta-down");
    void el.offsetWidth;
    el.classList.add(cls);

    const timer = window.setTimeout(() => {
      el.classList.remove(cls);
    }, 680);
    return () => window.clearTimeout(timer);
  }, [value, isValid, flashOnChange]);

  const chars = Array.from(formatted);

  return (
    <span
      ref={spanRef}
      aria-label={formatted}
      className={`inline-flex items-center rounded px-0.5 -mx-0.5 ${className}`}
      style={{ lineHeight: `${CELL_EM}em` }}
    >
      <span className="sr-only">{formatted}</span>
      {chars.map((ch, idx) => {
        const code = ch.charCodeAt(0);
        if (code >= 48 && code <= 57) {
          const fromRight = chars.length - 1 - idx;
          return <DigitRoller key={`d-${fromRight}`} digit={code - 48} />;
        }
        return (
          <span
            key={`c-${idx}-${ch}`}
            aria-hidden="true"
            className="inline-block"
            style={{
              height: `${CELL_EM}em`,
              lineHeight: `${CELL_EM}em`,
            }}
          >
            {ch === " " ? "\u00A0" : ch}
          </span>
        );
      })}
    </span>
  );
}
