<!--
  The left column while a VM is open: back to the host, a switcher for the
  other VMs, and this VM's pages in groups.
-->
<script lang="ts" module>
  export type VmPageId = { id: string; label: string };
  export const VM_GROUPS: { label: string; pages: VmPageId[] }[] = [
    { label: '常用', pages: [
      { id: '', label: '概览' },
      { id: 'screen', label: '画面' },
      { id: 'monitor', label: '实时监控' },
    ] },
    { label: '配置', pages: [
      { id: 'basic', label: '基本' },
      { id: 'cpu', label: '处理器' },
      { id: 'memory', label: '内存' },
      { id: 'storage', label: '存储' },
      { id: 'network', label: '网络' },
      { id: 'pci', label: 'PCI 直通' },
      { id: 'usb', label: 'USB 设备' },
      { id: 'display', label: '显示' },
      { id: 'file', label: '配置文件' },
    ] },
    { label: '运行', pages: [
      { id: 'plan', label: '启动计划' },
      { id: 'changes', label: '宿主机改动' },
    ] },
    { label: '维护', pages: [
      { id: 'snapshots', label: '快照' },
      { id: 'events', label: '事件日志' },
    ] },
  ];
  export const CONFIG_PAGES = new Set(VM_GROUPS[1]!.pages.map((p) => p.id));
</script>

<script lang="ts">
  import { live, STATE_LABEL } from '../../lib/live.svelte';
  import { router } from '../../lib/router.svelte';
  import OsIcon from '../../lib/ui/OsIcon.svelte';

  let { name, tab }: { name: string; tab: string } = $props();

  const vm = $derived(live.vms.find((v) => v.name === name));
  const base = $derived(`/vms/${encodeURIComponent(name)}`);
  const href = (id: string) => (id ? `${base}/${id}` : base);

  let open = $state(false);
  function pick(other: string) {
    open = false;
    if (other !== name) router.go(`/vms/${encodeURIComponent(other)}${tab ? `/${tab}` : ''}`);
  }
</script>

<nav class="vmnav" aria-label={`虚拟机 ${name}`}>
  <a class="back" href="/">‹ 返回宿主机</a>

  <div class="switch">
    <button type="button" class="cur" aria-haspopup="listbox" aria-expanded={open} onclick={() => (open = !open)}>
      <OsIcon os={vm?.os} state={vm?.state} valid={vm?.valid ?? true} badge />
      <span class="who">
        <span class="nm">{name}</span>
        <span class="st">{vm ? (vm.valid ? STATE_LABEL[vm.state ?? 'stopped'] : '配置有错误') : ''}</span>
      </span>
      <span class="chev" aria-hidden="true">⌄</span>
    </button>
    {#if open}
      <ul class="list" role="listbox" aria-label="切换虚拟机">
        {#each live.vms as v (v.name)}
          <li role="option" aria-selected={v.name === name}>
            <button type="button" onclick={() => pick(v.name)}>
              <OsIcon os={v.os} state={v.state} valid={v.valid} badge />
              <span class="nm">{v.name}</span>
              <span class="st">{v.valid ? STATE_LABEL[v.state ?? 'stopped'] : '配置错误'}</span>
            </button>
          </li>
        {/each}
      </ul>
    {/if}
  </div>

  {#each VM_GROUPS as g (g.label)}
    <div class="group">{g.label}</div>
    {#each g.pages as p (p.id)}
      <a class="item" href={href(p.id)} aria-current={tab === p.id ? 'page' : undefined}>{p.label}</a>
    {/each}
  {/each}
</nav>

<svelte:window onclick={(e) => { if (open && !(e.target as Element).closest('.switch')) open = false; }} />

<style>
  .vmnav { padding: 6px 0 12px; font-size: 13px; }
  .back { display: block; padding: 6px 12px; color: var(--text-2); }
  .back:hover { color: var(--accent); }
  .switch { position: relative; margin: 4px 8px 6px; }
  .cur { width: 100%; display: flex; align-items: center; gap: 8px; padding: 6px 8px; border: 1px solid var(--line); background: var(--panel); color: var(--text); font: inherit; text-align: left; cursor: pointer; }
  .cur:hover { border-color: var(--accent); }
  .who { flex: 1; min-width: 0; display: flex; flex-direction: column; }
  .nm { font-weight: 600; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .st { font-size: 11.5px; color: var(--text-3); }
  .chev { color: var(--text-3); }
  .list { position: absolute; z-index: 30; left: 0; right: 0; top: calc(100% + 2px); margin: 0; padding: 2px 0; list-style: none; background: var(--panel); border: 1px solid var(--line); box-shadow: 0 4px 12px var(--shadow); }
  .list button { width: 100%; display: flex; align-items: center; gap: 8px; height: 30px; padding: 0 8px; border: 0; background: transparent; color: var(--text); font: inherit; text-align: left; cursor: pointer; }
  .list button .nm { flex: 1; font-weight: 400; }
  .list [aria-selected='true'] button { background: var(--select); }
  .list button:hover { background: var(--accent-soft); }
  .group { padding: 12px 12px 4px; font-size: 11.5px; font-weight: 600; color: var(--text-3); }
  .item { display: block; height: 28px; line-height: 28px; padding: 0 12px 0 20px; color: var(--text); }
  .item:hover { background: var(--accent-soft); text-decoration: none; color: var(--text); }
  .item[aria-current='page'] { background: var(--select); box-shadow: inset 3px 0 0 var(--accent); font-weight: 600; }
</style>
