<script lang="ts">
  import { onDestroy, onMount } from 'svelte';
  import { logout } from './lib/api/client';
  import { live, STATE_LABEL } from './lib/live.svelte';
  import { router } from './lib/router.svelte';
  import Logo from './lib/ui/Logo.svelte';
  import StateDot from './lib/ui/StateDot.svelte';
  import Pending from './lib/ui/Pending.svelte';
  import HostPage from './pages/HostPage.svelte';
  import VmPage from './pages/VmPage.svelte';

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
  const system: Item[] = [{ label: '关于', href: '/system' }];

  function current(href: string): boolean {
    return href === '/' ? section === '' || section === 'host' : router.path === href || router.path.startsWith(`${href}/`);
  }

  const time = $derived(live.updated?.toLocaleTimeString('zh-CN', { hour12: false }) ?? '—');
</script>

<div class="app">
  <header class="top">
    <a class="brand" href="/"><Logo /><span class="name">Kiln</span><span class="sub">虚拟机管理</span></a>
    <div class="right">
      <span class="link">
        <span class="led" class:up={live.link === 'up'} class:down={live.link === 'down'}></span>
        {live.link === 'up' ? 'kilnd 已连接' : live.link === 'down' ? 'kilnd 连接中断' : '正在连接 kilnd'}
      </span>
      {#if live.peer}<span>uid {live.peer.uid}</span>{/if}
      <button class="out" type="button" onclick={signOut}>退出登录</button>
    </div>
  </header>

  <div class="body">
    <nav class="tree" aria-label="对象树">
      <div class="group">清单</div>
      <a class="item" href="/" aria-current={current('/') ? 'page' : undefined}>
        <span class="icon host" aria-hidden="true"></span><span class="label">宿主机</span>
      </a>
      <div class="item static"><span class="icon folder" aria-hidden="true"></span><span class="label">虚拟机</span><span class="meta m">{live.vms.length}</span></div>
      {#each live.vms as vm (vm.name)}
        <a class="item indent" href={`/vms/${encodeURIComponent(vm.name)}`} aria-current={vmName === vm.name ? 'page' : undefined}
          title={vm.valid ? STATE_LABEL[vm.state ?? 'stopped'] : '配置有错误'}>
          <StateDot state={vm.state} valid={vm.valid} />
          <span class="label">{vm.name}</span>
          <span class="meta">{vm.valid ? (vm.state && vm.state !== 'stopped' ? STATE_LABEL[vm.state] : '') : '配置错误'}</span>
        </a>
      {/each}

      <div class="group">硬件</div>
      {#each hardware as i (i.href)}
        <a class="item" href={i.href} aria-current={current(i.href) ? 'page' : undefined}><span class="icon dev" aria-hidden="true"></span><span class="label">{i.label}</span></a>
      {/each}

      <div class="group">系统</div>
      {#each system as i (i.href)}
        <a class="item" href={i.href} aria-current={current(i.href) ? 'page' : undefined}><span class="icon sys" aria-hidden="true"></span><span class="label">{i.label}</span></a>
      {/each}
    </nav>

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
        <Pending what="新建虚拟机" step={5} />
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
  .right { margin-left: auto; display: flex; align-items: center; gap: 16px; font-size: 12.5px; color: #c3ccd6; }
  .link { display: flex; align-items: center; gap: 6px; }
  .led { width: 8px; height: 8px; border-radius: 50%; background: var(--top-text-2); }
  .led.up { background: var(--ok-dot); }
  .led.down { background: #e5534b; }
  .out { background: transparent; border: 1px solid var(--top-line); color: #c3ccd6; font: inherit; font-size: 12px; height: 24px; padding: 0 8px; cursor: pointer; }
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
  .icon { width: 10px; height: 10px; flex-shrink: 0; border: 1px solid var(--text-3); }
  .icon.host { background: var(--text-3); }
  .icon.folder { border-style: solid; border-width: 2px 1px 1px; }
  .icon.dev { border-radius: 0; background: linear-gradient(var(--text-3), var(--text-3)) center / 4px 4px no-repeat; }
  .icon.sys { border-radius: 50%; }

  main { flex: 1; min-width: 0; display: flex; flex-direction: column; }
  .pad { padding: 12px 16px; }
  .nf { margin: 0; padding: 12px; }

  .status { display: flex; gap: 18px; align-items: center; min-height: 24px; padding: 0 12px; background: var(--panel-head); border-top: 1px solid var(--line); font-size: 11.5px; color: var(--text-3); }
  .push { margin-left: auto; }
</style>
