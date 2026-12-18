<!--
  A VM's monitoring: what each vCPU did over the last minutes, from the
  host side (run time, wait for a host CPU, VM exits), and what looks
  wrong.
-->
<script lang="ts">
  import type { VmSample } from '../../lib/api/types';
  import Heatmap from '../../lib/charts/Heatmap.svelte';
  import Hints from '../../lib/charts/Hints.svelte';
  import LineChart from '../../lib/charts/LineChart.svelte';
  import Window from '../../lib/charts/Window.svelte';
  import { series, count, pct } from '../../lib/charts/scale';
  import { live } from '../../lib/live.svelte';

  let { name, running }: { name: string; running: boolean } = $props();

  let minutes = $state(5);
  const span = $derived(Math.round((minutes * 60_000) / live.statsInterval));
  // This VM's samples in the window; a column per sample where it ran.
  const rows = $derived.by(() => {
    const out: { time: number; vm: VmSample }[] = [];
    for (const s of live.stats.slice(-span)) {
      const vm = s.vms.find((v) => v.vm === name);
      if (vm) out.push({ time: s.time, vm });
    }
    return out;
  });
  const times = $derived(rows.map((r) => r.time));
  const last = $derived(rows.at(-1)?.vm ?? null);
  const vcpuIds = $derived([...new Set(rows.flatMap((r) => r.vm.vcpus.map((v) => v.index)))].sort((a, b) => a - b));
  const grid = $derived(vcpuIds.map((i) => rows.map((r) => r.vm.vcpus.find((v) => v.index === i)?.busy ?? null)));

  const mean = (xs: number[]) => (xs.length ? xs.reduce((a, b) => a + b, 0) / xs.length : 0);
  const avgBusy = $derived(rows.map((r) => mean(r.vm.vcpus.map((v) => v.busy))));
  const maxWait = $derived(rows.map((r) => Math.max(0, ...r.vm.vcpus.map((v) => v.wait))));
  const exits = $derived(rows.map((r) => r.vm.exits?.total ?? null));
  const hasExits = $derived(exits.some((e) => e != null));

  const busiest = $derived(last ? last.vcpus.reduce((a, b) => (b.busy > a.busy ? b : a), last.vcpus[0]!) : null);

  function exitParts(col: number): string[] {
    const e = rows[col]?.vm.exits;
    if (!e) return [];
    const other = Math.max(0, e.total - e.halt - e.io - e.mmio - e.irq);
    return [`HLT ${count(e.halt)} · IO ${count(e.io)} · MMIO ${count(e.mmio)}`, `中断 ${count(e.irq)} · 其他 ${count(other)}`];
  }
</script>

<div class="pad">
  {#if !running && !rows.length}
    <section class="panel"><h2>监控</h2><p class="empty muted">虚拟机没在运行。启动后每 2 秒记录一次，网页保留最近 10 分钟。</p></section>
  {:else}
    <section class="panel" aria-labelledby="m-hints">
      <h2 id="m-hints">提示<span class="aside">按过去 30 秒判断</span></h2>
      <Hints hints={last?.hints ?? []} ready={rows.length >= 5} calm="过去 30 秒没有发现问题：vCPU 没有满载，没在等宿主机的 CPU，VM exit 不多。" />
    </section>

    <div class="tiles">
      <div class="tile"><span class="lbl">vCPU 平均忙碌</span><span class="num m">{pct(avgBusy.at(-1))}</span><span class="muted">{last ? `${last.vcpus.length} 个 vCPU` : ''}</span></div>
      <div class="tile"><span class="lbl">最忙的 vCPU</span><span class="num m">{pct(busiest?.busy)}</span><span class="muted">{busiest ? `vCPU ${busiest.index}${busiest.host_cpu != null ? `，在 CPU ${busiest.host_cpu}` : ''}` : ''}</span></div>
      <div class="tile"><span class="lbl">最长等待（steal）</span><span class="num m">{pct(maxWait.at(-1))}</span><span class="muted">准备好了却等宿主机的 CPU</span></div>
      <div class="tile"><span class="lbl">VM exit</span><span class="num m">{last?.exits ? count(last.exits.total) : '—'}</span><span class="muted">每秒，所有 vCPU 合计</span></div>
      <div class="tile"><span class="lbl">QEMU 其他线程</span><span class="num m">{pct(last?.other)}</span><span class="muted">IO、模拟设备，占一个核的比例</span></div>
    </div>

    <div class="bar"><Window bind:minutes /><span class="muted">每 2 秒一次，从宿主机这边量，不碰客户机</span></div>

    <section class="panel" aria-labelledby="m-heat">
      <h2 id="m-heat">每个 vCPU 的忙碌程度</h2>
      <div class="chart">
        <Heatmap label="每个 vCPU 随时间的忙碌程度" rows={vcpuIds.map((i) => `vCPU ${i}`)} {times} values={grid} {span}
          detail={(r, c) => {
            const v = rows[c]?.vm.vcpus.find((x) => x.index === vcpuIds[r]);
            return v ? `等待 ${pct(v.wait)}${v.host_cpu != null ? ` · 在 CPU ${v.host_cpu}` : ''}${v.exits ? ` · exit ${count(v.exits.total)}/秒` : ''}` : undefined;
          }} />
      </div>
    </section>

    <div class="two">
      <section class="panel" aria-labelledby="m-busy">
        <h2 id="m-busy">忙碌与等待</h2>
        <div class="chart">
          <LineChart label="vCPU 平均忙碌和最长等待" {times} {span} min={10} format={(v) => `${Math.round(v)}%`}
            series={[{ name: '平均忙碌', color: series()[0], values: avgBusy }, { name: '最长等待（steal）', color: series()[1], values: maxWait }]} />
        </div>
      </section>
      <section class="panel" aria-labelledby="m-exit">
        <h2 id="m-exit">VM exit（每秒）</h2>
        <div class="chart">
          {#if hasExits}
            <LineChart label="每秒 VM exit 次数" {times} {span} min={1000} format={count} extra={exitParts}
              series={[{ name: '全部', color: series()[0], values: exits }]} />
          {:else}
            <p class="empty muted">这个 QEMU 没有给出 KVM 的计数（需要 QEMU 7.1 以上的 query-stats）。</p>
          {/if}
        </div>
      </section>
    </div>

    {#if last}
      <section class="panel" aria-labelledby="m-table">
        <h2 id="m-table">现在<span class="aside">最近一次采样</span></h2>
        <table class="grid-table">
          <thead><tr><th>vCPU</th><th>宿主机线程</th><th>在 CPU</th><th class="r">忙碌</th><th class="r">等待</th><th class="r">exit/秒</th><th class="r">HLT</th><th class="r">IO</th><th class="r">MMIO</th><th class="r">中断</th></tr></thead>
          <tbody>
            {#each last.vcpus as v (v.index)}
              <tr>
                <td class="m">{v.index}</td><td class="m">{v.thread}</td><td class="m">{v.host_cpu ?? '—'}</td>
                <td class="r m"><span class="meter"><span style:width={`${v.busy}%`}></span></span>{pct(v.busy)}</td>
                <td class="r m" class:hot={v.wait >= 5}>{pct(v.wait)}</td>
                <td class="r m">{v.exits ? count(v.exits.total) : '—'}</td>
                <td class="r m">{v.exits ? count(v.exits.halt) : '—'}</td>
                <td class="r m">{v.exits ? count(v.exits.io) : '—'}</td>
                <td class="r m">{v.exits ? count(v.exits.mmio) : '—'}</td>
                <td class="r m">{v.exits ? count(v.exits.irq) : '—'}</td>
              </tr>
            {/each}
          </tbody>
        </table>
      </section>
    {/if}
  {/if}
</div>

<style>
  .pad { padding: 12px 16px 16px; display: flex; flex-direction: column; gap: 12px; }
  .empty { margin: 0; padding: 10px 12px; font-size: 12.5px; }
  .tiles { display: grid; grid-template-columns: repeat(auto-fit, minmax(170px, 1fr)); border: 1px solid var(--line); background: var(--panel); }
  .tile { display: flex; flex-direction: column; gap: 2px; padding: 8px 12px; border-right: 1px solid var(--line-faint); }
  .tile:last-child { border-right: 0; }
  .lbl { font-size: 12px; color: var(--text-3); }
  .num { font-size: 22px; font-weight: 600; }
  .tile .muted { font-size: 11.5px; }
  .bar { display: flex; gap: 12px; align-items: center; font-size: 12px; }
  .chart { padding: 10px 12px 8px; }
  .two { display: grid; grid-template-columns: repeat(auto-fit, minmax(420px, 1fr)); gap: 12px; }
  .grid-table { width: 100%; border-collapse: collapse; font-size: 12.5px; }
  .grid-table th, .grid-table td { padding: 5px 10px; border-bottom: 1px solid var(--line-faint); text-align: left; font-weight: 400; }
  .grid-table th { color: var(--text-3); background: var(--code-bg); }
  .r { text-align: right !important; }
  .hot { color: var(--bad); font-weight: 600; }
  .meter { display: inline-block; width: 60px; height: 6px; margin-right: 8px; background: var(--track); vertical-align: middle; }
  .meter span { display: block; height: 100%; background: var(--series-1); border-radius: 0 2px 2px 0; }
</style>
