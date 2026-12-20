// Memory and disk sizes as the configuration writes them (`16G`, `512M`)
// and as forms edit them: a number and a unit.

export type SizeUnit = 'G' | 'M';

const UNIT: Record<string, SizeUnit | 'T' | 'K'> = { k: 'K', m: 'M', g: 'G', t: 'T' };

/** `16G`, `16GiB`, `8192M` → number and unit; terabytes become gigabytes. */
export function parseSize(text: string): { value: number; unit: SizeUnit } | null {
  const m = /^\s*(\d+(?:\.\d+)?)\s*([kmgt])?(?:i?b)?\s*$/i.exec(text ?? '');
  if (!m) return null;
  const n = Number(m[1]);
  const u = UNIT[(m[2] ?? 'm').toLowerCase()] ?? 'M';
  if (u === 'T') return { value: n * 1024, unit: 'G' };
  if (u === 'K') return { value: n / 1024, unit: 'M' };
  return { value: n, unit: u };
}

/** Number and unit → `16G`. */
export function formatSize(value: number, unit: SizeUnit): string {
  return `${value}${unit}`;
}

/** In MiB, for comparing with the host's memory. */
export function sizeMib(value: number, unit: SizeUnit): number {
  return unit === 'G' ? value * 1024 : value;
}
