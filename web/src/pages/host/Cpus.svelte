<script lang="ts">
  import { ApiError, call } from '../../lib/api/client';
  import type { Adjusted, CpuAllocation, HostInfo, VmCpus } from '../../lib/api/types';
  import { coresByL3, guestCores, heldCpus, movedPin, whyNot, type GuestCore, type HostCore } from '../../lib/allocation';
  import { formatCpus, parseCpus } from '../../lib/cpus';
  import { live } from '../../lib/live.svelte';
  import { VM_COLORS } from '../../lib/owners';

  let { host, running }: { host: HostInfo | null; running: string } = $props();

  let alloc = $state<CpuAllocation | null>(null);
  let error = $state('');

  async function load() {
    try {
      alloc = await call('host_cpus');
      error = '';
    } catch (e) {
      error = e instanceof Error ? e.message : String(e);
    }
  }
  $effect(() => {
    // Read again whenever a VM starts, stops or is adjusted.
    void running;
    void load();
  });

  const groups = $derived(host ? coresByL3(host.cpu.cpus) : []);
  const reserved = $derived(new Set(parseCpus(alloc?.reserved ?? '')));
  const held = $derived(alloc ? heldCpus(alloc) : new Map<number, string>());
  const color = (vm: string) => VM_COLORS[Math.max(0, alloc?.vms.findIndex((v) => v.vm === vm) ?? 0) % VM_COLORS.length]!;

  /** Which vCPU of which VM runs on each host CPU. */
  const vcpuAt = $derived.by(() => {
    const out = new Map<number, { vm: VmCpus; g: GuestCore; vcpu: number }>();
    for (const vm of alloc?.vms ?? []) {
      for (const g of guestCores(vm)) g.cpus.forEach((c, i) => out.set(c, { vm, g, vcpu: g.vcpus[i]! }));
    }
    return out;
  });
  const floating = $derived((alloc?.vms ?? []).filter((v) => v.placement.vcpus.length === 0));

  // The guest core being moved (drag or click), then the move to confirm.
  let picked = $state<{ vm: VmCpus; g: GuestCore } | null>(null);
  let move = $state<{ vm: VmCpus; g: GuestCore; to: HostCore; pin: string } | null>(null);
  let save = $state(false);
  let busy = $state(false);
  let result = $state<{ ok: boolean; lines: string[] } | null>(null);

  const isPicked = (c: number) => !!picked && picked.g.cpus.includes(c) && vcpuAt.get(c)?.vm.vm === picked.vm.vm;
  const reason = (core: HostCore) => (picked && alloc ? whyNot(alloc, picked.vm, core) : null);

  function pick(cpu: number) {
    const at = vcpuAt.get(cpu);
    if (!at) return;
    picked = isPicked(cpu) ? null : { vm: at.vm, g: at.g };
    result = null;
  }
  function drop(core: HostCore) {
    if (!picked || reason(core)) return;
    move = { ...picked, to: core, pin: movedPin(picked.vm, picked.g, core) };
    picked = null;
  }

  async function apply() {
    if (!move) return;
    busy = true;
    result = null;
    try {
      const r: Adjusted = await call('adjust_vm', { path: { name: move.vm.vm }, body: { changes: { pin: move.pin }, save } });
      result = {
        ok: true,
        lines: [
          `${r.vm}：vCPU 现在依次在 CPU ${r.placement.vcpus.join('、')}。`,
          r.saved ? '已写回配置文件（cpu.pin）。' : '只对这次运行；虚拟机停止后恢复配置里的设置。',
          ...(r.host ?? []),
          ...(r.warnings ?? []).map((w) => `警告：${w}`),
        ],
      };
      move = null;
    } catch (e) {
      const msg = e instanceof ApiError ? e.message : String(e);
      const hint = e instanceof ApiError && e.code === 'restart_needed' ? '（要重启虚拟机才能这样放）' : '';
      result = { ok: false, lines: [`没有移动：${msg}${hint}`] };
    } finally {
      busy = false;
      void load();
      void live.refresh();
    }
  }

  const modeName = (m?: string) => (m === 'exclusive' ? '独占' : m === 'shared' ? '共享' : m === 'manual' ? '指定' : '不绑');
  const span = (g: HostCore[]) => formatCpus(g.flatMap((c) => c.threads));
</script>

<div class="pad">
  {#if error}<div class="banner" role="alert"><strong>读取失败</strong>{error}</div>{/if}

  <section class="panel" aria-labelledby="c-map">
    <h2 id="c-map">CPU 分配<span class="aside">宿主机保留 {alloc?.reserved || '—'} · 运行中 {alloc?.vms.length ?? 0} 台</span></h2>
    {#if !host || !alloc}
      <p class="muted inset">读取中…</p>
    {:else}
      <div class="map">
        {#each groups as g, i (i)}
          <div class="ccd">
            <div class="ccd-name"><b>{groups.length > 1 ? `${host.cpu.vendor === 'amd' ? 'CCD' : 'L3'} ${i}` : 'CPU'}</b><span class="m">{span(g)}</span></div>
            <div class="cores" style:grid-template-columns={`repeat(${g.length}, minmax(0, 1fr))`}>
              {#each g as core (core.threads.join())}
                {@const no = reason(core)}
                {@const res = core.threads.some((c) => reserved.has(c))}
                <div class="core" class:target={picked && !no} class:blocked={picked && no}
                  role="group" aria-label={`物理核 ${core.core}`}
                  title={picked ? (no ?? '放到这里') : `物理核 ${core.core}`}
                  ondragover={(e) => { if (picked && !no) e.preventDefault(); }}
                  ondrop={(e) => { e.preventDefault(); drop(core); }}>
                  {#each core.threads as cpu (cpu)}
                    {@const at = vcpuAt.get(cpu)}
                    {@const owner = held.get(cpu)}
                    {#if at}
                      <button type="button" class="cell m vcpu" class:sel={isPicked(cpu)} style:background={color(at.vm.vm)}
                        draggable="true" aria-pressed={isPicked(cpu)}
                        title={`CPU ${cpu} · ${at.vm.vm} 的 vCPU ${at.vcpu}`}
                        aria-label={`CPU ${cpu}：${at.vm.vm} 的 vCPU ${at.vcpu}，点一下选中，再点目标核`}
                        ondragstart={(e) => { picked = { vm: at.vm, g: at.g }; result = null; e.dataTransfer?.setData('text/plain', `${cpu}`); }}
                        ondragend={() => { if (!move) picked = null; }}
                        onclick={() => pick(cpu)}>
                        {cpu}<span class="v">v{at.vcpu}</span>
                      </button>
                    {:else}
                      <div class="cell m" class:res={reserved.has(cpu) && !owner} class:held={!!owner}
                        style:--vm={owner ? color(owner) : undefined}
                        title={`CPU ${cpu} · ${owner ? `${owner} 独占的核` : reserved.has(cpu) ? '宿主机保留' : '空闲'}`}>{cpu}</div>
                    {/if}
                  {/each}
                  {#if picked && !no}
                    <button type="button" class="drop" onclick={() => drop(core)} aria-label={`放到物理核 ${core.core}（CPU ${core.threads.join('、')}）`}></button>
                  {/if}
                  {#if res && !picked}<span class="sr">宿主机保留</span>{/if}
                </div>
              {/each}
            </div>
          </div>
        {/each}
        <div class="legend">
          {#each alloc.vms as v (v.vm)}<span><i style:background={color(v.vm)}></i>{v.vm}（{modeName(v.placement.mode)}）</span>{/each}
          <span><i class="res"></i>宿主机保留，QEMU 其他线程</span>
          <span><i class="free"></i>空闲</span>
          <span class="tip">一列是一个物理核，上下两格是它的超线程。拖动带 vCPU 的格子到空闲的核上（或先点它、再点目标核），客户机的这个核就搬过去，不用重启。</span>
        </div>
      </div>
    {/if}

    {#if picked}
      <div class="bar" role="status">
        <span>选中 <b>{picked.vm.vm}</b> 的客户机核 {picked.g.index}（vCPU {picked.g.vcpus.join('、')}，在 CPU {picked.g.cpus.join('、')}）。虚线框的核可以放。</span>
        <button class="btn" type="button" onclick={() => (picked = null)}>取消</button>
      </div>
    {/if}
    {#if move}
      <div class="bar confirm" role="dialog" aria-label="确认移动">
        <span>把 <b>{move.vm.vm}</b> 的客户机核 {move.g.index}（vCPU {move.g.vcpus.join('、')}）从 CPU {move.g.cpus.join('、')} 移到 CPU {move.to.threads.slice(0, move.g.cpus.length).join('、')}。绑核改为指定 CPU <span class="m">{move.pin}</span>，vCPU 按核的顺序重新编号。</span>
        <label class="chk"><input type="checkbox" bind:checked={save} />同时写进配置文件</label>
        <button class="btn" type="button" disabled={busy} onclick={() => (move = null)}>取消</button>
        <button class="btn primary" type="button" disabled={busy} onclick={apply}>移动</button>
      </div>
    {/if}
    {#if result}
      <div class="result" class:bad={!result.ok} role="status">
        {#each result.lines as l, i (i)}<div>{l}</div>{/each}
      </div>
    {/if}
  </section>

  {#if alloc}
    <section class="panel" aria-labelledby="c-list">
      <h2 id="c-list">运行中的虚拟机</h2>
      {#if alloc.vms.length === 0}
        <p class="muted inset">没有运行中的虚拟机。</p>
      {:else}
        <div class="scroll">
          <table class="t">
            <thead><tr><th scope="col">虚拟机</th><th scope="col">绑核</th><th scope="col">vCPU → CPU</th><th scope="col">独占的核</th><th scope="col">其他线程</th><th scope="col">IO 线程</th></tr></thead>
            <tbody>
              {#each alloc.vms as v (v.vm)}
                <tr>
                  <th scope="row"><span class="who"><i style:background={color(v.vm)}></i><a href={`/vms/${encodeURIComponent(v.vm)}`}>{v.vm}</a></span></th>
                  <td>{modeName(v.placement.mode)}</td>
                  <td class="m">{v.placement.vcpus.length ? v.placement.vcpus.map((c, i) => `v${i}→${c}`).join('  ') : `浮动在 ${v.placement.pool ?? '任意 CPU'}`}</td>
                  <td class="m">{v.placement.held ?? '—'}</td>
                  <td class="m">{v.placement.emulator ?? '—'}</td>
                  <td class="m">{v.placement.iothreads ?? '同其他线程'}</td>
                </tr>
              {/each}
            </tbody>
          </table>
        </div>
        {#if floating.length}
          <p class="muted inset">{floating.map((v) => v.vm).join('、')} 的 vCPU 不固定在某个核上，不能拖；要固定，在它的「摘要 → 运行中调整」里改绑核。</p>
        {/if}
      {/if}
    </section>
  {/if}
</div>

<style>
  .pad { padding: 12px 16px 16px; display: flex; flex-direction: column; gap: 12px; }
  .inset { padding: 10px 12px; margin: 0; font-size: 12.5px; }
  .muted { color: var(--text-3); }
  .scroll { overflow-x: auto; }
  .map { padding: 10px 12px 12px; display: flex; flex-direction: column; gap: 10px; }
  .ccd { display: flex; align-items: flex-start; gap: 8px; }
  .ccd-name { width: 64px; flex-shrink: 0; display: flex; flex-direction: column; font-size: 11.5px; color: var(--text-2); padding-top: 4px; }
  .ccd-name b { font-weight: 600; color: var(--text); font-size: 12px; }
  .cores { flex: 1; display: grid; gap: 2px; }
  .core { position: relative; display: flex; flex-direction: column; gap: 2px; }
  .cell { height: 24px; display: flex; align-items: center; justify-content: center; gap: 4px; font-size: 11px; background: var(--panel); border: 1px solid var(--line-soft); color: var(--text-2); }
  .cell.res { background: var(--reserved); border-color: var(--reserved); color: var(--text-2); }
  .cell.held { background: color-mix(in srgb, var(--vm) 22%, var(--panel)); border-color: color-mix(in srgb, var(--vm) 45%, var(--panel)); color: var(--text); }
  .vcpu { border: 0; color: var(--on-fill); font-family: var(--mono); cursor: grab; padding: 0; }
  .vcpu .v { font-size: 10px; opacity: 0.85; }
  .vcpu.sel { outline: 2px solid var(--text); outline-offset: 1px; }
  .core.target .cell { border-style: dashed; border-color: var(--accent); background: var(--accent-soft); }
  .core.blocked { opacity: 0.4; }
  .drop { position: absolute; inset: 0; border: 0; background: transparent; cursor: pointer; }
  .drop:hover, .drop:focus-visible { outline: 2px solid var(--accent); }
  .sr { position: absolute; width: 1px; height: 1px; overflow: hidden; clip: rect(0 0 0 0); }
  .legend { display: flex; flex-wrap: wrap; gap: 6px 14px; font-size: 12px; color: var(--text-2); padding-left: 72px; }
  .legend span { display: inline-flex; align-items: center; gap: 5px; }
  .legend i { width: 10px; height: 10px; display: inline-block; border: 1px solid transparent; }
  .legend i.res { background: var(--reserved); }
  .legend i.free { background: var(--panel); border-color: var(--line-soft); }
  .legend .tip { flex-basis: 100%; color: var(--text-3); }
  .bar { margin: 0 12px 12px; padding: 7px 10px; border: 1px solid var(--line); background: var(--panel-head); font-size: 12.5px; display: flex; gap: 10px; align-items: center; flex-wrap: wrap; }
  .bar > span:first-child { flex: 1; min-width: 280px; }
  .bar.confirm { border-color: var(--accent); background: var(--accent-soft); }
  .chk { display: inline-flex; gap: 6px; align-items: center; }
  .result { margin: 0 12px 12px; padding: 7px 10px; font-size: 12.5px; background: var(--ok-soft); border: 1px solid var(--ok-line); }
  .result.bad { background: var(--bad-soft); border-color: var(--bad-line); }
  .who { display: inline-flex; align-items: center; gap: 6px; }
  .who i { width: 8px; height: 8px; display: inline-block; }
</style>
