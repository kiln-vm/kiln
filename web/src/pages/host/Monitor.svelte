<!--
  The host's monitoring: how busy each CPU was, grouped by L3 cache, and
  which VM's vCPUs ran where.
-->
<script lang="ts">
  import type { HostInfo } from '../../lib/api/types';
  import Heatmap from '../../lib/charts/Heatmap.svelte';
  import Hints from '../../lib/charts/Hints.svelte';
  import LineChart from '../../lib/charts/LineChart.svelte';
  import Window from '../../lib/charts/Window.svelte';
  import { series, pct } from '../../lib/charts/scale';
  import { live } from '../../lib/live.svelte';

  let { host }: { host: HostInfo | null } = $props();

  let minutes = $state(5);
  const span = $derived(Math.round((minutes * 60_000) / live.statsInterval));
  const samples = $derived(live.stats.slice(-span));
  const times = $derived(samples.map((s) => s.time));
  const last = $derived(samples.at(-1) ?? null);

  // L3 groups, each a sorted CPU list; without topology, one group.
  const groups = $derived.by(() => {
    const ids = [...new Set(samples.flatMap((s) => s.host.cpus.map((c) => c.cpu)))].sort((a, b) => a - b);
    const seen = new Map<string, number[]>();
    for (const id of ids) {
      const l3 = host?.cpu.cpus.find((c) => c.id === id)?.l3 ?? [];
      const key = l3.join(',');
      seen.set(key, [...(seen.get(key) ?? []), id]);
    }
    return [...seen.values()];
  });
  const order = $derived(groups.flat());
  const gaps = $derived(groups.slice(1).map((_, i) => groups.slice(0, i + 1).flat().length));
  const grid = $derived(order.map((id) => samples.map((s) => s.host.cpus.find((c) => c.cpu === id)?.busy ?? null)));
  const range = (g: number[]) => (g.length ? `CPU ${g[0]}–${g.at(-1)}` : '');
  const groupLines = $derived(
    groups.map((g, i) => ({
      name: groups.length > 1 ? `${range(g)}（L3 #${i + 1}）` : '全部 CPU',
      color: series()[i] ?? 'var(--text-4)',
      values: samples.map((s) => {
        const xs = s.host.cpus.filter((c) => g.includes(c.cpu)).map((c) => c.busy);
        return xs.length ? xs.reduce((a, b) => a + b, 0) / xs.length : null;
      }),
    })),
  );

  /** "win11 vCPU 3" for the vCPUs that ran on `cpu` in a sample. */
  function guests(col: number, cpu: number): string | undefined {
    const s = samples[col];
    if (!s) return undefined;
    const on = s.vms.flatMap((v) => v.vcpus.filter((x) => x.host_cpu === cpu).map((x) => `${v.vm} vCPU ${x.index}`));
    return on.length ? `在这里跑过：${on.join('、')}` : undefined;
  }
  const avg = $derived(last ? last.host.cpus.reduce((a, c) => a + c.busy, 0) / Math.max(1, last.host.cpus.length) : null);
  const top = $derived(last?.host.cpus.reduce((a, b) => (b.busy > a.busy ? b : a), last.host.cpus[0]!) ?? null);
</script>

<div class="pad">
  <section class="panel" aria-labelledby="h-hints">
    <h2 id="h-hints">提示</h2>
    <Hints hints={[...(last?.host.hints ?? []), ...(last?.vms.flatMap((v) => (v.hints ?? []).map((h) => ({ ...h, message: `${v.vm}：${h.message}` }))) ?? [])]}
      ready={samples.length >= 5} calm={`没有发现问题。时钟源 ${last?.host.clocksource ?? '—'}。`} />
  </section>

  <div class="tiles">
    <div class="tile"><span class="lbl">平均忙碌</span><span class="num m">{pct(avg)}</span><span class="muted">{last ? `${last.host.cpus.length} 个 CPU` : ''}</span></div>
    <div class="tile"><span class="lbl">最忙的 CPU</span><span class="num m">{pct(top?.busy)}</span><span class="muted">{top ? `CPU ${top.cpu}` : ''}</span></div>
    <div class="tile"><span class="lbl">运行中的虚拟机</span><span class="num m">{last?.vms.length ?? 0}</span><span class="muted">{last?.vms.map((v) => v.vm).join('、') ?? ''}</span></div>
    <div class="tile"><span class="lbl">时钟源</span><span class="num m">{last?.host.clocksource ?? '—'}</span><span class="muted">tsc 最好</span></div>
  </div>

  <div class="bar"><Window bind:minutes /><span class="muted">每 2 秒一次；按 L3 缓存分组</span></div>

  <section class="panel" aria-labelledby="h-heat">
    <h2 id="h-heat">每个 CPU 的忙碌程度</h2>
    <div class="chart">
      {#if samples.length}
        <Heatmap label="每个宿主机 CPU 随时间的忙碌程度" rows={order.map((c) => `CPU ${c}`)} {times} values={grid} {span} {gaps}
          detail={(r, c) => guests(c, order[r]!)} />
      {:else}
        <p class="empty muted">还没有数据，几秒后出现。</p>
      {/if}
    </div>
  </section>

  <section class="panel" aria-labelledby="h-line">
    <h2 id="h-line">各 L3 组的平均忙碌</h2>
    <div class="chart">
      <LineChart label="各 L3 缓存组的平均忙碌" {times} {span} min={10} format={(v) => `${Math.round(v)}%`} series={groupLines} />
    </div>
  </section>
</div>

<style>
  .pad { padding: 12px 16px 16px; display: flex; flex-direction: column; gap: 12px; }
  .empty { margin: 0; padding: 4px 0; font-size: 12.5px; }
  .tiles { display: grid; grid-template-columns: repeat(auto-fit, minmax(170px, 1fr)); border: 1px solid var(--line); background: var(--panel); }
  .tile { display: flex; flex-direction: column; gap: 2px; padding: 8px 12px; border-right: 1px solid var(--line-faint); }
  .tile:last-child { border-right: 0; }
  .lbl { font-size: 12px; color: var(--text-3); }
  .num { font-size: 22px; font-weight: 600; }
  .tile .muted { font-size: 11.5px; }
  .bar { display: flex; gap: 12px; align-items: center; font-size: 12px; }
  .chart { padding: 10px 12px 8px; }
</style>
