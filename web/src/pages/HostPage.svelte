<script lang="ts">
  import { Button } from 'carbon-components-svelte';
  import { onMount } from 'svelte';
  import { call } from '../lib/api/client';
  import type { HostAdvice, HostChangeGroup, HostInfo, HostStatus, VmDocument, VmStatus } from '../lib/api/types';
  import { live } from '../lib/live.svelte';
  import PageHead from '../lib/ui/PageHead.svelte';
  import Cpus from './host/Cpus.svelte';
  import Changes from './host/Changes.svelte';
  import Devices from './host/Devices.svelte';
  import Events from './host/Events.svelte';
  import Monitor from './host/Monitor.svelte';
  import Summary from './host/Summary.svelte';

  let { tab, hardware }: { tab: string; hardware?: 'pci' | 'usb' } = $props();

  let host = $state<HostInfo | null>(null);
  let status = $state<HostStatus | null>(null);
  let advice = $state<HostAdvice | null>(null);
  let statuses = $state<VmStatus[]>([]);
  let docs = $state<VmDocument[]>([]);
  let changes = $state<HostChangeGroup[] | null>(null);
  let error = $state('');

  const message = (e: unknown) => (e instanceof Error ? e.message : String(e));

  async function load() {
    error = '';
    try {
      [host, status, advice] = await Promise.all([call('host'), call('host_status'), call('host_advice')]);
    } catch (e) {
      error = message(e);
    }
  }
  async function loadChanges() {
    try {
      changes = await call('host_changes');
    } catch (e) {
      error = message(e);
    }
  }
  onMount(() => {
    void load();
    // Uptime, load and memory move; read them again now and then.
    const t = setInterval(() => call('host_status').then((s) => (status = s), () => {}), 10_000);
    return () => clearInterval(t);
  });

  // Where the running VMs are: read again whenever a state changes.
  const running = $derived(live.vms.filter((v) => v.state && v.state !== 'stopped').map((v) => `${v.name}:${v.state}`).join(','));
  $effect(() => {
    const names = running ? running.split(',').map((s) => s.split(':')[0]!) : [];
    Promise.all(names.map((name) => call('vm_status', { path: { name } }).catch(() => null))).then(
      (all) => (statuses = all.filter((s): s is VmStatus => s !== null)),
    );
  });

  const shown = $derived(hardware ? 'devices' : tab);
  $effect(() => {
    if (shown !== 'devices') return;
    const names = live.vms.map((v) => v.name);
    Promise.all(names.map((name) => call('get_vm', { path: { name } }).catch(() => null))).then(
      (all) => (docs = all.filter((d): d is VmDocument => d !== null)),
    );
  });
  $effect(() => {
    // Host changes follow the VMs starting and stopping.
    void running;
    if (shown === 'changes') void loadChanges();
  });

  const tabs = [
    { label: '摘要', href: '/' },
    { label: '监控', href: '/host/monitor' },
    { label: 'CPU 分配', href: '/host/cpus' },
    { label: '设备', href: '/host/devices' },
    { label: '宿主机改动', href: '/host/changes' },
    { label: '事件', href: '/host/events' },
  ];
  const title = $derived(hardware === 'pci' ? 'PCI 设备' : hardware === 'usb' ? 'USB 设备' : (status?.hostname ?? '宿主机'));
  const sub = $derived(
    hardware ? `宿主机 ${status?.hostname ?? ''}` : ['宿主机', [status?.vendor, status?.model].filter(Boolean).join(' ')].filter(Boolean).join(' · '),
  );
</script>

<PageHead {title} {sub} tabs={hardware ? undefined : tabs}>
  {#snippet actions()}
    {#if !hardware}<a class="btn link" href="/new">新建虚拟机</a>{/if}
    <Button kind="tertiary" size="small" on:click={() => { void load(); void live.refresh(); if (shown === 'changes') void loadChanges(); }}>刷新</Button>
  {/snippet}
</PageHead>

{#if error}<div class="pad"><div class="banner" role="alert"><strong>读取失败</strong>{error}</div></div>{/if}

{#if shown === ''}
  <Summary {host} {status} {advice} {statuses} />
{:else if shown === 'devices'}
  <Devices {host} {docs} show={hardware ?? 'all'} />
{:else if shown === 'changes'}
  <Changes groups={changes} onrefresh={loadChanges} />
{:else if shown === 'events'}
  <Events />
{:else if shown === 'monitor'}
  <Monitor {host} />
{:else if shown === 'cpus'}
  <Cpus {host} {running} />
{:else}
  <div class="pad"><section class="panel"><h2>找不到这一页</h2></section></div>
{/if}

<style>
  .pad { padding: 12px 16px 0; }
  .link { display: inline-flex; align-items: center; color: var(--text); }
  .link:hover { text-decoration: none; color: var(--text); }
</style>
