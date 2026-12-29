import { useCallback, useLayoutEffect, useRef, useState } from "react";

interface IndicatorMetrics {
  left: number;
  top: number;
  width: number;
  height: number;
}

export function useSpringIndicator<T extends HTMLElement>(
  activeKey: string | number,
  layoutKey?: string | number
) {
  const containerRef = useRef<T | null>(null);
  const itemRefs = useRef<Map<string | number, HTMLElement>>(new Map());
  const hasMeasuredRef = useRef(false);

  const [metrics, setMetrics] = useState<IndicatorMetrics | null>(null);
  const [animate, setAnimate] = useState(false);

  const registerItem = useCallback(
    (key: string | number) => (el: HTMLElement | null) => {
      if (el) {
        itemRefs.current.set(key, el);
      } else {
        itemRefs.current.delete(key);
      }
    },
    []
  );

  const measure = useCallback(() => {
    const activeEl = itemRefs.current.get(activeKey);
    if (!activeEl) {
      setMetrics(null);
      return;
    }

    const next: IndicatorMetrics = {
      left: activeEl.offsetLeft,
      top: activeEl.offsetTop,
      width: activeEl.offsetWidth,
      height: activeEl.offsetHeight,
    };

    setMetrics((prev) => {
      if (
        prev &&
        prev.left === next.left &&
        prev.top === next.top &&
        prev.width === next.width &&
        prev.height === next.height
      ) {
        return prev;
      }
      return next;
    });

    if (!hasMeasuredRef.current) {
      hasMeasuredRef.current = true;
      requestAnimationFrame(() => setAnimate(true));
    }
  }, [activeKey, layoutKey]);

  useLayoutEffect(() => {
    measure();

    const container = containerRef.current;
    let ro: ResizeObserver | null = null;
    if (container && typeof ResizeObserver !== "undefined") {
      ro = new ResizeObserver(() => measure());
      ro.observe(container);
    }
    window.addEventListener("resize", measure);

    return () => {
      ro?.disconnect();
      window.removeEventListener("resize", measure);
    };
  }, [measure]);

  const indicatorStyle: React.CSSProperties = metrics
    ? {
        transform: `translate3d(${metrics.left}px, ${metrics.top}px, 0)`,
        width: `${metrics.width}px`,
        height: `${metrics.height}px`,
        opacity: 1,
      }
    : {
        opacity: 0,
      };

  return {
    containerRef,
    registerItem,
    indicatorStyle,
    ready: metrics !== null,
    animate,
  };
}
