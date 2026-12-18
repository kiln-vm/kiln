<script lang="ts">
  import type { HostAdvice, HostInfo, HostStatus, VmStatus } from '../../lib/api/types';
  import { formatCpus, parseCpus } from '../../lib/cpus';
  import { duration, gib } from '../../lib/format';
  import { live, STATE_LABEL } from '../../lib/live.svelte';
  import { cpuOwners } from '../../lib/owners';
  import CpuMap from '../../lib/ui/CpuMap.svelte';
  import EventTable from '../../lib/ui/EventTable.svelte';
  import Meter from '../../lib/ui/Meter.svelte';
  import NoteMark from '../../lib/ui/NoteMark.svelte';
  import OsIcon from '../../lib/ui/OsIcon.svelte';
  import StateDot from '../../lib/ui/StateDot.svelte';

  let { host, status, advice, statuses }: {
    host: HostInfo | null;
    status: HostStatus | null;
    advice: HostAdvice | null;
    statuses: VmStatus[];
  } = $props();

  const threads = $derived(host?.cpu.cpus.filter((c) => c.online).length ?? 0);
  const cores = $derived(new Set(host?.cpu.cpus.map((c) => `${c.package}:${c.die}:${c.core}`)).size);
  const l3 = $derived(new Set(host?.cpu.cpus.map((c) => c.l3.join(','))).size);
  const notes = $derived(advice?.notes ?? []);
  const flagged = $derived(notes.filter((n) => n.level !== 'info').length);
  const owners = $derived(cpuOwners(statuses));
  const reserved = $derived.by(() => {
    if (!host || !advice?.vm_cpus) return new Set<number>();
    const forVms = new Set(parseCpus(advice.vm_cpus));
    return new Set(host.cpu.cpus.map((c) => c.id).filter((id) => !forVms.has(id)));
  });
  const byVm = $derived(new Map(statuses.map((s) => [s.vm, s])));
  const used = $derived(
    status?.memory_total_mib != null && status.memory_available_mib != null
      ? status.memory_total_mib - status.memory_available_mib
      : null,
  );
  const recent = $derived(live.recent(undefined, 8));
</script>

<div class="grid">
  <section class="panel" aria-labelledby="h-info">
    <h2 id="h-info">宿主机信息</h2>
    {#if host}
      <table class="kv"><tbody>
        {#if status?.model}<tr><th scope="row">型号</th><td>{[status.vendor, status.model].filter(Boolean).join(' ')}</td></tr>{/if}
        <tr><th scope="row">处理器</th><td>{host.cpu.model_name} · {cores} 核 {threads} 线程{l3 > 1 ? ` · ${l3} 组 L3` : ''}</td></tr>
        <tr><th scope="row">内存</th><td class="m">{gib(host.memory.total_mib)}</td></tr>
        <tr><th scope="row">操作系统</th><td>{status?.os ?? '—'} · <span class="m">Linux {host.kernel.release}</span></td></tr>
        <tr><th scope="row">虚拟化</th><td>{host.kvm.available ? `KVM（${host.kvm.module ?? '?'}${host.kvm.apicv ? '，AVIC/APICv' : ''}）` : 'KVM 不可用'} · IOMMU {host.iommu.enabled ? `${host.iommu.groups} 组` : '未开启'}</td></tr>
        <tr><th scope="row">时钟源</th><td class="m">{host.clock?.current ?? '—'}</td></tr>
        {#if status?.bios}<tr><th scope="row">BIOS</th><td class="m">{status.bios}</td></tr>{/if}
        {#if status?.uptime_secs != null}<tr><th scope="row">已运行</th><td>{duration(status.uptime_secs)}</td></tr>{/if}
        <tr><th scope="row">Kiln</th><td class="m">{live.version ? `kilnd ${live.version.version}` : 'kilnd'}{status?.qemu ? ` · ${status.qemu.replace('QEMU emulator version', 'QEMU')}` : ''}</td></tr>
      </tbody></table>
    {:else}
      <p class="wait">读取中…</p>
    {/if}
  </section>

  <section class="panel" aria-labelledby="h-res">
    <h2 id="h-res">资源</h2>
    <div class="meters">
      {#if status && used != null && status.memory_total_mib}
        <Meter label="内存" value={`${gib(used)} / ${gib(status.memory_total_mib)}`} ratio={used / status.memory_total_mib}
          note={`可用 ${gib(status.memory_available_mib ?? 0)}`} />
      {/if}
      {#if status?.load && threads}
        {@const [l1 = 0, l5 = 0, l15 = 0] = status.load}
        <Meter label="负载（1 分钟）" value={`${l1.toFixed(2)} / ${threads} 线程`} ratio={l1 / threads}
          note={`5 分钟 ${l5.toFixed(2)} · 15 分钟 ${l15.toFixed(2)}`} />
      {/if}
      {#if host && host.memory.hugepages_2m_total > 0}
        {@const usedHp = host.memory.hugepages_2m_total - host.memory.hugepages_2m_free}
        <Meter label="2 MiB 大页" value={`${usedHp} / ${host.memory.hugepages_2m_total}`} ratio={usedHp / host.memory.hugepages_2m_total} />
      {/if}
      {#if !status}<p class="wait">读取中…</p>{/if}
    </div>
  </section>

  <section class="panel" aria-labelledby="h-cpu">
    <h2 id="h-cpu">CPU 分配{#if advice?.vm_cpus}<span class="aside">虚拟机可用 <span class="m">{advice.vm_cpus}</span></span>{/if}</h2>
    {#if host}
      <CpuMap cpus={host.cpu.cpus} {owners} {reserved} />
    {:else}
      <p class="wait">读取中…</p>
    {/if}
  </section>

  <section class="panel" aria-labelledby="h-checks">
    <h2 id="h-checks">检查项{#if advice}<span class="aside" class:warn={flagged > 0}>{flagged > 0 ? `${flagged} 条需要注意` : '没有问题'}</span>{/if}</h2>
    {#if advice}
      <ul class="notes">
        {#each notes as n (n.code + n.message)}
          <li><NoteMark level={n.level} /><span>{n.message}<span class="code m">{n.code}</span></span></li>
        {/each}
        {#if advice.cmdline.length}
          <li><NoteMark level="info" /><span>建议的内核参数：<code class="m">{advice.cmdline.join(' ')}</code><span class="code">Kiln 不改启动配置，要你自己加。</span></span></li>
        {/if}
      </ul>
    {:else}
      <p class="wait">读取中…</p>
    {/if}
  </section>

  <section class="panel wide" aria-labelledby="h-vms">
    <h2 id="h-vms">虚拟机<span class="aside">{live.vms.length} 台 · 运行 {live.vms.filter((v) => v.state && v.state !== 'stopped').length} 台</span></h2>
    <div class="scroll">
      <table class="t">
        <thead><tr>
          <th scope="col">名称</th><th scope="col">状态</th><th scope="col">vCPU</th><th scope="col">绑核</th>
          <th scope="col">QEMU 进程</th><th scope="col">说明</th>
        </tr></thead>
        <tbody>
          {#each live.vms as vm (vm.name)}
            {@const s = byVm.get(vm.name)}
            <tr>
              <th scope="row"><a class="vmname" href={`/vms/${encodeURIComponent(vm.name)}`}><OsIcon os={vm.os} /><b>{vm.name}</b></a></th>
              <td><span class="st"><StateDot state={vm.state} valid={vm.valid} />{vm.valid ? STATE_LABEL[vm.state ?? 'stopped'] : '配置有错误'}</span></td>
              <td class="m">{s?.placement ? s.placement.vcpus.length : '—'}</td>
              <td class="m">{s?.placement ? formatCpus(s.placement.vcpus) : '—'}</td>
              <td class="m">{s?.pid ?? '—'}</td>
              <td class="desc">{vm.description ?? ''}</td>
            </tr>
          {:else}
            <tr><td colspan="6" class="muted">还没有虚拟机。</td></tr>
          {/each}
        </tbody>
      </table>
    </div>
  </section>

  <section class="panel wide" aria-labelledby="h-ev">
    <h2 id="h-ev">最近事件<a class="aside" href="/host/events">全部事件</a></h2>
    <EventTable entries={recent} empty="kilnd 启动以来还没有事件。" />
  </section>
</div>

<style>
  .vmname { display: inline-flex; align-items: center; gap: 6px; }
  .grid { padding: 12px 16px 16px; display: grid; grid-template-columns: repeat(auto-fit, minmax(460px, 1fr)); gap: 12px; align-content: start; }
  .wide { grid-column: 1 / -1; }
  .wait { margin: 0; padding: 12px; color: var(--text-3); }
  .aside.warn { color: var(--warn); }
  a.aside { color: var(--accent); }
  .meters { padding: 10px 12px 12px; display: flex; flex-direction: column; gap: 12px; }
  .notes { list-style: none; margin: 0; padding: 4px 12px 8px; }
  .notes li { display: flex; gap: 8px; align-items: flex-start; padding: 6px 0; border-bottom: 1px solid var(--line-faint); font-size: 12.5px; }
  .notes li:last-child { border-bottom: 0; }
  .notes :global(.mark) { margin-top: 2px; }
  .code { display: block; font-size: 11.5px; color: var(--text-3); }
  code { font-size: 12px; word-break: break-all; }
  .scroll { overflow-x: auto; }
  .st { display: inline-flex; align-items: center; gap: 6px; }
  .desc { white-space: normal; color: var(--text-2); width: 40%; }
</style>
