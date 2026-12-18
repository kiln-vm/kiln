<script lang="ts">
  import { ApiError, call } from '../../lib/api/client';
  import type { Adjusted, Tune, VmSpec } from '../../lib/api/types';
  import { live } from '../../lib/live.svelte';

  let { name, spec, onadjusted }: { name: string; spec: VmSpec | null; onadjusted: () => void } = $props();

  type Form = {
    pin: string;
    emulator_cpus: string;
    iothread_cpus: string;
    vcpu_nice: string;
    isolate_host: boolean;
    migrate_irqs: boolean;
    performance: boolean;
    halt_poll_ns: string;
  };

  function fromSpec(s: VmSpec | null): Form {
    const c = s?.cpu;
    return {
      pin: c?.pin ?? 'exclusive',
      emulator_cpus: c?.emulator_cpus ?? '',
      iothread_cpus: c?.iothread_cpus ?? '',
      vcpu_nice: c?.vcpu_nice != null ? String(c.vcpu_nice) : '',
      isolate_host: c?.isolate_host ?? false,
      migrate_irqs: c?.migrate_irqs ?? false,
      performance: c?.performance ?? false,
      halt_poll_ns: s?.kvm?.halt_poll_ns != null ? String(s.kvm.halt_poll_ns) : '',
    };
  }

  const base = $derived(fromSpec(spec));
  let form = $state<Form>(fromSpec(null));
  $effect(() => {
    form = { ...base };
  });

  const PRESETS = ['exclusive', 'shared', 'none'];
  let pinKind = $derived(PRESETS.includes(form.pin) ? form.pin : 'list');

  /** Only what differs from the configuration is sent; a cleared field
   * goes back to automatic (`null`). */
  const changes = $derived.by(() => {
    const t: Tune = {};
    const text = (now: string, was: string) => (now.trim() === was ? undefined : now.trim() === '' ? null : now.trim());
    const num = (now: string, was: string) => (now.trim() === was ? undefined : now.trim() === '' ? null : Number(now.trim()));
    if (form.pin.trim() && form.pin.trim() !== base.pin) t.pin = form.pin.trim();
    const emu = text(form.emulator_cpus, base.emulator_cpus);
    if (emu !== undefined) t.emulator_cpus = emu;
    const io = text(form.iothread_cpus, base.iothread_cpus);
    if (io !== undefined) t.iothread_cpus = io;
    const nice = num(form.vcpu_nice, base.vcpu_nice);
    if (nice !== undefined) t.vcpu_nice = nice;
    const hp = num(form.halt_poll_ns, base.halt_poll_ns);
    if (hp !== undefined) t.halt_poll_ns = hp;
    if (form.isolate_host !== base.isolate_host) t.isolate_host = form.isolate_host;
    if (form.migrate_irqs !== base.migrate_irqs) t.migrate_irqs = form.migrate_irqs;
    if (form.performance !== base.performance) t.performance = form.performance;
    return t;
  });
  const invalid = $derived(
    (form.vcpu_nice.trim() !== '' && !/^-?\d+$/.test(form.vcpu_nice.trim())) ||
      (form.halt_poll_ns.trim() !== '' && !/^\d+$/.test(form.halt_poll_ns.trim())),
  );
  const dirty = $derived(Object.keys(changes).length > 0 && !invalid);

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

<section class="panel" aria-labelledby="a-title">
  <h2 id="a-title">运行中调整<span class="aside">改 vCPU 数、内存、设备要重启，不在这里</span></h2>
  <form class="form" onsubmit={(e) => { e.preventDefault(); void apply(false); }}>
    <label for="a-pin">vCPU 绑核</label>
    <div class="row">
      <select id="a-pin" class="input" value={pinKind}
        onchange={(e) => { const v = e.currentTarget.value; form.pin = v === 'list' ? (PRESETS.includes(base.pin) ? '' : base.pin) : v; }}>
        <option value="exclusive">独占（自动分配整核）</option>
        <option value="shared">共享（在共享池里浮动）</option>
        <option value="none">不绑</option>
        <option value="list">指定 CPU</option>
      </select>
      {#if pinKind === 'list'}
        <input class="input m" placeholder="如 0-7" aria-label="vCPU 所在 CPU" bind:value={form.pin} />
      {/if}
    </div>

    <label for="a-emu">其他线程 CPU</label>
    <input id="a-emu" class="input m" placeholder="自动（宿主机保留的核）" bind:value={form.emulator_cpus} />
    <label for="a-io">IO 线程 CPU</label>
    <input id="a-io" class="input m" placeholder="自动（和其他线程一起）" bind:value={form.iothread_cpus} />
    <label for="a-nice">vCPU 优先级（nice）</label>
    <input id="a-nice" class="input m short" inputmode="numeric" pattern="-?[0-9]*" placeholder="默认" bind:value={form.vcpu_nice} />
    <label for="a-hp">halt_poll_ns</label>
    <input id="a-hp" class="input m short" inputmode="numeric" pattern="[0-9]*" placeholder="默认" bind:value={form.halt_poll_ns} />

    <span class="lbl">宿主机调优</span>
    <div class="checks">
      <label><input type="checkbox" bind:checked={form.isolate_host} />宿主机进程避开 vCPU 的核</label>
      <label><input type="checkbox" bind:checked={form.migrate_irqs} />中断迁出 vCPU 的核</label>
      <label><input type="checkbox" bind:checked={form.performance} />vCPU 的核调频 performance</label>
    </div>

    <div class="actions">
      <span class="muted">{invalid ? '优先级和 halt_poll_ns 要填整数。' : '没改的项保持原样；清空一项表示改回自动。'}</span>
      <button class="btn" type="button" disabled={!dirty || busy} onclick={() => (form = { ...base })}>还原</button>
      <button class="btn" type="submit" disabled={!dirty || busy}>应用</button>
      <button class="btn primary" type="button" disabled={!dirty || busy} onclick={() => apply(true)}>应用并保存</button>
    </div>
  </form>
  {#if result}
    <div class="result" class:bad={!result.ok} role="status">
      {#each result.lines as l, i (i)}<div>{l}</div>{/each}
    </div>
  {/if}
</section>

<style>
  .form { padding: 10px 12px 12px; display: grid; grid-template-columns: 140px 1fr; gap: 8px 12px; align-items: center; font-size: 12.5px; }
  .form > label, .lbl { color: var(--text-3); }
  .row { display: flex; gap: 6px; flex-wrap: wrap; }
  .input { min-width: 0; }
  .short { width: 120px; }
  .checks { display: flex; flex-direction: column; gap: 4px; }
  .checks label { display: inline-flex; align-items: center; gap: 6px; }
  .actions { grid-column: 1 / -1; display: flex; gap: 6px; align-items: center; justify-content: flex-end; border-top: 1px solid var(--line-faint); padding-top: 10px; }
  .actions .muted { margin-right: auto; font-size: 12px; }
  .result { margin: 0 12px 12px; padding: 8px 10px; border: 1px solid var(--ok-line); background: var(--ok-soft); font-size: 12.5px; }
  .result.bad { border-color: var(--bad-line); background: var(--bad-soft); color: var(--bad); }
</style>
