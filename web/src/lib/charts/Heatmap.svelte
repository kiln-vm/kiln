<!--
  A grid of cells over time: one row per CPU or vCPU, one column per
  sample, shaded by how busy it was (one hue, light to dark). Hovering a
  cell shows its row, time and value.
-->
<script lang="ts">
  import { busyColor, clock, pct } from './scale';

  let { rows, times, values, span, gaps = [], detail, label }: {
    rows: string[];
    /** Sample times, oldest first; the last column is the newest. */
    times: number[];
    /** values[row][column], 0–100. */
    values: (number | null)[][];
    /** How many columns the width stands for, so time keeps its scale. */
    span: number;
    /** Rows that start a new group: a small gap goes above them. */
    gaps?: number[];
    detail?: (row: number, col: number) => string | undefined;
    label: string;
  } = $props();

  const LEFT = 64;
  const GAP = 4;
  let width = $state(600);
  const rowH = $derived(rows.length > 20 ? 9 : rows.length > 10 ? 11 : 14);
  // Dense grids label every other row.
  const every = $derived(rows.length > 20 ? 2 : 1);
  const top = (r: number) => r * rowH + gaps.filter((g) => g <= r && g > 0).length * GAP;
  const height = $derived(rows.length ? top(rows.length - 1) + rowH : 0);
  const plotW = $derived(Math.max(50, width - LEFT));
  const cellW = $derived(plotW / span);
  const offset = $derived(span - times.length);
  const x = (col: number) => LEFT + (offset + col) * cellW;

  let hover = $state<{ r: number; c: number; px: number; py: number } | null>(null);
  function move(e: PointerEvent) {
    const box = (e.currentTarget as SVGElement).getBoundingClientRect();
    const px = e.clientX - box.left;
    const py = e.clientY - box.top;
    const c = Math.floor((px - LEFT) / cellW) - offset;
    let r = -1;
    for (let i = 0; i < rows.length; i++) if (py >= top(i) && py < top(i) + rowH) r = i;
    hover = c >= 0 && c < times.length && r >= 0 ? { r, c, px, py } : null;
  }
  const ticks = $derived.by(() => {
    if (!times.length) return [];
    const step = Math.max(1, Math.round(times.length / 4));
    const out: number[] = [];
    for (let c = times.length - 1; c >= 0; c -= step) out.push(c);
    return out;
  });
</script>

<div class="wrap" bind:clientWidth={width}>
  <svg width={width} height={height + 18} role="img" aria-label={label}
    onpointermove={move} onpointerleave={() => (hover = null)}>
    {#each rows as name, r (r)}
      {#if r % every === 0}<text x={LEFT - 6} y={top(r) + rowH / 2} class="row" class:small={rowH < 10}>{name}</text>{/if}
      {#each values[r] ?? [] as v, c (c)}
        {#if v != null}<rect x={x(c)} y={top(r)} width={Math.max(cellW - (cellW > 3 ? 1 : 0), 0.5)} height={rowH - 1} fill={busyColor(v)} />{/if}
      {/each}
    {/each}
    {#each ticks as c (c)}
      <text x={x(c) + cellW / 2} y={height + 13} class="tick">{clock(times[c]!)}</text>
    {/each}
    {#if hover}
      <rect x={x(hover.c) - 0.5} y={top(hover.r) - 0.5} width={cellW} height={rowH} class="focus" />
    {/if}
  </svg>
  {#if hover}
    {@const v = values[hover.r]?.[hover.c]}
    <div class="tip" style:left={`${Math.min(hover.px + 12, width - 190)}px`} style:top={`${hover.py + 12}px`}>
      <strong>{rows[hover.r]}</strong> <span class="m">{clock(times[hover.c]!)}</span><br />
      忙碌 <span class="m">{pct(v)}</span>
      {#if detail?.(hover.r, hover.c)}<br />{detail(hover.r, hover.c)}{/if}
    </div>
  {/if}
  <div class="legend" aria-hidden="true">
    <span>空闲</span><span class="ramp" style:background={`linear-gradient(90deg, ${busyColor(0)}, ${busyColor(50)}, ${busyColor(100)})`}></span><span>满载</span>
  </div>
</div>

<style>
  .wrap { position: relative; }
  svg { display: block; font-size: 10.5px; }
  .row { fill: var(--text-3); text-anchor: end; dominant-baseline: central; font-variant-numeric: tabular-nums; }
  .row.small { font-size: 9.5px; }
  .tick { fill: var(--text-3); text-anchor: middle; font-variant-numeric: tabular-nums; }
  .focus { fill: none; stroke: var(--text); stroke-width: 1.5; }
  .tip { position: absolute; z-index: 2; pointer-events: none; min-width: 150px; padding: 6px 8px; background: var(--panel); border: 1px solid var(--line); box-shadow: 0 2px 6px var(--shadow); font-size: 12px; line-height: 1.6; }
  .legend { display: flex; align-items: center; gap: 6px; justify-content: flex-end; margin-top: 4px; font-size: 11px; color: var(--text-3); }
  .ramp { width: 120px; height: 8px; }
</style>
