<!--
  系统 → 设置: host.toml, the settings shared by every VM. A form for the
  common fields, the raw TOML for everything; the change is shown before it
  is stored.
-->
<script lang="ts">
  import { ApiError, call } from '../lib/api/client';
  import type { HostConfig, HostConfigDocument, Issue, TextEdit } from '../lib/api/types';
  import DiffView from '../lib/ui/DiffView.svelte';
  import PageHead from '../lib/ui/PageHead.svelte';
  import QemuPath from '../lib/ui/QemuPath.svelte';
  import { router } from '../lib/router.svelte';

  let doc = $state<HostConfigDocument | null>(null);
  let text = $state('');
  let config = $state<HostConfig | null>(null);
  let issues = $state<Issue[]>([]);
  let mode = $state<'form' | 'toml'>('form');
  let reviewing = $state(false);
  let busy = $state(false);
  let error = $state('');
  let stale = $state(false);
  let saved = $state(false);

  const base = $derived(doc ? doc.text : '');
  const dirty = $derived(!!doc && text !== base);

  function take(d: HostConfigDocument) {
    doc = d;
    text = d.text;
    config = d.config ?? null;
    issues = d.issues ?? [];
    stale = false;
  }
  async function load() {
    error = '';
    try { take(await call('get_host_config')); } catch (e) { error = message(e); }
  }
  void load();

  const message = (e: unknown) =>
    e instanceof ApiError && e.issues.length
      ? e.issues.map((i) => `${i.path ? `${i.path}：` : ''}${i.message}`).join('；')
      : String(e instanceof Error ? e.message : e);

  async function edit(edits: TextEdit[]) {
    busy = true;
    error = '';
    saved = false;
    try {
      const r = await call('edit_host_config', { body: { text, edits } });
      text = r.text;
      config = r.config ?? null;
      issues = r.issues ?? [];
    } catch (e) { error = message(e); } finally { busy = false; }
  }
  const set = (path: string[], value: unknown) => edit([{ path, value: value === '' ? null : value }]);

  async function toForm() {
    await edit([]);
    if (!error) mode = 'form';
  }

  async function save() {
    if (!doc) return;
    busy = true;
    error = '';
    try {
      take(await call('put_host_config', { query: { revision: doc.revision }, body: text }));
      reviewing = false;
      saved = true;
    } catch (e) {
      error = message(e);
      stale = e instanceof ApiError && e.code === 'config_changed';
    } finally { busy = false; }
  }

  // Leaving with unsaved changes asks first.
  $effect(() => {
    if (!dirty) return;
    router.guard = () => confirm('设置还没保存，离开会丢掉改动。');
    const warn = (e: BeforeUnloadEvent) => e.preventDefault();
    addEventListener('beforeunload', warn);
    return () => { router.guard = null; removeEventListener('beforeunload', warn); };
  });

  const reserved = $derived(config?.cpu?.reserved ?? 'auto');
  let reservedList = $state<string | null>(null);
  const reservedKind = $derived(reservedList !== null || reserved !== 'auto' ? 'list' : 'auto');
</script>

<PageHead title="设置" sub="系统 · host.toml" tabs={[]} />

<div class="body">
  {#if error}
    <div class="banner" role="alert"><strong>{stale ? '没有保存' : '出错了'}</strong>{error}
      {#if stale}<button class="btn" type="button" onclick={load}>重新读取（丢掉我的改动）</button>{/if}
    </div>
  {/if}

  {#if doc}
    <div class="bar">
      <div class="seg" role="radiogroup" aria-label="编辑方式">
        <button type="button" role="radio" aria-checked={mode === 'form'} class:on={mode === 'form'} onclick={toForm}>表单</button>
        <button type="button" role="radio" aria-checked={mode === 'toml'} class:on={mode === 'toml'} onclick={() => (mode = 'toml')}>TOML 原文</button>
      </div>
      <span class="muted state">{saved ? '已保存，之后生成的启动计划按新设置' : dirty ? '有改动没保存' : doc.exists ? '和保存的一样' : 'host.toml 还不存在，现在都是默认值'}</span>
      <button class="btn" type="button" disabled={!dirty || busy} onclick={() => { text = base; void edit([]); reviewing = false; }}>撤销改动</button>
      <button class="btn primary" type="button" disabled={!dirty || busy || issues.length > 0} onclick={() => (reviewing = true)}>检查并保存…</button>
    </div>

    {#if issues.length}
      <div class="banner" role="alert"><strong>写法有问题</strong>{issues.map((i) => `${i.path ? `${i.path}：` : ''}${i.message}`).join('；')}</div>
    {/if}

    {#if reviewing}
      <section class="panel">
        <h2>要保存的改动</h2>
        <DiffView before={base} after={text} />
        <p class="hint muted">正在运行的虚拟机不受影响；之后启动或调整时生成的计划按新设置。</p>
        <div class="actions">
          <button class="btn" type="button" onclick={() => (reviewing = false)}>返回修改</button>
          <button class="btn primary" type="button" disabled={busy} onclick={save}>保存</button>
        </div>
      </section>
    {:else if mode === 'toml'}
      <textarea class="toml m" spellcheck="false" aria-label="TOML 原文" bind:value={text}></textarea>
      <p class="hint muted">注释和排版保存时原样保留。切回表单时会先检查写法。</p>
    {:else if config}
      <section class="panel">
        <h2>QEMU</h2>
        <div class="form">
          <label for="s-qemu">默认 QEMU 程序</label>
          <QemuPath id="s-qemu" value={config.qemu?.binary ?? ''} fallback={doc.kilnd_qemu} fallbackNote="kilnd 启动参数 --qemu 给的"
            onchange={(v) => set(['qemu', 'binary'], v)} />
          <span></span>
          <span class="muted">所有虚拟机默认用它；某台虚拟机在自己的「配置 → QEMU」里写了路径时，那台用自己的。</span>
        </div>
      </section>

      <section class="panel">
        <h2>CPU</h2>
        <div class="form">
          <span class="lbl">宿主机保留的核</span>
          <div class="row">
            <div class="seg" role="radiogroup" aria-label="宿主机保留的核">
              <button type="button" role="radio" aria-checked={reservedKind === 'auto'} class:on={reservedKind === 'auto'}
                onclick={() => { reservedList = null; void set(['cpu', 'reserved'], null); }}>自动</button>
              <button type="button" role="radio" aria-checked={reservedKind === 'list'} class:on={reservedKind === 'list'}
                onclick={() => (reservedList = reserved === 'auto' ? '' : reserved)}>指定</button>
            </div>
            {#if reservedKind === 'list'}
              <input class="input m short" aria-label="保留的 CPU 列表" placeholder="如 0-1,16-17" value={reservedList ?? reserved}
                onchange={(e) => { const v = e.currentTarget.value.trim(); if (v) { reservedList = null; void set(['cpu', 'reserved'], v); } }} />
            {/if}
          </div>
          <span></span>
          <span class="muted">这些核不给虚拟机的 vCPU，独占模式虚拟机的 QEMU 线程跑在这里。自动：每个 L3 缓存组留编号最小的一个物理核。</span>
        </div>
      </section>

      <section class="panel">
        <h2>关机</h2>
        <div class="form">
          <label for="s-timeout">等客户机关机</label>
          <div class="row">
            <input id="s-timeout" class="input m tiny" value={config.shutdown?.timeout ?? '2m'}
              onchange={(e) => set(['shutdown', 'timeout'], e.currentTarget.value.trim() === '2m' ? null : e.currentTarget.value.trim())} />
            <span class="muted">宿主机关机时，先请客户机自己关机，等这么久还没关就强制停止。写成 90s 或 2m，最长 9m。</span>
          </div>
        </div>
      </section>
    {/if}
  {/if}
</div>

<style>
  .body { padding: 12px 16px 16px; display: flex; flex-direction: column; gap: 12px; max-width: 1200px; }
  .bar { display: flex; gap: 8px; align-items: center; }
  .bar .state { margin-right: auto; margin-left: 6px; font-size: 12px; }
  .form { padding: 10px 12px 14px; display: grid; grid-template-columns: 130px 1fr; gap: 10px 12px; align-items: center; font-size: 12.5px; }
  .form > label, .lbl { color: var(--text-3); }
  .form > .muted { font-size: 12px; margin-top: -4px; }
  .row { display: flex; gap: 8px; align-items: center; flex-wrap: wrap; }
  .row .muted { font-size: 12px; }
  .short { width: 220px; }
  .tiny { width: 90px; }
  .seg { display: inline-flex; border: 1px solid var(--button-line); width: max-content; }
  .seg button { height: 26px; padding: 0 16px; border: 0; border-right: 1px solid var(--button-line); background: var(--panel); color: var(--text); font: inherit; font-size: 12.5px; cursor: pointer; }
  .seg button:last-child { border-right: 0; }
  .seg button.on { background: var(--select); font-weight: 600; }
  .toml { width: 100%; min-height: 360px; padding: 10px 12px; border: 1px solid var(--line); font-size: 12.5px; line-height: 1.55; resize: vertical; }
  .actions { display: flex; gap: 8px; justify-content: flex-end; padding: 10px 12px; border-top: 1px solid var(--line-soft); }
  .hint { margin: 0; padding: 8px 12px 0; font-size: 12px; }
  .banner .btn { margin-left: auto; }
</style>
