<script lang="ts">
  import { onDestroy, onMount } from 'svelte';
  import { call, logout } from './lib/api/client';
  import type { HostInfo } from './lib/api/types';
  import { pciName } from './lib/pci';
  import { live, STATE_LABEL } from './lib/live.svelte';
  import { router } from './lib/router.svelte';
  import { theme, type ThemeChoice } from './lib/theme.svelte';
  import Logo from './lib/ui/Logo.svelte';
  import OsIcon from './lib/ui/OsIcon.svelte';
  import TreeIcon from './lib/ui/TreeIcon.svelte';
  import NewVm from './pages/NewVm.svelte';
  import Settings from './pages/Settings.svelte';
  import HostPage from './pages/HostPage.svelte';
  import VmPage from './pages/VmPage.svelte';
  import VmNav from './pages/vm/VmNav.svelte';

  let { onlogout }: { onlogout: () => void } = $props();

  onMount(() => live.start());
  onDestroy(() => live.stop());

  $effect(() => {
    if (live.loggedOut) onlogout();
  });

  async function signOut() {
    live.stop();
    await logout();
    onlogout();
  }

  const parts = $derived(router.parts);
  const section = $derived(parts[0] ?? '');
  const vmName = $derived(section === 'vms' ? parts[1] : undefined);

  type Item = { label: string; href: string; meta?: string; indent?: boolean };
  const hardware: Item[] = [
    { label: 'PCI 设备', href: '/hardware/pci' },
    { label: 'USB 设备', href: '/hardware/usb' },
  ];
  const system: Item[] = [
    { label: '设置', href: '/system/settings' },
    { label: '关于', href: '/system' },
  ];

  function current(href: string): boolean {
    return href === '/' ? section === '' || section === 'host' : router.path === href || (href !== '/system' && router.path.startsWith(`${href}/`));
  }

  // Hardware counts for the tree, and what the search box looks through.
  let host = $state<HostInfo | null>(null);
  onMount(() => {
    call('host').then((h) => (host = h), () => {});
  });

  let query = $state('');
  let open = $state(false);
  let active = $state(0);
  type Hit = { label: string; detail: string; href: string };
  const hits = $derived.by((): Hit[] => {
    const q = query.trim().toLowerCase();
    if (!q) return [];
    const has = (...xs: (string | null | undefined)[]) => xs.some((x) => x?.toLowerCase().includes(q));
    const out: Hit[] = [];
    for (const v of live.vms) if (has(v.name, v.description)) out.push({ label: v.name, detail: '虚拟机', href: `/vms/${encodeURIComponent(v.name)}` });
    for (const d of host?.pci ?? []) if (has(d.address, pciName(d), d.vendor_name, d.device_name)) out.push({ label: pciName(d), detail: `PCI ${d.address}`, href: '/hardware/pci' });
    for (const u of host?.usb ?? []) if (has(u.product_name, u.manufacturer_name, `${u.vendor}:${u.product}`.replaceAll('0x', ''))) out.push({ label: [u.manufacturer_name, u.product_name].filter(Boolean).join(' ') || `${u.vendor}:${u.product}`, detail: `USB ${u.bus}-${u.device}`, href: '/hardware/usb' });
    return out.slice(0, 12);
  });
  function go(h: Hit | undefined) {
    if (!h) return;
    router.go(h.href.split('#')[0]!);
    query = '';
    open = false;
  }
  function keys(e: KeyboardEvent) {
    if (e.key === 'ArrowDown') { active = Math.min(active + 1, hits.length - 1); e.preventDefault(); }
    else if (e.key === 'ArrowUp') { active = Math.max(active - 1, 0); e.preventDefault(); }
    else if (e.key === 'Enter') go(hits[active]);
    else if (e.key === 'Escape') { query = ''; open = false; }
  }

  const time = $derived(live.updated?.toLocaleTimeString('zh-CN', { hour12: false }) ?? '—');
</script>

<div class="app">
  <header class="top">
    <a class="brand" href="/"><Logo /><span class="name">Kiln</span><span class="sub">虚拟机管理</span></a>
    <div class="search" role="combobox" aria-expanded={open && hits.length > 0} aria-haspopup="listbox" aria-controls="search-hits">
      <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" aria-hidden="true"><path d="M11 18a7 7 0 1 0 0-14 7 7 0 0 0 0 14zM20 20l-4-4"></path></svg>
      <input type="search" aria-label="搜索" placeholder="搜索虚拟机、设备、PCI 地址" bind:value={query}
        oninput={() => { open = true; active = 0; }} onfocus={() => (open = true)} onblur={() => setTimeout(() => (open = false), 150)} onkeydown={keys} />
      {#if open && query.trim()}
        <ul class="hits" id="search-hits" role="listbox">
          {#each hits as h, i (h.href + h.detail)}
            <li role="option" aria-selected={i === active}><button type="button" class:on={i === active} onmousedown={(e) => { e.preventDefault(); go(h); }}><span>{h.label}</span><span class="m">{h.detail}</span></button></li>
          {:else}
            <li class="none">没有找到</li>
          {/each}
        </ul>
      {/if}
    </div>
    <div class="right">
      <span class="link">
        <span class="led" class:up={live.link === 'up'} class:down={live.link === 'down'}></span>
        {live.link === 'up' ? 'kilnd 已连接' : live.link === 'down' ? 'kilnd 连接中断' : '正在连接 kilnd'}
      </span>
      {#if live.peer}<span>uid {live.peer.uid}</span>{/if}
      <label class="theme">外观
        <select value={theme.choice} onchange={(e) => theme.set(e.currentTarget.value as ThemeChoice)}>
          <option value="auto">跟随系统</option>
          <option value="light">浅色</option>
          <option value="dark">深色</option>
        </select>
      </label>
      <button class="out" type="button" onclick={signOut}>退出登录</button>
    </div>
  </header>

  <div class="body">
    {#if section === 'vms' && vmName}
      <aside class="tree">{#key vmName}<VmNav name={vmName} tab={parts[2] ?? ''} />{/key}</aside>
    {:else}
    <nav class="tree" aria-label="对象树">
      <div class="group">清单</div>
      <a class="item" href="/" aria-current={current('/') ? 'page' : undefined}>
        <TreeIcon kind="host" /><span class="label">宿主机</span>
      </a>
      <div class="item static"><TreeIcon kind="vms" /><span class="label">虚拟机</span><span class="meta m">{live.vms.length}</span></div>
      {#each live.vms as vm (vm.name)}
        <a class="item indent" href={`/vms/${encodeURIComponent(vm.name)}`} aria-current={vmName === vm.name ? 'page' : undefined}
          title={vm.valid ? STATE_LABEL[vm.state ?? 'stopped'] : '配置有错误'}>
          <OsIcon os={vm.os} state={vm.state} valid={vm.valid} badge />
          <span class="label">{vm.name}</span>
          <span class="meta">{vm.valid ? (vm.state && vm.state !== 'stopped' ? STATE_LABEL[vm.state] : '') : '配置错误'}</span>
        </a>
      {/each}

      <div class="group">硬件</div>
      {#each hardware as i (i.href)}
        <a class="item" href={i.href} aria-current={current(i.href) ? 'page' : undefined}><TreeIcon kind={i.href.endsWith('usb') ? 'usb' : 'pci'} /><span class="label">{i.label}</span>{#if host}<span class="meta m">{i.href.endsWith('usb') ? host.usb.filter((u) => !/hub/i.test(u.product_name ?? '')).length : host.pci.length}</span>{/if}</a>
      {/each}

      <div class="group">系统</div>
      {#each system as i (i.href)}
        <a class="item" href={i.href} aria-current={current(i.href) ? 'page' : undefined}><TreeIcon kind={i.href.endsWith('settings') ? 'settings' : 'about'} /><span class="label">{i.label}</span></a>
      {/each}
    </nav>
    {/if}

    <main>
      {#if section === '' || section === 'host'}
        {#key 'host'}<HostPage tab={parts[1] ?? ''} />{/key}
      {:else if section === 'vms' && vmName}
        {#key vmName}<VmPage name={vmName} tab={parts[2] ?? ''} />{/key}
      {:else if router.path === '/hardware/pci'}
        <HostPage tab="devices" hardware="pci" />
      {:else if router.path === '/hardware/usb'}
        <HostPage tab="devices" hardware="usb" />
      {:else if router.path === '/new'}
        <NewVm />
      {:else if router.path === '/system/settings'}
        <Settings />
      {:else if router.path === '/system'}
        <div class="pad">
          <section class="panel">
            <h2>关于</h2>
            <table class="kv"><tbody>
              <tr><th scope="row">kilnd</th><td class="m">{live.version ? `${live.version.version} · API ${live.version.api_version}` : '—'}</td></tr>
              <tr><th scope="row">调用者</th><td class="m">{live.peer ? `uid ${live.peer.uid} · gid ${live.peer.gid} · ${live.peer.authorized_by}` : '—'}</td></tr>
            </tbody></table>
          </section>
        </div>
      {:else}
        <div class="pad"><section class="panel"><h2>找不到这一页</h2><p class="nf"><a href="/">回到宿主机</a></p></section></div>
      {/if}
    </main>
  </div>

  <footer class="status">
    <span>{live.link === 'up' ? '已连接' : live.link === 'down' ? '连接中断，正在重试' : '连接中'}</span>
    <span>虚拟机 {live.vms.length} 台 · 运行 {live.vms.filter((v) => v.state === 'running').length} 台</span>
    <span class="push m">{live.version ? `kilnd ${live.version.version}` : ''}</span>
    <span>更新于 <span class="m">{time}</span></span>
  </footer>
</div>

<style>
  .app { min-height: 100vh; display: flex; flex-direction: column; }

  .top { display: flex; align-items: center; gap: 16px; min-height: 40px; padding: 0 14px; background: var(--top); color: var(--top-text); }
  .brand { display: flex; align-items: center; gap: 8px; color: inherit; }
  .brand:hover { text-decoration: none; color: inherit; }
  .name { font-weight: 600; letter-spacing: 0.02em; }
  .sub { color: var(--top-text-2); }
  .search { position: relative; display: flex; align-items: center; gap: 6px; height: 26px; padding: 0 8px; width: 320px; max-width: 40vw; background: var(--top-2); border: 1px solid var(--top-line); color: var(--top-text-2); }
  .search input { flex: 1; min-width: 0; border: 0; outline: 0; background: transparent; color: var(--top-text); font: inherit; font-size: 12.5px; }
  .search:focus-within { border-color: var(--accent); }
  .hits { position: absolute; z-index: 20; top: 28px; left: -1px; right: -1px; margin: 0; padding: 2px 0; list-style: none; background: var(--panel); border: 1px solid var(--line); box-shadow: 0 4px 12px var(--shadow); }
  .hits button { width: 100%; display: flex; gap: 10px; align-items: center; height: 28px; padding: 0 10px; border: 0; background: transparent; color: var(--text); font: inherit; font-size: 12.5px; text-align: left; cursor: pointer; }
  .hits button span:first-child { flex: 1; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .hits button .m { font-size: 11.5px; color: var(--text-3); }
  .hits button.on, .hits button:hover { background: var(--accent-soft); }
  .hits .none { padding: 6px 10px; font-size: 12.5px; color: var(--text-3); }
  .right { margin-left: auto; display: flex; align-items: center; gap: 16px; font-size: 12.5px; color: var(--top-text-3); }
  .link { display: flex; align-items: center; gap: 6px; }
  .led { width: 8px; height: 8px; border-radius: 50%; background: var(--top-text-2); }
  .led.up { background: var(--ok-dot); }
  .led.down { background: var(--led-down); }
  .theme { display: inline-flex; align-items: center; gap: 6px; }
  .theme select { height: 24px; background: var(--top-2); border: 1px solid var(--top-line); color: var(--top-text); font: inherit; font-size: 12px; color-scheme: dark; }
  .out { background: transparent; border: 1px solid var(--top-line); color: var(--top-text-3); font: inherit; font-size: 12px; height: 24px; padding: 0 8px; cursor: pointer; }
  .out:hover { background: var(--top-2); color: var(--top-text); }

  .body { flex: 1; display: flex; align-items: stretch; min-height: 0; }
  .tree { flex: 0 0 236px; background: var(--side); border-right: 1px solid var(--line); padding: 6px 0 12px; font-size: 13px; }
  .group { padding: 10px 12px 4px; font-size: 11.5px; font-weight: 600; color: var(--text-3); }
  .item { display: flex; align-items: center; gap: 7px; height: 27px; padding: 0 12px; color: var(--text); }
  .item.indent { padding-left: 30px; }
  .item:hover { background: var(--accent-soft); text-decoration: none; color: var(--text); }
  .item.static:hover { background: none; }
  .item[aria-current='page'] { background: var(--select); box-shadow: inset 3px 0 0 var(--accent); font-weight: 600; }
  .label { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .meta { font-size: 11.5px; color: var(--text-3); font-weight: 400; }

  main { flex: 1; min-width: 0; display: flex; flex-direction: column; }
  .pad { padding: 12px 16px; }
  .nf { margin: 0; padding: 12px; }

  .status { display: flex; gap: 18px; align-items: center; min-height: 24px; padding: 0 12px; background: var(--panel-head); border-top: 1px solid var(--line); font-size: 11.5px; color: var(--text-3); }
  .push { margin-left: auto; }
</style>
