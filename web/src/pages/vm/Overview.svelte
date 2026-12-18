<script lang="ts">
  import type { HostInfo, VmSpec, VmState, VmStatus } from '../../lib/api/types';
  import { formatCpus } from '../../lib/cpus';
  import { live, STATE_LABEL } from '../../lib/live.svelte';
  import { pciClass, pciName } from '../../lib/pci';
  import EventTable from '../../lib/ui/EventTable.svelte';
  import OsIcon from '../../lib/ui/OsIcon.svelte';
  import StateDot from '../../lib/ui/StateDot.svelte';
  import Adjust from './Adjust.svelte';

  let { name, state, valid, spec, status, host, onadjusted }: {
    name: string;
    state: VmState;
    valid: boolean;
    spec: VmSpec | null;
    status: VmStatus | null;
    host: HostInfo | null;
    onadjusted: () => void;
  } = $props();

  const running = $derived(state === 'running' || state === 'paused');
  const SW: Record<string, string> = { on: '开', off: '关', auto: '自动' };
  const OS: Record<string, string> = { windows: 'Windows', linux: 'Linux', other: '其他' };
  const PIN: Record<string, string> = { exclusive: '独占', shared: '共享', none: '不绑', manual: '指定 CPU' };

  const gpu = $derived(
    (spec?.pci ?? [])
      .map((p) => host?.pci.find((d) => d.address === p.address))
      .find((d) => d && d.class.replace(/^0x/, '').startsWith('03')),
  );
  const display = $derived.by(() => {
    const kind = spec?.display?.type ?? 'vnc';
    if (kind === 'none') return gpu ? `无虚拟显卡，画面走直通的 ${pciName(gpu)}` : '无';
    return `VNC（只看画面）${spec?.display?.vga ? ` · ${spec.display.vga}` : ''}`;
  });
  const cpuText = $derived.by(() => {
    const c = spec?.cpu;
    if (!c) return '—';
    const threads = c.threads ?? 1;
    return `${c.cores * threads * (c.sockets ?? 1)} 个 vCPU（${c.cores} 核 × ${threads} 线程）${c.model && c.model !== 'host' ? ` · ${c.model}` : ''}`;
  });
  const disk = $derived(spec?.disk?.[0]);
</script>

<div class="grid">
  <section class="panel" aria-labelledby="o-run">
    <h2 id="o-run">运行信息</h2>
    <table class="kv"><tbody>
      <tr><th scope="row">状态</th><td><span class="st"><StateDot {state} {valid} />{valid ? STATE_LABEL[state] : '配置有错误'}</span></td></tr>
      {#if running}<tr><th scope="row">QEMU 进程</th><td class="m">{status?.pid ?? '—'}</td></tr>{/if}
      {#if spec}
        {#if spec.description}<tr><th scope="row">说明</th><td>{spec.description}</td></tr>{/if}
        <tr><th scope="row">客户机</th><td><span class="st"><OsIcon os={spec.guest?.os ?? 'other'} />{OS[spec.guest?.os ?? 'other']}</span></td></tr>
        <tr><th scope="row">CPU</th><td>{cpuText} · 绑核 {PIN[spec.cpu.pin ?? 'exclusive'] ?? spec.cpu.pin}</td></tr>
        <tr><th scope="row">内存</th><td class="m">{spec.memory.size}{spec.memory.hugepages ? ' · 大页' : ''}{spec.memory.prealloc ? ' · 预分配' : ''}</td></tr>
        <tr><th scope="row">固件</th><td>{(spec.firmware?.type ?? 'uefi').toUpperCase()} · 安全启动 {SW[spec.firmware?.secure_boot ?? 'auto']} · TPM {SW[spec.tpm?.enable ?? 'auto']}</td></tr>
        <tr><th scope="row">Hyper-V 优化</th><td>{SW[spec.hyperv?.enable ?? 'auto']}</td></tr>
        {#if disk}<tr><th scope="row">系统盘</th><td class="m path">{disk.path}{disk.bus ? ` · ${disk.bus}` : ''}{(spec.disk?.length ?? 0) > 1 ? ` · 共 ${spec.disk?.length} 块` : ''}</td></tr>{/if}
        <tr><th scope="row">画面</th><td>{display}</td></tr>
        {#if spec.pci?.length}<tr><th scope="row">直通</th><td>{spec.pci.map((p) => { const d = host?.pci.find((x) => x.address === p.address); return d ? `${pciClass(d)} ${pciName(d)}` : p.address; }).join('；')}</td></tr>{/if}
      {/if}
    </tbody></table>
  </section>

  {#if running && status?.placement}
    {@const p = status.placement}
    <section class="panel" aria-labelledby="o-pin">
      <h2 id="o-pin">vCPU 与绑核<span class="aside">{PIN[p.mode ?? 'exclusive']}</span></h2>
      {#if p.vcpus.length === 0}
        <p class="free">没有绑核：vCPU 线程由宿主机调度，在任意 CPU 上运行。</p>
      {/if}
      <div class="cells" class:hidden={p.vcpus.length === 0}>
        {#each p.vcpus as cpu, i (i)}
          <div class="cell"><span class="m">vCPU {i}</span><span class="m host">CPU {cpu}</span></div>
        {/each}
      </div>
      <table class="kv"><tbody>
        {#if p.vcpus.length}<tr><th scope="row">vCPU 所在核</th><td class="m">{formatCpus(p.vcpus)}</td></tr>{/if}
        <tr><th scope="row">其他线程</th><td class="m">{p.emulator ?? '—'}</td></tr>
        <tr><th scope="row">IO 线程</th><td class="m">{p.iothreads ?? '—'}</td></tr>
        <tr><th scope="row">vCPU 优先级</th><td class="m">{p.nice != null ? `nice ${p.nice}` : '默认'}</td></tr>
      </tbody></table>
    </section>
  {/if}

  {#if running}
    <div class="wide"><Adjust {name} {spec} {onadjusted} /></div>
  {/if}

  <section class="panel wide" aria-labelledby="o-ev">
    <h2 id="o-ev">最近事件<a class="aside" href={`/vms/${encodeURIComponent(name)}/events`}>全部</a></h2>
    <EventTable entries={live.recent(name, 8)} showVm={false} empty="kilnd 启动以来这台虚拟机还没有事件。" />
  </section>
</div>

<style>
  .grid { padding: 12px 16px 16px; display: grid; grid-template-columns: repeat(auto-fit, minmax(460px, 1fr)); gap: 12px; align-content: start; }
  .wide { grid-column: 1 / -1; min-width: 0; }
  .st { display: inline-flex; align-items: center; gap: 6px; }
  .path { word-break: break-all; }
  a.aside { color: var(--accent); }
  .cells { padding: 10px 12px 4px; display: grid; grid-template-columns: repeat(8, minmax(0, 1fr)); gap: 4px; }
  .cell { border: 1px solid var(--line-soft); background: var(--panel-head); padding: 3px 6px; display: flex; flex-direction: column; font-size: 11.5px; }
  .cell .host { color: var(--accent); }
  .hidden { display: none; }
  .free { margin: 0; padding: 10px 12px 0; color: var(--text-2); font-size: 12.5px; }
</style>
