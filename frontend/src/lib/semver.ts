/**
 * Compare two semver-like version strings numerically (ignoring a leading `v`/`V`
 * and any prerelease suffix after `-`).
 *
 * Returns a positive number if `a > b`, negative if `a < b`, or `0` if equal.
 */
export function compareSemver(a: string, b: string): number {
  const parse = (v: string) =>
    String(v ?? "")
      .trim()
      .replace(/^v/i, "")
      .split("-")[0]
      .split(".")
      .map((n) => parseInt(n, 10) || 0);
  const pa = parse(a);
  const pb = parse(b);
  const len = Math.max(pa.length, pb.length);
  for (let i = 0; i < len; i += 1) {
    const diff = (pa[i] || 0) - (pb[i] || 0);
    if (diff !== 0) return diff;
  }
  return 0;
}
