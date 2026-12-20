<!--
  Picks host CPUs by clicking physical cores, grouped by L3 (a CCD on
  Ryzen). A core is picked or dropped whole; reserved cores and cores
  running VMs hold are marked, and can still be picked (the plan warns).
-->
<script lang="ts">
  import type { LogicalCpu } from '../api/types';
  import { coresByL3, type HostCore } from '../allocation';
  import { formatCpus, parseCpus } from '../cpus';

  let { cpus, value, need, reserved = [], held = new Map(), label, onchange }: {
    cpus: LogicalCpu[];
    /** The picked CPUs as a list such as `4-7`; empty for none. */
    value: string;
    /** How many CPUs the VM needs; shown against the count picked. */
    need?: number;
    reserved?: number[];
    /** Host CPU → the running VM using it. */
    held?: Map<number, string>;
    label: string;
    onchange: (list: string) => void;
  } = $props();

  const groups = $derived(coresByL3(cpus));
  const amd = $derived(cpus.length > 0 && groups.length > 1);
  const picked = $derived(new Set(value ? parseCpus(value) : []));
  const reservedSet = $derived(new Set(reserved));

  function on(core: HostCore) {
    return core.threads.every((t) => picked.has(t));
  }
  function toggle(core: HostCore) {
    const next = new Set(picked);
    if (on(core)) core.threads.forEach((t) => next.delete(t));
    else core.threads.forEach((t) => next.add(t));
    onchange(formatCpus([...next].sort((a, b) => a - b)));
  }
  function why(core: HostCore): string {
    const vm = core.threads.map((t) => held.get(t)).find(Boolean);
    if (vm) return `虚拟机 ${vm} 在用`;
    if (core.threads.some((t) => reservedSet.has(t))) return '宿主机保留';
    return '';
  }
</script>

<div class="picker" role="group" aria-label={label}>
  {#each groups as g, i (i)}
    <div class="row">
      <span class="grp">{amd ? `CCD ${i}` : `L3 ${i}`}</span>
      <div class="cores">
        {#each g as core (core.threads.join(','))}
          {@const w = why(core)}
          <button type="button" class="core" class:on={on(core)} class:held={!!w && !on(core)} aria-pressed={on(core)}
            title={`CPU ${core.threads.join('、')}${w ? `（${w}）` : ''}`} onclick={() => toggle(core)}>
            {#each core.threads as t (t)}<span class="m">{t}</span>{/each}
          </button>
        {/each}
      </div>
    </div>
  {/each}
  <div class="foot">
    <span>已选 <span class="m">{value || '无'}</span>{#if need}（{picked.size} / {need} 个 CPU）{/if}</span>
    {#if need && picked.size && picked.size !== need}<span class="warn">数量和 vCPU 数不一致</span>{/if}
    <span class="legend"><i class="sw on"></i>已选 <i class="sw held"></i>保留或被占用（仍可选）</span>
  </div>
</div>

<style>
  .picker { border: 1px solid var(--line); background: var(--panel); padding: 10px 12px; display: flex; flex-direction: column; gap: 6px; }
  .row { display: flex; align-items: center; gap: 10px; }
  .grp { flex: 0 0 48px; font-size: 12px; color: var(--text-3); }
  .cores { display: flex; flex-wrap: wrap; gap: 4px; }
  .core { display: flex; flex-direction: column; width: 34px; padding: 2px 0; border: 1px solid var(--line); background: var(--field); color: var(--text-2); font: inherit; font-size: 11.5px; cursor: pointer; line-height: 1.35; }
  .core:hover { border-color: var(--accent); }
  .core.on { background: var(--accent); border-color: var(--accent); color: var(--on-fill); }
  .core.held { background: var(--reserved); color: var(--text-3); }
  .foot { display: flex; flex-wrap: wrap; gap: 14px; align-items: center; padding-top: 4px; font-size: 12.5px; }
  .warn { color: var(--warn); }
  .legend { margin-left: auto; display: inline-flex; align-items: center; gap: 6px; color: var(--text-3); font-size: 12px; }
  .sw { display: inline-block; width: 10px; height: 10px; border: 1px solid var(--line); }
  .sw.on { background: var(--accent); border-color: var(--accent); }
  .sw.held { background: var(--reserved); }
</style>
