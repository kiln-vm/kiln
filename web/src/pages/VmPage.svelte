<script lang="ts">
  import { ApiError, call } from '../lib/api/client';
  import type { HostInfo, Plan, VmDocument, VmState, VmStatus } from '../lib/api/types';
  import { live, STATE_LABEL } from '../lib/live.svelte';
  import EventTable from '../lib/ui/EventTable.svelte';
  import PageHead from '../lib/ui/PageHead.svelte';
  import StateDot from '../lib/ui/StateDot.svelte';
  import Changes from './vm/Changes.svelte';
  import Config from './vm/Config.svelte';
  import Devices from './vm/Devices.svelte';
  import Monitor from './vm/Monitor.svelte';
  import Screen from './vm/Screen.svelte';
  import Snapshots from './vm/Snapshots.svelte';
  import Overview from './vm/Overview.svelte';
  import PlanView from './vm/Plan.svelte';

  let { name, tab }: { name: string; tab: string } = $props();

  const base = $derived(`/vms/${encodeURIComponent(name)}`);
  const tabs = $derived([
    { label: '摘要', href: base },
    { label: '画面', href: `${base}/screen` },
    { label: '监控', href: `${base}/monitor` },
    { label: '启动计划', href: `${base}/plan` },
    { label: '配置', href: `${base}/config` },
    { label: '设备', href: `${base}/devices` },
    { label: '快照', href: `${base}/snapshots` },
    { label: '宿主机改动', href: `${base}/changes` },
    { label: '事件', href: `${base}/events` },
  ]);

  const summary = $derived(live.vms.find((v) => v.name === name));
  const vmState: VmState = $derived(summary?.state ?? 'stopped');

  let status = $state<VmStatus | null>(null);
  let doc = $state<VmDocument | null>(null);
  let host = $state<HostInfo | null>(null);
  let plan = $state<Plan | null>(null);
  let planError = $state('');
  let busy = $state('');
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

  $effect(() => {
    if (tab !== 'plan' && tab !== 'changes') return;
    void vmState;
    planError = '';
    call('vm_plan', { path: { name } }).then(
      (p) => (plan = p),
      (e: unknown) => (planError = e instanceof Error ? e.message : String(e)),
    );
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
      await call(op, { path: { name } });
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

<PageHead title={name} sub={summary?.description ?? undefined} {tabs}>
  {#snippet meta()}
    <span class="state" style:color={summary && !summary.valid ? 'var(--bad)' : vmState === 'running' ? 'var(--ok)' : 'var(--text-2)'}>
      <StateDot state={vmState} valid={summary?.valid ?? true} />{summary && !summary.valid ? '配置有错误' : STATE_LABEL[vmState]}{#if (running || paused) && status?.uptime_secs != null}<span class="m"> · {uptime(status.uptime_secs)}</span>{/if}
    </span>
  {/snippet}
  {#snippet actions()}
    {#if stopped}
      <button class="btn primary" type="button" disabled={!!busy || !summary?.valid} onclick={() => act('start_vm', '启动')}>启动</button>
    {:else}
      <button class="btn" type="button" disabled={!!busy || !running} onclick={() => act('shutdown_vm', '关机')}>关机</button>
      <button class="btn" type="button" disabled={!!busy || !(running || paused)} onclick={() => act('reset_vm', '重启')}>重启</button>
      {#if paused}
        <button class="btn" type="button" disabled={!!busy} onclick={() => act('resume_vm', '继续')}>继续</button>
      {:else}
        <button class="btn" type="button" disabled={!!busy || !running} onclick={() => act('pause_vm', '暂停')}>暂停</button>
      {/if}
      <span class="sep" aria-hidden="true"></span>
      <button class="btn danger" type="button" disabled={!!busy || stopped} onclick={() => act('stop_vm', '强制停止')}>强制停止</button>
    {/if}
  {/snippet}
</PageHead>

{#if error}<div class="pad"><div class="banner" role="alert"><strong>出错</strong>{error}</div></div>{/if}
{#if busy || changing}<div class="pad"><p class="progress">{busy ? `正在${busy}…` : `${STATE_LABEL[vmState]}…`}</p></div>{/if}

{#if !summary && live.updated}
  <div class="pad"><section class="panel"><h2>找不到虚拟机 {name}</h2><p class="nf"><a href="/">回到宿主机</a></p></section></div>
{:else if tab === ''}
  <Overview {name} state={vmState} valid={summary?.valid ?? true} spec={doc?.spec ?? null} {status} {host}
    onadjusted={() => { loadDoc(); call('vm_status', { path: { name } }).then((s) => (status = s), () => {}); }} />
{:else if tab === 'screen'}
  <Screen {name} running={running || paused} spec={doc?.spec ?? null} />
{:else if tab === 'monitor'}
  <Monitor {name} running={running || paused} />
{:else if tab === 'plan'}
  <PlanView {plan} {planError} />
{:else if tab === 'devices'}
  <Devices {name} spec={doc?.spec ?? null} {host} running={running || paused} />
{:else if tab === 'snapshots'}
  <Snapshots {name} {stopped} />
{:else if tab === 'changes'}
  <Changes {name} running={!stopped} {plan} />
{:else if tab === 'events'}
  <div class="pad"><section class="panel" aria-label="事件"><EventTable entries={live.recent(name)} showVm={false} empty="kilnd 启动以来这台虚拟机还没有事件。" /></section></div>
{:else if tab === 'config'}
  <Config {name} {doc} {host} running={!stopped} onsaved={(d) => (doc = d)} />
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
