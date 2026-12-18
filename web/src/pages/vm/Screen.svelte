<!--
  The VM's remote screen through noVNC. Watching only, unless the VM's
  configuration allows keyboard and mouse and the user takes over; kilnd
  drops input either way when it is not allowed.
-->
<script lang="ts">
  import RFB from '@novnc/novnc';
  import type { VmSpec } from '../../lib/api/types';

  let { name, running, spec }: { name: string; running: boolean; spec: VmSpec | null } = $props();

  type Link = 'idle' | 'connecting' | 'up' | 'down';
  let screen = $state<HTMLDivElement>();
  let link = $state<Link>('idle');
  let why = $state('');
  let control = $state(false);
  let fit = $state(true);
  let title = $state('');
  let rfb: RFB | null = null;

  const hasDisplay = $derived((spec?.display?.type ?? 'vnc') !== 'none');
  const inputAllowed = $derived(spec?.display?.input ?? false);

  function connect() {
    rfb?.disconnect();
    rfb = null;
    if (!screen || !running || !hasDisplay) return;
    const scheme = location.protocol === 'https:' ? 'wss' : 'ws';
    const url = `${scheme}://${location.host}/api/v1/vms/${encodeURIComponent(name)}/vnc${control ? '?control=true' : ''}`;
    link = 'connecting';
    why = '';
    const r = new RFB(screen, url, { shared: true, wsProtocols: ['binary'] });
    r.viewOnly = !control;
    r.scaleViewport = fit;
    r.focusOnClick = control;
    r.background = getComputedStyle(document.documentElement).getPropertyValue('--screen-bg').trim() || '#1e2731';
    r.addEventListener('connect', () => { if (rfb === r) link = 'up'; });
    r.addEventListener('disconnect', (e) => {
      if (rfb !== r) return;
      link = 'down';
      const clean = (e as CustomEvent<{ clean: boolean }>).detail?.clean;
      why = clean ? '连接已结束（虚拟机可能停了）。' : '连不上或连接断了：虚拟机可能没在运行，或者 kilnd 拒绝了（比如没有允许键鼠输入）。';
    });
    r.addEventListener('desktopname', (e) => { title = (e as CustomEvent<{ name: string }>).detail.name; });
    rfb = r;
  }

  // (Re)connect when the VM starts or the control mode changes.
  $effect(() => {
    void running; void control; void hasDisplay; void screen;
    connect();
    return () => { rfb?.disconnect(); rfb = null; };
  });
  $effect(() => { if (rfb) rfb.scaleViewport = fit; });

  function takeOver() {
    if (confirm(`接管 ${name} 的键盘和鼠标？\n之后在画面里的按键和点击都会发给客户机。`)) control = true;
  }
  function full() { void screen?.requestFullscreen(); }
</script>

<div class="pad">
  {#if !hasDisplay}
    <section class="panel"><h2>画面</h2>
      <p class="note">这台虚拟机没有虚拟显示（配置里 <span class="m">display.type = "none"</span>）：没有虚拟显卡，也没有 VNC，画面在直通的显卡上，接显示器看。要在网页上看，在「配置 → 画面」里改成 VNC，下次启动生效。</p>
    </section>
  {:else if !running}
    <section class="panel"><h2>画面</h2><p class="note">虚拟机没在运行。启动后这里显示画面。</p></section>
  {:else}
    <div class="bar">
      <span class="state" class:up={link === 'up'} class:down={link === 'down'}>
        {link === 'up' ? (control ? '已接管键鼠' : '只看画面') : link === 'connecting' ? '连接中…' : link === 'down' ? '已断开' : ''}
      </span>
      {#if title}<span class="muted m">{title}</span>{/if}
      <span class="push"></span>
      <label class="check"><input type="checkbox" bind:checked={fit} />适应窗口</label>
      <button class="btn" type="button" onclick={full}>全屏</button>
      {#if link === 'down'}<button class="btn" type="button" onclick={connect}>重新连接</button>{/if}
      {#if inputAllowed}
        {#if control}
          <button class="btn" type="button" onclick={() => (control = false)}>交还（只看）</button>
        {:else}
          <button class="btn danger" type="button" onclick={takeOver}>接管键鼠…</button>
        {/if}
      {/if}
    </div>
    {#if why}<p class="why">{why}</p>{/if}
    <div class="screen" class:control bind:this={screen} aria-label={`${name} 的画面`}></div>
    <p class="hint muted">
      {#if inputAllowed}
        默认只看画面；点「接管键鼠」后，画面里的按键和点击会发给客户机，接管和结束都记在事件里。
      {:else}
        只看画面：网页不发送任何按键和鼠标，kilnd 也会丢掉。要接管键鼠，在「配置 → 画面」里勾「允许网页接管键鼠」。
      {/if}
    </p>
  {/if}
</div>

<style>
  .pad { padding: 12px 16px 16px; display: flex; flex-direction: column; gap: 8px; }
  .note { margin: 0; padding: 10px 12px; font-size: 12.5px; line-height: 1.6; }
  .bar { display: flex; gap: 8px; align-items: center; font-size: 12.5px; }
  .push { flex: 1; }
  .state { font-weight: 600; }
  .state.up { color: var(--ok); }
  .state.down { color: var(--bad); }
  .check { display: inline-flex; gap: 5px; align-items: center; }
  .why { margin: 0; font-size: 12.5px; color: var(--bad); }
  .screen { height: calc(100vh - 230px); min-height: 360px; background: var(--screen-bg); border: 1px solid var(--line); overflow: hidden; }
  .screen.control { outline: 2px solid var(--bad); outline-offset: -2px; }
  .screen:fullscreen { height: 100vh; border: 0; }
  .hint { margin: 0; font-size: 12px; }
</style>
