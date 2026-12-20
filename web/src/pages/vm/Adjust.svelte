<!--
  运行中调整: changes to a running VM that take effect at once (pinning,
  priorities, host tuning). Only what differs from the configuration is
  sent; a cleared field goes back to automatic.
-->
<script lang="ts">
  import { Button, InlineNotification, NumberInput, RadioButton, RadioButtonGroup, TextInput, Toggle } from 'carbon-components-svelte';
  import { ApiError, call } from '../../lib/api/client';
  import type { Adjusted, LogicalCpu, Tune, VmSpec } from '../../lib/api/types';
  import { live } from '../../lib/live.svelte';
  import CpuPicker from '../../lib/ui/CpuPicker.svelte';

  let { name, spec, cpus, unsaved = false, onadjusted }: {
    name: string;
    spec: VmSpec | null;
    cpus: LogicalCpu[];
    /** The config pages have unsaved edits: writing into the file now would clash with them. */
    unsaved?: boolean;
    onadjusted: () => void;
  } = $props();

  type Form = {
    pin: string;
    emulator_cpus: string;
    iothread_cpus: string;
    vcpu_nice: number | null;
    isolate_host: boolean;
    migrate_irqs: boolean;
    performance: boolean;
    halt_poll_ns: number | null;
  };

  function fromSpec(s: VmSpec | null): Form {
    const c = s?.cpu;
    return {
      pin: c?.pin ?? 'exclusive',
      emulator_cpus: c?.emulator_cpus ?? '',
      iothread_cpus: c?.iothread_cpus ?? '',
      vcpu_nice: c?.vcpu_nice ?? null,
      isolate_host: c?.isolate_host ?? false,
      migrate_irqs: c?.migrate_irqs ?? false,
      performance: c?.performance ?? false,
      halt_poll_ns: s?.kvm?.halt_poll_ns ?? null,
    };
  }

  const base = $derived(fromSpec(spec));
  let form = $state<Form>(fromSpec(null));
  $effect(() => {
    form = { ...base };
  });

  const PRESETS = ['exclusive', 'shared', 'none'];
  const pinKind = $derived(PRESETS.includes(form.pin) ? form.pin : 'list');
  const vcpus = $derived(spec ? (spec.cpu.sockets ?? 1) * spec.cpu.cores * (spec.cpu.threads ?? 1) : undefined);

  const changes = $derived.by(() => {
    const t: Tune = {};
    const text = (now: string, was: string) => (now.trim() === was ? undefined : now.trim() || null);
    if (form.pin.trim() && form.pin.trim() !== base.pin) t.pin = form.pin.trim();
    const emu = text(form.emulator_cpus, base.emulator_cpus);
    if (emu !== undefined) t.emulator_cpus = emu;
    const io = text(form.iothread_cpus, base.iothread_cpus);
    if (io !== undefined) t.iothread_cpus = io;
    if (form.vcpu_nice !== base.vcpu_nice) t.vcpu_nice = form.vcpu_nice;
    if (form.halt_poll_ns !== base.halt_poll_ns) t.halt_poll_ns = form.halt_poll_ns;
    if (form.isolate_host !== base.isolate_host) t.isolate_host = form.isolate_host;
    if (form.migrate_irqs !== base.migrate_irqs) t.migrate_irqs = form.migrate_irqs;
    if (form.performance !== base.performance) t.performance = form.performance;
    return t;
  });
  const dirty = $derived(Object.keys(changes).length > 0);

  let busy = $state(false);
  let result = $state<{ ok: boolean; lines: string[] } | null>(null);

  async function apply(save: boolean) {
    busy = true;
    result = null;
    try {
      const r: Adjusted = await call('adjust_vm', { path: { name }, body: { changes, save } });
      result = {
        ok: true,
        lines: [
          r.saved ? '已生效，并写回了配置文件。' : '已生效，只对这次运行；虚拟机停止后恢复配置里的值。',
          ...(r.host ?? []),
          ...(r.warnings ?? []).map((w) => `警告：${w}`),
        ],
      };
      onadjusted();
    } catch (e) {
      const msg = e instanceof ApiError ? e.message : String(e);
      const hint = e instanceof ApiError && e.code === 'restart_needed' ? '（这项改动要重启虚拟机才能生效）' : '';
      result = { ok: false, lines: [`没有生效：${msg}${hint}`] };
    } finally {
      busy = false;
      void live.refresh();
    }
  }
</script>

<section class="panel live" aria-labelledby="a-title">
  <h2 id="a-title">运行中调整<span class="aside">马上生效，不用重启；改 vCPU 数、内存、设备要重启，不在这里</span></h2>
  <div class="stack">
    <RadioButtonGroup legendText="vCPU 绑核" selected={pinKind}
      on:change={(e) => { const v = String(e.detail); form.pin = v === 'list' ? (PRESETS.includes(base.pin) ? '' : base.pin) : v; }}>
      <RadioButton value="exclusive" labelText="独占（自动分配整核）" />
      <RadioButton value="shared" labelText="共享（在共享池里浮动）" />
      <RadioButton value="none" labelText="不绑" />
      <RadioButton value="list" labelText="指定 CPU" />
    </RadioButtonGroup>
    {#if pinKind === 'list'}
      <CpuPicker label="vCPU 所在 CPU" {cpus} value={form.pin} need={vcpus} onchange={(list) => (form.pin = list)} />
    {/if}
    <div class="grid">
      <TextInput labelText="其他线程 CPU" placeholder="自动（宿主机保留的核）" helperText="QEMU 主线程等，如 0-1" bind:value={form.emulator_cpus} />
      <TextInput labelText="IO 线程 CPU" placeholder="自动（和其他线程一起）" bind:value={form.iothread_cpus} />
      <NumberInput labelText="vCPU 优先级（nice）" min={-20} max={19} allowEmpty bind:value={form.vcpu_nice} helperText="-20 到 19，留空为默认" />
      <NumberInput labelText="halt_poll_ns" min={0} max={10000000} step={10000} allowEmpty bind:value={form.halt_poll_ns} helperText="vCPU 空闲时先轮询多久（纳秒），留空为默认" />
    </div>
    <div class="grid">
      <Toggle labelText="宿主机进程避开 vCPU 的核" labelA="关" labelB="开" bind:toggled={form.isolate_host} />
      <Toggle labelText="中断迁出 vCPU 的核" labelA="关" labelB="开" bind:toggled={form.migrate_irqs} />
      <Toggle labelText="vCPU 的核调频 performance" labelA="关" labelB="开" bind:toggled={form.performance} />
    </div>
    {#if result}
      <InlineNotification lowContrast hideCloseButton kind={result.ok ? 'success' : 'error'} title={result.ok ? '好了' : '出错'} subtitle={result.lines.join(' ')} />
    {/if}
  </div>
  <div class="actions">
    <span class="hint">{unsaved ? '上面有没保存的配置改动：先保存或撤销，才能写进配置。' : '没改的项保持原样；清空一项表示改回自动。'}</span>
    <Button kind="ghost" size="small" disabled={!dirty || busy} on:click={() => (form = { ...base })}>还原</Button>
    <Button kind="secondary" size="small" disabled={!dirty || busy} on:click={() => apply(false)}>只对这次运行</Button>
    <Button size="small" disabled={!dirty || busy || unsaved} on:click={() => apply(true)}>应用并写进配置</Button>
  </div>
</section>

<style>
  .stack { padding: 12px; display: flex; flex-direction: column; gap: 16px; }
  .grid { display: grid; grid-template-columns: repeat(auto-fill, minmax(240px, 1fr)); gap: 16px; align-items: start; }
  .actions { display: flex; gap: 8px; align-items: center; justify-content: flex-end; padding: 10px 12px; border-top: 1px solid var(--line-faint); }
  .hint { margin-right: auto; font-size: 12px; color: var(--text-3); }
</style>
