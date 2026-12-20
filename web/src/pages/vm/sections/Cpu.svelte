<!--
  处理器: guest CPU shape, where the vCPUs run, and the host tuning that
  comes with them. While the VM runs, the part that can change live is
  below (运行中调整).
-->
<script lang="ts">
  import { NumberInput, RadioButton, RadioButtonGroup, Select, SelectItem, TextInput, Toggle } from 'carbon-components-svelte';
  import { call } from '../../../lib/api/client';
  import type { CpuAllocation, HostInfo, KeyPart, VmSpec } from '../../../lib/api/types';
  import { heldCpus } from '../../../lib/allocation';
  import { parseCpus } from '../../../lib/cpus';
  import CpuPicker from '../../../lib/ui/CpuPicker.svelte';
  import type { VmDraft } from '../../../lib/vmDraft.svelte';
  import Adjust from '../Adjust.svelte';

  let { draft, spec, host, name, running, onadjusted }: {
    draft: VmDraft;
    spec: VmSpec;
    host: HostInfo | null;
    name: string;
    running: boolean;
    onadjusted: () => void;
  } = $props();

  let alloc = $state<CpuAllocation | null>(null);
  call('host_cpus').then((a) => (alloc = a), () => {});

  const hostCpus = $derived(host?.cpu.cpus ?? []);
  const maxVcpus = $derived(hostCpus.filter((c) => c.online).length || 256);
  const threads = $derived(spec.cpu.threads ?? 1);
  const vcpus = $derived((spec.cpu.sockets ?? 1) * spec.cpu.cores * threads);
  const pinMode = $derived(['exclusive', 'shared', 'none'].includes(spec.cpu.pin ?? 'exclusive') ? (spec.cpu.pin ?? 'exclusive') : 'list');
  const reserved = $derived(alloc ? parseCpus(alloc.reserved) : []);
  // Other running VMs' CPUs; this VM's own do not count against it.
  const held = $derived.by(() => {
    if (!alloc) return new Map<number, string>();
    const m = heldCpus(alloc);
    for (const [cpu, vm] of m) if (vm === name) m.delete(cpu);
    return m;
  });

  function set(path: KeyPart[], value: unknown, dflt?: unknown) {
    void draft.edit([{ path, value: value === '' || value === dflt ? null : value }]);
  }
  let typedPin = $state<string | null>(null);
</script>

<section class="panel" aria-labelledby="cpu-shape">
  <h2 id="cpu-shape">客户机看到的 CPU</h2>
  <div class="grid">
    <NumberInput labelText="核数" min={1} max={maxVcpus} value={spec.cpu.cores} helperText={`共 ${vcpus} 个 vCPU`}
      on:change={(e) => { if (e.detail) set(['cpu', 'cores'], e.detail); }} />
    <Select labelText="每核线程" selected={String(threads)} on:update={(e) => set(['cpu', 'threads'], Number(e.detail), 1)}>
      <SelectItem value="1" text="1" />
      <SelectItem value="2" text="2（超线程）" />
    </Select>
    <TextInput labelText="CPU 型号" placeholder="host（和宿主机一样）" helperText="留空表示 host"
      value={spec.cpu.model && spec.cpu.model !== 'host' ? spec.cpu.model : ''}
      on:change={(e) => set(['cpu', 'model'], String(e.detail ?? '').trim(), 'host')} />
    <Select labelText="缓存信息" selected={spec.cpu.cache ?? 'auto'} on:update={(e) => set(['cpu', 'cache'], e.detail, 'auto')}>
      <SelectItem value="auto" text="自动" />
      <SelectItem value="host" text="和宿主机一样" />
      <SelectItem value="emulated" text="模拟" />
    </Select>
  </div>
</section>

<section class="panel" aria-labelledby="cpu-pin">
  <h2 id="cpu-pin">vCPU 放在哪些核上</h2>
  <div class="stack">
    <RadioButtonGroup legendText="绑核方式" selected={typedPin !== null ? 'list' : pinMode}
      on:change={(e) => { if (e.detail === 'list') typedPin = spec.cpu.pin && pinMode === 'list' ? spec.cpu.pin : ''; else { typedPin = null; set(['cpu', 'pin'], e.detail, 'exclusive'); } }}>
      <RadioButton value="exclusive" labelText="独占（启动时自动分配整核）" />
      <RadioButton value="shared" labelText="共享（在共享池里浮动）" />
      <RadioButton value="none" labelText="不绑" />
      <RadioButton value="list" labelText="指定 CPU" />
    </RadioButtonGroup>
    {#if pinMode === 'list' || typedPin !== null}
      <CpuPicker label="vCPU 所在 CPU" cpus={hostCpus} value={typedPin ?? spec.cpu.pin ?? ''} need={vcpus} {reserved} {held}
        onchange={(list) => { typedPin = list; if (list) set(['cpu', 'pin'], list); }} />
      <p class="hint">点一个物理核会同时选上它的超线程。vCPU 按编号依次放在选中的 CPU 上（从小到大）；客户机开超线程时，同一个客户机核的两个 vCPU 会落在同一个物理核上。</p>
    {/if}
  </div>
</section>

<section class="panel" aria-labelledby="cpu-tune">
  <h2 id="cpu-tune">宿主机调优（虚拟机运行期间）</h2>
  <div class="tune">
    <Toggle labelText="宿主机进程避开 vCPU 的核" labelA="关" labelB="开" toggled={spec.cpu.isolate_host ?? false} on:toggle={(e) => set(['cpu', 'isolate_host'], e.detail.toggled, false)} />
    <Toggle labelText="中断迁出 vCPU 的核" labelA="关" labelB="开" toggled={spec.cpu.migrate_irqs ?? false} on:toggle={(e) => set(['cpu', 'migrate_irqs'], e.detail.toggled, false)} />
    <Toggle labelText="vCPU 的核调频 performance" labelA="关" labelB="开" toggled={spec.cpu.performance ?? false} on:toggle={(e) => set(['cpu', 'performance'], e.detail.toggled, false)} />
    <Toggle labelText="客户机自己管理空闲（cpu-pm）" labelA="关" labelB="开" toggled={spec.cpu.guest_pm ?? false} on:toggle={(e) => set(['cpu', 'guest_pm'], e.detail.toggled, false)} />
    <NumberInput labelText="vCPU 线程优先级（nice）" min={-20} max={19} allowEmpty value={spec.cpu.vcpu_nice ?? null} helperText="-20 到 19，留空为默认"
      on:change={(e) => set(['cpu', 'vcpu_nice'], e.detail ?? null)} />
  </div>
</section>

{#if running}
  <Adjust {name} {spec} cpus={hostCpus} unsaved={draft.dirty} {onadjusted} />
{/if}

<style>
  .grid { padding: 12px; display: grid; grid-template-columns: repeat(auto-fill, minmax(220px, 1fr)); gap: 16px; }
  .stack { padding: 12px; display: flex; flex-direction: column; gap: 14px; }
  .tune { padding: 12px; display: grid; grid-template-columns: repeat(auto-fill, minmax(260px, 1fr)); gap: 16px 24px; align-items: start; }
  .tune :global(.bx--number) { max-width: 220px; }
  .hint { margin: 0; font-size: 12px; color: var(--text-3); }
</style>
