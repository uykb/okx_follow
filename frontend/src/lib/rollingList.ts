export const SIGNAL_LOGS_ROLLING_LIMIT = 20;
export const COPY_ORDERS_ROLLING_LIMIT = 50;
export const MARTIN_FILLS_ROLLING_LIMIT = 20;
export const MARTIN_ALERTS_ROLLING_LIMIT = 50;

export interface RollingItem<T> {
  seq: number;
  item: T;
}

/**
 * Slices `items` (ordered newest-first) to at most `limit` entries and assigns
 * rolling 1-based sequence numbers (`#1`, `#2`, `#3`, ...). When a newer entry
 * arrives past `limit`, it takes `#1`, previous entries shift down, and the
 * oldest entry beyond `limit` is evicted.
 */
export function toRollingList<T>(items: readonly T[], limit: number): RollingItem<T>[] {
  const cap = Math.max(1, Math.floor(limit));
  return items.slice(0, cap).map((item, idx) => ({
    seq: idx + 1,
    item,
  }));
}
