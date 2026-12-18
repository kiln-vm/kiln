// Shared bits of the monitoring charts.

/** Busy 0–100 % on one blue ramp, light to dark; null is no data. */
export function busyColor(v: number | null | undefined): string {
  if (v == null) return 'transparent';
  const t = Math.max(0, Math.min(1, v / 100));
  // From #edf3fa (idle) to #0b3f80 (full), in a roughly even lightness ramp.
  const a = [0xed, 0xf3, 0xfa];
  const b = [0x0b, 0x3f, 0x80];
  const c = a.map((x, i) => Math.round(x + (b[i]! - x) * Math.pow(t, 0.8)));
  return `rgb(${c[0]} ${c[1]} ${c[2]})`;
}

export const clock = (ms: number) =>
  new Date(ms).toLocaleTimeString('zh-CN', { hour12: false, hour: '2-digit', minute: '2-digit', second: '2-digit' });

/** 12345 → "1.2 万", 800000 → "80 万". */
export function count(n: number): string {
  if (n >= 10_000) return `${(n / 10_000).toFixed(n >= 100_000 ? 0 : 1)} 万`;
  return Math.round(n).toLocaleString('zh-CN');
}

export const pct = (n: number | null | undefined) => (n == null ? '—' : `${n.toFixed(n < 10 && n > 0 ? 1 : 0)}%`);

/** Categorical slots 1 and 2 of the validated reference palette. */
export const SERIES = ['#257de0', '#f47230', '#00b894'] as const;
