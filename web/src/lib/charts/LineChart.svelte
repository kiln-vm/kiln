<!--
  Lines over time on one axis. A crosshair follows the pointer and a
  tooltip lists every series at that moment. Two or more series get a
  legend above the plot.
-->
<script lang="ts">
  import { clock } from './scale';

  export type Series = { name: string; color: string; values: (number | null)[] };

  let { series, times, span, min = 1, format, extra, height = 150, label }: {
    series: Series[];
    times: number[];
    span: number;
    /** The top of the axis is at least this. */
    min?: number;
    format: (v: number) => string;
    /** More lines for the tooltip at a column. */
    extra?: (col: number) => string[];
    height?: number;
    label: string;
  } = $props();

  const L = 52, R = 10, T = 8, B = 20;
  let width = $state(600);
  const plotW = $derived(Math.max(50, width - L - R));
  const plotH = $derived(height - T - B);
  // A round step (1, 2 or 5 × 10ⁿ) giving at most 5 intervals, and the
  // first multiple of it at or above the data.
  const step = $derived.by(() => {
    let m = min;
    for (const s of series) for (const v of s.values) if (v != null && v > m) m = v;
    const raw = m / 5;
    const p = Math.pow(10, Math.floor(Math.log10(raw)));
    const n = raw / p;
    return (n <= 1 ? 1 : n <= 2 ? 2 : n <= 5 ? 5 : 10) * p;
  });
  const max = $derived.by(() => {
    let m = min;
    for (const s of series) for (const v of s.values) if (v != null && v > m) m = v;
    return Math.ceil(m / step) * step;
  });
  const offset = $derived(span - times.length);
  const x = (c: number) => L + ((offset + c) / Math.max(1, span - 1)) * plotW;
  const y = (v: number) => T + plotH - (v / max) * plotH;
  function path(values: (number | null)[]): string {
    let d = '';
    let pen = false;
    values.forEach((v, c) => {
      if (v == null) { pen = false; return; }
      d += `${pen ? 'L' : 'M'}${x(c).toFixed(1)},${y(v).toFixed(1)}`;
      pen = true;
    });
    return d;
  }
  const yticks = $derived(Array.from({ length: Math.round(max / step) + 1 }, (_, i) => i * step));
  const xticks = $derived.by(() => {
    const step = Math.max(1, Math.round(times.length / 4));
    const out: number[] = [];
    for (let c = times.length - 1; c >= 0; c -= step) out.push(c);
    return out;
  });

  let col = $state<number | null>(null);
  function move(e: PointerEvent) {
    const box = (e.currentTarget as SVGElement).getBoundingClientRect();
    const c = Math.round(((e.clientX - box.left - L) / plotW) * (span - 1)) - offset;
    col = c >= 0 && c < times.length ? c : null;
  }
</script>

<div class="wrap" bind:clientWidth={width}>
  {#if series.length > 1}
    <div class="legend">
      {#each series as s (s.name)}<span><i style:background={s.color}></i>{s.name}</span>{/each}
    </div>
  {/if}
  <svg {width} {height} role="img" aria-label={label} onpointermove={move} onpointerleave={() => (col = null)}>
    {#each yticks as t (t)}
      <line x1={L} x2={L + plotW} y1={y(t)} y2={y(t)} class="grid" />
      <text x={L - 6} y={y(t)} class="ylab">{format(t)}</text>
    {/each}
    {#each xticks as c (c)}<text x={x(c)} y={height - 5} class="xlab">{clock(times[c]!)}</text>{/each}
    {#each series as s (s.name)}
      <path d={path(s.values)} stroke={s.color} />
    {/each}
    {#if col != null}
      <line x1={x(col)} x2={x(col)} y1={T} y2={T + plotH} class="cross" />
      {#each series as s (s.name)}
        {@const v = s.values[col]}
        {#if v != null}<circle cx={x(col)} cy={y(v)} r="4" fill={s.color} />{/if}
      {/each}
    {/if}
  </svg>
  {#if col != null}
    <div class="tip" style:left={`${Math.min(x(col) + 12, width - 210)}px`} style:top={`${T + 4}px`}>
      <span class="m">{clock(times[col]!)}</span>
      {#each series as s (s.name)}
        {@const v = s.values[col]}
        <div><i style:background={s.color}></i>{s.name} <span class="m">{v == null ? '—' : format(v)}</span></div>
      {/each}
      {#each extra?.(col) ?? [] as line (line)}<div class="muted">{line}</div>{/each}
    </div>
  {/if}
</div>

<style>
  .wrap { position: relative; }
  svg { display: block; font-size: 10.5px; }
  .grid { stroke: var(--line-faint); stroke-width: 1; }
  .ylab { fill: var(--text-3); text-anchor: end; dominant-baseline: central; font-variant-numeric: tabular-nums; }
  .xlab { fill: var(--text-3); text-anchor: middle; font-variant-numeric: tabular-nums; }
  path { fill: none; stroke-width: 2; stroke-linejoin: round; stroke-linecap: round; }
  circle { stroke: var(--panel); stroke-width: 2; }
  .cross { stroke: var(--text-3); stroke-width: 1; stroke-dasharray: 3 3; }
  .legend { display: flex; gap: 14px; margin-bottom: 4px; font-size: 12px; color: var(--text-2, var(--text)); }
  i { display: inline-block; width: 10px; height: 3px; margin-right: 5px; vertical-align: middle; border-radius: 2px; }
  .tip { position: absolute; z-index: 2; pointer-events: none; min-width: 170px; padding: 6px 8px; background: var(--panel); border: 1px solid var(--line); box-shadow: 0 2px 6px var(--shadow); font-size: 12px; line-height: 1.6; }
  .tip .muted { font-size: 11.5px; }
</style>
