<script lang="ts">
  import { call } from '../../lib/api/client';
  import type { HostChangeGroup, HostInfo, UsbAttached, VmSpec, VmState, VmStatus } from '../../lib/api/types';
  import { count, pct, series } from '../../lib/charts/scale';
  import LineChart from '../../lib/charts/LineChart.svelte';
  import { live, STATE_LABEL } from '../../lib/live.svelte';
  import { pciClass, pciName } from '../../lib/pci';
  import { usbKey, usbName } from '../../lib/usb';
  import EventTable from '../../lib/ui/EventTable.svelte';
  import OsIcon from '../../lib/ui/OsIcon.svelte';
  import StateDot from '../../lib/ui/StateDot.svelte';
  import Adjust from './Adjust.svelte';

  let { name, state: vmState, valid, spec, status, host, onadjusted }: {
    name: string;
    state: VmState;
    valid: boolean;
    spec: VmSpec | null;
    status: VmStatus | null;
    host: HostInfo | null;
    onadjusted: () => void;
  } = $props();

  const running = $derived(vmState === 'running' || vmState === 'paused');
  const SW: Record<string, string> = { on: '开', off: '关', auto: '自动' };
  const OS: Record<string, string> = { windows: 'Windows', linux: 'Linux', other: '其他' };
  const PIN: Record<string, string> = { exclusive: '独占', shared: '共享', none: '不绑', manual: '指定 CPU' };
  const KIND: Record<string, string> = { write: '写入', new_irqs: '新中断', bind: '换驱动', module: '加载模块', allowed_cpus: '限制 CPU' };

  const gpu = $derived(
    (spec?.pci ?? [])
      .map((p) => host?.pci.find((d) => d.address === p.address))
      .find((d) => d && d.class.replace(/^0x/, '').startsWith('03')),
  );
  const display = $derived.by(() => {
    const kind = spec?.display?.type ?? 'vnc';
    if (kind === 'none') return gpu ? `无虚拟显卡，画面走直通的 ${pciName(gpu)}` : '无';
    return `VNC（${spec?.display?.input ? '可接管键鼠' : '只看画面'}）${spec?.display?.vga ? ` · ${spec.display.vga}` : ''}`;
  });
  const cpuText = $derived.by(() => {
    const c = spec?.cpu;
    if (!c) return '—';
    const threads = c.threads ?? 1;
    return `${c.model && c.model !== 'host' ? c.model : 'host 型号'} · ${c.cores * threads * (c.sockets ?? 1)} vCPU（${c.cores} 核 × ${threads} 线程）`;
  });
  const disk = $derived(spec?.disk?.[0]);

  // Live figures: the latest sample of this VM, and its exits over time.
  const samples = $derived(live.stats.map((s) => ({ time: s.time, vm: s.vms.find((v) => v.vm === name) })));
  const now = $derived(samples.at(-1)?.vm);
  const avg = (xs: number[]) => (xs.length ? xs.reduce((a, b) => a + b, 0) / xs.length : null);
  const busy = $derived(now ? avg(now.vcpus.map((v) => v.busy)) : null);
  const wait = $derived(now ? avg(now.vcpus.map((v) => v.wait)) : null);
  const recent = $derived(samples.filter((s) => s.vm).slice(-300));
  const span = $derived(10 * 60 * 1000);

  /** One tile per vCPU: its load now and where it runs. */
  const vcpus = $derived.by(() => {
    const p = status?.placement;
    const n = p?.vcpus.length || now?.vcpus.length || 0;
    return [...Array(n).keys()].map((i) => {
      const s = now?.vcpus.find((v) => v.index === i);
      const pinned = p?.vcpus[i];
      return { i, busy: s?.busy ?? null, cpu: pinned ?? s?.host_cpu ?? null, pinned: pinned !== undefined };
    });
  });

  // Passed-through devices and the USB devices plugged in now.
  let usb = $state<UsbAttached[]>([]);
  let changes = $state<HostChangeGroup[]>([]);
  $effect(() => {
    void live.state(name);
    if (!running) {
      usb = [];
      changes = [];
      return;
    }
    call('list_usb', { path: { name } }).then((u) => (usb = u), () => (usb = []));
    call('host_changes').then((all) => (changes = all.filter((g) => g.vms.includes(name))), () => (changes = []));
  });
  const steps = $derived(changes.flatMap((g) => g.steps));
  const usbLabel = (u: UsbAttached) =>
    usbName(
      host?.usb.find((h) => (u.bus != null ? h.bus === u.bus && h.device === u.addr : usbKey(h.vendor, h.product) === usbKey(u.vendor, u.product))),
      u.vendor && u.product ? usbKey(u.vendor, u.product) : u.id,
    );
  const uptime = (s: number) => `${Math.floor(s / 3600)}:${String(Math.floor((s % 3600) / 60)).padStart(2, '0')}:${String(s % 60).padStart(2, '0')}`;
</script>

<div class="grid">
  <section class="panel" aria-labelledby="o-run">
    <h2 id="o-run">运行信息</h2>
    <table class="kv"><tbody>
      <tr><th scope="row">状态</th><td><span class="st"><StateDot state={vmState} {valid} />{valid ? STATE_LABEL[vmState] : '配置有错误'}{#if running && status?.uptime_secs != null}<span class="m muted"> · 已运行 {uptime(status.uptime_secs)}</span>{/if}</span></td></tr>
      {#if running}<tr><th scope="row">QEMU</th><td class="m">PID {status?.pid ?? '—'} · q35 · KVM</td></tr>{/if}
      {#if spec}
        {#if spec.description}<tr><th scope="row">说明</th><td>{spec.description}</td></tr>{/if}
        <tr><th scope="row">客户机</th><td><span class="st"><OsIcon os={spec.guest?.os ?? 'other'} />{OS[spec.guest?.os ?? 'other']}</span></td></tr>
        <tr><th scope="row">CPU</th><td>{cpuText}</td></tr>
        <tr><th scope="row">内存</th><td class="m">{spec.memory.size}{spec.memory.hugepages ? ' · 大页' : ''}{spec.memory.prealloc ? ' · 预分配' : ''}</td></tr>
        <tr><th scope="row">固件</th><td>{(spec.firmware?.type ?? 'uefi').toUpperCase()} · 安全启动 {SW[spec.firmware?.secure_boot ?? 'auto']} · TPM {SW[spec.tpm?.enable ?? 'auto']}</td></tr>
        <tr><th scope="row">Hyper-V 优化</th><td>{SW[spec.hyperv?.enable ?? 'auto']}</td></tr>
        {#if disk}<tr><th scope="row">系统盘</th><td class="m path">{disk.path.split('/').at(-1)}{disk.bus ? ` · ${disk.bus}` : ''}{(spec.disk?.length ?? 0) > 1 ? ` · 共 ${spec.disk?.length} 块` : ''}</td></tr>{/if}
        <tr><th scope="row">显示</th><td>{display}</td></tr>
      {/if}
    </tbody></table>
  </section>

  <section class="panel" aria-labelledby="o-live">
    <h2 id="o-live">实时<span class="aside m">每 {Math.round(live.statsInterval / 1000)} 秒</span></h2>
    {#if !running}
      <p class="free">虚拟机没有运行。</p>
    {:else}
      <div class="live">
        <div class="tiles">
          <div><span>vCPU 平均</span><b class="m">{pct(busy)}</b></div>
          <div><span>VM exit / 秒</span><b class="m">{now?.exits ? count(now.exits.total) : '—'}</b></div>
          <div><span>等待调度</span><b class="m">{pct(wait)}</b></div>
        </div>
        <div class="cap">VM exit / 秒 · 最近 10 分钟</div>
        {#if recent.length > 1 && recent.some((s) => s.vm?.exits)}
          <LineChart label="最近 10 分钟每秒 VM exit 次数" height={96} {span} format={count}
            times={recent.map((s) => s.time)}
            series={[{ name: 'VM exit / 秒', color: series()[0], values: recent.map((s) => s.vm?.exits?.total ?? null) }]} />
        {:else}
          <p class="free">还在收集数据，或者 QEMU 不提供 VM exit 统计。</p>
        {/if}
      </div>
    {/if}
  </section>

  {#if running && status?.placement}
    {@const p = status.placement}
    <section class="panel wide" aria-labelledby="o-pin">
      <h2 id="o-pin">vCPU 与绑核<span class="aside">{PIN[p.mode ?? 'exclusive']}{p.vcpus.length ? '' : '（vCPU 在宿主机调度下浮动）'} · 其他线程 {p.emulator ?? '不限'} · IO 线程 {p.iothreads ?? '同其他线程'}{p.nice != null ? ` · vCPU nice ${p.nice}` : ''}</span></h2>
      <div class="vcpus">
        {#each vcpus as v (v.i)}
          <div class="vcpu">
            <div class="vid m">v{v.i}</div>
            <div class="load m">{pct(v.busy)}</div>
            <div class="bar"><i style:width={`${Math.min(100, v.busy ?? 0)}%`}></i></div>
            <div class="where m" class:float={!v.pinned}>{v.cpu == null ? '—' : v.pinned ? `CPU ${v.cpu}` : `在 ${v.cpu}`}</div>
          </div>
        {/each}
      </div>
    </section>
  {/if}

  <section class="panel" aria-labelledby="o-dev">
    <h2 id="o-dev">直通设备与 USB<a class="aside" href={`/vms/${encodeURIComponent(name)}/devices`}>管理</a></h2>
    {#if (spec?.pci?.length ?? 0) + usb.length + (running ? 0 : (spec?.usb?.length ?? 0)) === 0}
      <p class="free">没有直通设备。</p>
    {:else}
      <div class="scroll">
        <table class="t">
          <thead><tr><th scope="col">设备</th><th scope="col">地址</th><th scope="col">方式</th></tr></thead>
          <tbody>
            {#each spec?.pci ?? [] as p (p.address)}
              {@const d = host?.pci.find((x) => x.address === p.address)}
              <tr><td>{d ? `${pciName(d)}` : p.address}{#if d}<span class="muted"> · {pciClass(d)}</span>{/if}</td><td class="m">{p.address}</td><td>vfio-pci</td></tr>
            {/each}
            {#if running}
              {#each usb as u (u.id)}
                <tr><td>{usbLabel(u)}</td><td class="m">{u.bus != null ? `${u.bus}-${u.addr}` : `${u.vendor ?? ''}:${u.product ?? ''}`}</td><td>USB 直通</td></tr>
              {/each}
            {:else}
              {#each spec?.usb ?? [] as u, i (i)}
                <tr><td>{usbLabel({ id: '', vendor: u.vendor, product: u.product })}</td><td class="m">{u.vendor ?? ''}:{u.product ?? ''}</td><td>USB 直通（启动时接入）</td></tr>
              {/each}
            {/if}
          </tbody>
        </table>
      </div>
    {/if}
  </section>

  {#if running}
    <Adjust {name} {spec} {onadjusted} />
  {/if}

  {#if running}
    <section class="panel wide" aria-labelledby="o-ch">
      <h2 id="o-ch">宿主机改动<span class="aside">{steps.length} 项 · 停止或出错时按倒序还原 · <a href={`/vms/${encodeURIComponent(name)}/changes`}>详情</a></span></h2>
      {#if steps.length === 0}
        <p class="free">这台虚拟机运行时没有改动宿主机。</p>
      {:else}
        <div class="scroll">
          <table class="t">
            <thead><tr><th scope="col">#</th><th scope="col">改动</th><th scope="col">对象</th><th scope="col">还原为</th><th scope="col">现在</th></tr></thead>
            <tbody>
              {#each steps as s, i (i)}
                <tr><td class="m">{i + 1}</td><td>{KIND[s.kind] ?? s.kind}</td><td class="m wrap">{s.target}</td><td class="m">{s.before ?? '（无）'}</td><td class="m now">{s.after ?? '—'}</td></tr>
              {/each}
            </tbody>
          </table>
        </div>
      {/if}
    </section>
  {/if}

  <section class="panel wide" aria-labelledby="o-ev">
    <h2 id="o-ev">最近事件<a class="aside" href={`/vms/${encodeURIComponent(name)}/events`}>全部</a></h2>
    <EventTable entries={live.recent(name, 8)} showVm={false} empty="kilnd 启动以来这台虚拟机还没有事件。" />
  </section>
</div>

<style>
  .grid { padding: 12px 16px 16px; display: grid; grid-template-columns: repeat(auto-fit, minmax(460px, 1fr)); gap: 12px; align-content: start; }
  .grid > :global(section) { min-width: 0; }
  .wide { grid-column: 1 / -1; }
  .st { display: inline-flex; align-items: center; gap: 6px; }
  .path { word-break: break-all; }
  .muted { color: var(--text-3); }
  a.aside, .aside a { color: var(--accent); }
  .free { margin: 0; padding: 10px 12px 12px; color: var(--text-2); font-size: 12.5px; }
  .scroll { overflow-x: auto; }
  .wrap { white-space: normal; word-break: break-all; }
  .now { color: var(--accent); }

  .live { padding: 10px 12px 12px; display: flex; flex-direction: column; gap: 10px; }
  .tiles { display: grid; grid-template-columns: repeat(3, minmax(0, 1fr)); gap: 1px; background: var(--line-soft); border: 1px solid var(--line-soft); }
  .tiles > div { background: var(--panel); padding: 8px 10px; display: flex; flex-direction: column; }
  .tiles span { font-size: 11.5px; color: var(--text-3); }
  .tiles b { font-size: 20px; font-weight: 400; }
  .cap { font-size: 12px; color: var(--text-2); }

  .vcpus { padding: 10px 12px 12px; display: grid; grid-template-columns: repeat(auto-fill, minmax(68px, 1fr)); gap: 3px; }
  .vcpu { border: 1px solid var(--line); display: flex; flex-direction: column; }
  .vid { font-size: 10.5px; color: var(--text-3); padding: 3px 5px; border-bottom: 1px solid var(--line-faint); }
  .load { font-size: 14px; padding: 4px 5px 2px; }
  .bar { height: 4px; margin: 0 5px 4px; background: var(--track); }
  .bar i { display: block; height: 4px; background: var(--series-1); }
  .where { font-size: 10.5px; color: var(--on-fill); background: var(--series-1); padding: 2px 5px; }
  .where.float { background: var(--panel-head); color: var(--text-2); }
</style>
