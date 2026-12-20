<script lang="ts">
  import { Button } from 'carbon-components-svelte';
  import { ApiError, call } from '../lib/api/client';
  import type { HostInfo, Plan, VmDocument, VmState, VmStatus } from '../lib/api/types';
  import { live, STATE_LABEL } from '../lib/live.svelte';
  import EventTable from '../lib/ui/EventTable.svelte';
  import PageHead from '../lib/ui/PageHead.svelte';
  import StateDot from '../lib/ui/StateDot.svelte';
  import { VmDraft } from '../lib/vmDraft.svelte';
  import Changes from './vm/Changes.svelte';
  import ConfigSection from './vm/ConfigSection.svelte';
  import BasicSection from './vm/sections/Basic.svelte';
  import CpuSection from './vm/sections/Cpu.svelte';
  import DisplaySection from './vm/sections/Display.svelte';
  import FileSection from './vm/sections/File.svelte';
  import MemorySection from './vm/sections/Memory.svelte';
  import NetworkSection from './vm/sections/Network.svelte';
  import PciSection from './vm/sections/Pci.svelte';
  import StorageSection from './vm/sections/Storage.svelte';
  import UsbSection from './vm/sections/Usb.svelte';
  import { CONFIG_PAGES, VM_GROUPS } from './vm/VmNav.svelte';
  import Monitor from './vm/Monitor.svelte';
  import Screen from './vm/Screen.svelte';
  import Snapshots from './vm/Snapshots.svelte';
  import Overview from './vm/Overview.svelte';
  import PlanView from './vm/Plan.svelte';
  import StartDialog from './vm/StartDialog.svelte';

  let { name, tab }: { name: string; tab: string } = $props();

  // One draft of the configuration for all of this VM's config pages.
  // svelte-ignore state_referenced_locally
  const draft = new VmDraft(name);
  $effect(() => {
    if (doc) draft.take(doc);
  });
  $effect(() => draft.guard());

  const pageLabel = $derived(VM_GROUPS.flatMap((g) => g.pages).find((p) => p.id === tab)?.label ?? '');
  // One line under each config page's title: what it sets, when it takes effect.
  const NOTES: Record<string, string> = {
    basic: '名称、系统、固件与平台、QEMU；保存后下次启动生效',
    cpu: '核数、绑核和宿主机调优；运行中能马上改的在页面最下面',
    memory: '保存后下次启动生效',
    storage: '磁盘与光驱；保存后下次启动生效',
    network: '网卡与端口转发；保存后下次启动生效',
    pci: '直通给虚拟机的 PCI 设备；保存后下次启动生效',
    usb: '启动时接入的 USB 设备；运行中插拔在下面',
    display: '远程画面、虚拟显卡、键鼠',
    file: '配置文件原文和历史版本',
  };

  const summary = $derived(live.vms.find((v) => v.name === name));
  const vmState: VmState = $derived(summary?.state ?? 'stopped');

  let status = $state<VmStatus | null>(null);
  let doc = $state<VmDocument | null>(null);
  let host = $state<HostInfo | null>(null);
  let plan = $state<Plan | null>(null);
  let planError = $state('');
  let busy = $state('');
  let startOpen = $state(false);
  let error = $state('');

  function loadDoc() {
    call('get_vm', { path: { name } }).then((d) => (doc = d), () => (doc = null));
  }
  loadDoc();
  call('host').then((h) => (host = h), () => {});

  // Re-read the details whenever the live state changes.
  $effect(() => {
    void vmState;
    call('vm_status', { path: { name } }).then((s) => (status = s), () => (status = null));
  });

  function loadPlan() {
    planError = '';
    call('vm_plan', { path: { name } }).then(
      (p) => (plan = p),
      (e: unknown) => (planError = e instanceof Error ? e.message : String(e)),
    );
  }
  $effect(() => {
    if (tab !== 'plan' && tab !== 'changes') return;
    void vmState;
    loadPlan();
  });

  type Action = 'start_vm' | 'shutdown_vm' | 'stop_vm' | 'reset_vm' | 'pause_vm' | 'resume_vm';
  function confirmText(op: Action): string | undefined {
    if (op === 'stop_vm') return `强制停止 ${name}？相当于拔电源，客户机里没保存的数据会丢失。`;
    if (op === 'reset_vm') return `重启 ${name}？相当于按复位键，客户机里没保存的数据会丢失。`;
    return undefined;
  }

  async function act(op: Action, label: string) {
    const ask = confirmText(op);
    if (ask && !confirm(ask)) return;
    busy = label;
    error = '';
    try {
      if (op === 'start_vm') await call(op, { path: { name }, body: null });
      else await call(op, { path: { name } });
    } catch (e) {
      error = e instanceof ApiError ? `${label}失败：${e.message}` : `${label}失败：${String(e)}`;
    } finally {
      busy = '';
      void live.refresh();
    }
  }

  const running = $derived(vmState === 'running');
  const paused = $derived(vmState === 'paused');
  const stopped = $derived(vmState === 'stopped');
  const uptime = (s: number) => `${Math.floor(s / 3600)}:${String(Math.floor((s % 3600) / 60)).padStart(2, '0')}:${String(s % 60).padStart(2, '0')}`;
  // Uptime ticks while the page is open.
  $effect(() => {
    if (!running && !paused) return;
    const t = setInterval(() => { if (status?.uptime_secs != null) status = { ...status, uptime_secs: status.uptime_secs + 1 }; }, 1000);
    return () => clearInterval(t);
  });
  const changing = $derived(vmState === 'starting' || vmState === 'stopping' || vmState === 'shutting_down');
</script>

<PageHead title={pageLabel && tab ? `${name} · ${pageLabel}` : name} sub={summary?.description ?? undefined}>
  {#snippet meta()}
    <span class="state" style:color={summary && !summary.valid ? 'var(--bad)' : vmState === 'running' ? 'var(--ok)' : 'var(--text-2)'}>
      <StateDot state={vmState} valid={summary?.valid ?? true} />{summary && !summary.valid ? '配置有错误' : STATE_LABEL[vmState]}{#if (running || paused) && status?.uptime_secs != null}<span class="m"> · {uptime(status.uptime_secs)}</span>{/if}
    </span>
  {/snippet}
  {#snippet actions()}
    {#if stopped}
      <Button kind="primary" size="small" disabled={!!busy || !summary?.valid} on:click={() => (startOpen = true)}>启动…</Button>
    {:else}
      <Button kind="tertiary" size="small" disabled={!!busy || !running} on:click={() => act('shutdown_vm', '关机')}>关机</Button>
      <Button kind="tertiary" size="small" disabled={!!busy || !(running || paused)} on:click={() => act('reset_vm', '重启')}>重启</Button>
      {#if paused}
        <Button kind="tertiary" size="small" disabled={!!busy} on:click={() => act('resume_vm', '继续')}>继续</Button>
      {:else}
        <Button kind="tertiary" size="small" disabled={!!busy || !running} on:click={() => act('pause_vm', '暂停')}>暂停</Button>
      {/if}
      <span class="sep" aria-hidden="true"></span>
      <Button kind="danger-tertiary" size="small" disabled={!!busy || stopped} on:click={() => act('stop_vm', '强制停止')}>强制停止</Button>
    {/if}
  {/snippet}
</PageHead>

<StartDialog {name} bind:open={startOpen} spec={doc?.spec ?? null} {draft}
  onstarted={() => void live.refresh()}
  onsaved={(d) => { doc = d; if (tab === 'plan' || tab === 'changes') loadPlan(); }} />

{#if error}<div class="pad"><div class="banner" role="alert"><strong>出错</strong>{error}</div></div>{/if}
{#if busy || changing}<div class="pad"><p class="progress">{busy ? `正在${busy}…` : `${STATE_LABEL[vmState]}…`}</p></div>{/if}

{#if !summary && live.updated}
  <div class="pad"><section class="panel"><h2>找不到虚拟机 {name}</h2><p class="nf"><a href="/">回到宿主机</a></p></section></div>
{:else if tab === ''}
  <Overview {name} state={vmState} valid={summary?.valid ?? true} spec={doc?.spec ?? null} {status} {host} />
{:else if tab === 'screen'}
  <Screen {name} running={running || paused} spec={doc?.spec ?? null} />
{:else if tab === 'monitor'}
  <Monitor {name} running={running || paused} />
{:else if tab === 'plan'}
  <PlanView {name} {plan} {planError} spec={doc?.spec ?? null} {draft} {stopped}
    onstarted={() => void live.refresh()}
    onsaved={(d) => { doc = d; loadPlan(); }} />
{:else if tab === 'snapshots'}
  <Snapshots {name} {stopped} />
{:else if tab === 'changes'}
  <Changes {name} running={!stopped} {plan} />
{:else if tab === 'events'}
  <div class="pad"><section class="panel" aria-label="事件"><EventTable entries={live.recent(name)} showVm={false} empty="kilnd 启动以来这台虚拟机还没有事件。" /></section></div>
{:else if CONFIG_PAGES.has(tab)}
  <ConfigSection {draft} running={!stopped} title={pageLabel}
    note={NOTES[tab]}
    onsaved={(d) => (doc = d)}>
    {#if tab === 'file'}
      <FileSection {draft} {name} running={!stopped} />
    {:else if !draft.spec}
      <p class="nf">配置有错误，表单打不开。请在「配置文件」里改好。</p>
    {:else if tab === 'cpu'}
      <CpuSection {draft} spec={draft.spec} {host} {name} running={running || paused}
        onadjusted={() => { loadDoc(); call('vm_status', { path: { name } }).then((s) => (status = s), () => {}); }} />
    {:else if tab === 'memory'}
      <MemorySection {draft} spec={draft.spec} {host} />
    {:else if tab === 'basic'}
      <BasicSection {draft} spec={draft.spec} />
    {:else if tab === 'storage'}
      <StorageSection {draft} spec={draft.spec} />
    {:else if tab === 'network'}
      <NetworkSection {draft} spec={draft.spec} />
    {:else if tab === 'pci'}
      <PciSection {draft} spec={draft.spec} {host} />
    {:else if tab === 'usb'}
      <UsbSection {draft} spec={draft.spec} {host} {name} running={running || paused} />
    {:else if tab === 'display'}
      <DisplaySection {draft} spec={draft.spec} />
    {/if}
  </ConfigSection>
{:else if tab === 'config' || tab === 'devices'}
  <div class="pad"><section class="panel"><h2>这一页搬家了</h2><p class="nf">配置按类别分到了左边「配置」下面的各页；<a href={`/vms/${encodeURIComponent(name)}/${tab === 'devices' ? 'usb' : 'cpu'}`}>去{tab === 'devices' ? '「USB 设备」' : '「处理器」'}</a>。</p></section></div>
{:else}
  <div class="pad"><section class="panel"><h2>找不到这一页</h2></section></div>
{/if}

<style>
  .pad { padding: 12px 16px 0; }
  .nf { margin: 0; padding: 12px; color: var(--text-3); }
  .progress { margin: 0; color: var(--accent); }
  .state { display: inline-flex; align-items: center; gap: 5px; font-size: 12px; }
  .sep { width: 1px; background: var(--line); margin: 0 4px; }
</style>
