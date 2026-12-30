import { useCallback, useLayoutEffect, useRef, useState } from "react";

export interface IndicatorMetrics {
  left: number;
  top: number;
  width: number;
  height: number;
}

export function readIndicatorMetrics(
  el: HTMLElement | null | undefined
): IndicatorMetrics | null {
  if (!el || el.offsetWidth <= 0 || el.offsetHeight <= 0) {
    return null;
  }
  return {
    left: el.offsetLeft,
    top: el.offsetTop,
    width: el.offsetWidth,
    height: el.offsetHeight,
  };
}

export function useSpringIndicator<T extends HTMLElement>(
  activeKey: string | number,
  layoutKey?: string | number
) {
  const containerNodeRef = useRef<T | null>(null);
  const itemRefs = useRef<Map<string | number, HTMLElement>>(new Map());
  const itemCallbacksRef = useRef<Map<string | number, (el: HTMLElement | null) => void>>(
    new Map()
  );
  const activeKeyRef = useRef(activeKey);
  activeKeyRef.current = activeKey;
  const hasMeasuredRef = useRef(false);
  const animateRafRef = useRef<number | null>(null);

  const [containerVersion, setContainerVersion] = useState(0);
  const [metrics, setMetrics] = useState<IndicatorMetrics | null>(null);
  const [animate, setAnimate] = useState(false);

  const cancelAnimateRaf = useCallback(() => {
    if (animateRafRef.current !== null) {
      cancelAnimationFrame(animateRafRef.current);
      animateRafRef.current = null;
    }
  }, []);

  const containerRef = useCallback(
    (node: T | null) => {
      if (containerNodeRef.current === node) {
        return;
      }
      containerNodeRef.current = node;
      if (node) {
        setContainerVersion((v) => v + 1);
      } else {
        cancelAnimateRaf();
        hasMeasuredRef.current = false;
        setAnimate(false);
        setMetrics(null);
      }
    },
    [cancelAnimateRaf]
  );

  const registerItem = useCallback((key: string | number) => {
    const existing = itemCallbacksRef.current.get(key);
    if (existing) {
      return existing;
    }
    const cb = (el: HTMLElement | null) => {
      const prevEl = itemRefs.current.get(key);
      if (el) {
        itemRefs.current.set(key, el);
        if (prevEl !== el && key === activeKeyRef.current) {
          setContainerVersion((v) => v + 1);
        }
      } else {
        itemRefs.current.delete(key);
      }
    };
    itemCallbacksRef.current.set(key, cb);
    return cb;
  }, []);

  const measure = useCallback(() => {
    const next = readIndicatorMetrics(itemRefs.current.get(activeKey));
    if (!next) {
      cancelAnimateRaf();
      hasMeasuredRef.current = false;
      setAnimate(false);
      setMetrics(null);
      return;
    }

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
      cancelAnimateRaf();
      animateRafRef.current = requestAnimationFrame(() => {
        animateRafRef.current = null;
        setAnimate(true);
      });
    }
  }, [activeKey, layoutKey, cancelAnimateRaf]);

  useLayoutEffect(() => {
    measure();

    const container = containerNodeRef.current;
    let ro: ResizeObserver | null = null;
    if (container && typeof ResizeObserver !== "undefined") {
      ro = new ResizeObserver(() => measure());
      ro.observe(container);
    }
    const settleRaf = requestAnimationFrame(() => measure());
    window.addEventListener("resize", measure);

    return () => {
      cancelAnimationFrame(settleRaf);
      cancelAnimateRaf();
      ro?.disconnect();
      window.removeEventListener("resize", measure);
    };
  }, [measure, containerVersion, cancelAnimateRaf]);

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
