<!--
  Editing a VM's configuration: a form for the common settings, the TOML
  text for everything, the history of earlier versions. Every save is
  reviewed first: the change to the file and the plan it gives.
-->
<script lang="ts">
  import { ApiError, call } from '../../lib/api/client';
  import type { HostInfo, Issue, TextEdit, VmDocument, VmSpec } from '../../lib/api/types';
  import { live } from '../../lib/live.svelte';
  import { router } from '../../lib/router.svelte';
  import Form from './config/Form.svelte';
  import History from './config/History.svelte';
  import Review from './config/Review.svelte';

  let { name, doc, host, running, onsaved }: {
    name: string;
    doc: VmDocument | null;
    host: HostInfo | null;
    running: boolean;
    onsaved: (doc: VmDocument) => void;
  } = $props();

  type Mode = 'form' | 'toml' | 'history';
  let mode = $state<Mode>('form');
  let base = $state<VmDocument | null>(null);
  let text = $state('');
  let spec = $state<VmSpec | null>(null);
  let issues = $state<Issue[]>([]);
  let busy = $state(false);
  let reviewing = $state(false);
  let saving = $state(false);
  let error = $state('');
  let conflict = $state(false);
  let notice = $state('');

  const dirty = $derived(base !== null && text !== base.text);

  // Take the stored document whenever it changes and nothing is being edited.
  $effect(() => {
    if (!doc || (base && dirty)) return;
    if (base && base.revision === doc.revision && base.text === doc.text) return;
    base = doc;
    text = doc.text;
    spec = doc.spec ?? null;
    issues = doc.issues ?? [];
  });

  // Unsaved changes: ask before leaving.
  $effect(() => {
    if (!dirty) return;
    router.guard = () => confirm('配置有没保存的改动，离开这一页会丢掉这些改动。离开吗？');
    const unload = (e: BeforeUnloadEvent) => e.preventDefault();
    addEventListener('beforeunload', unload);
    return () => {
      router.guard = null;
      removeEventListener('beforeunload', unload);
    };
  });

  async function edit(edits: TextEdit[]) {
    busy = true;
    error = '';
    notice = '';
    try {
      const r = await call('edit_text', { body: { text, edits } });
      text = r.text;
      if (r.spec) spec = r.spec;
      issues = r.issues ?? [];
    } catch (e) {
      error = e instanceof ApiError && e.issues.length ? e.issues.map((i) => `${i.path ? `${i.path}：` : ''}${i.message}`).join('；') : String(e instanceof Error ? e.message : e);
    } finally {
      busy = false;
    }
  }

  async function switchTo(next: Mode) {
    if (next === mode) return;
    if (mode === 'toml' && next === 'form') {
      // Parse what was typed before showing it as a form.
      await edit([]);
      if (error) return;
    }
    mode = next;
  }

  function revert() {
    if (!base) return;
    text = base.text;
    spec = base.spec ?? null;
    issues = base.issues ?? [];
    error = '';
    conflict = false;
  }

  async function reload() {
    try {
      const d = await call('get_vm', { path: { name } });
      base = null;
      onsaved(d);
      base = d;
      text = d.text;
      spec = d.spec ?? null;
      issues = d.issues ?? [];
      error = '';
      conflict = false;
      reviewing = false;
    } catch (e) {
      error = e instanceof Error ? e.message : String(e);
    }
  }

  async function save() {
    if (!base) return;
    saving = true;
    error = '';
    conflict = false;
    try {
      const d = await call('put_vm', { path: { name }, query: { revision: base.revision }, body: text });
      base = d;
      text = d.text;
      spec = d.spec ?? null;
      issues = d.issues ?? [];
      reviewing = false;
      notice = running ? '已保存。虚拟机正在运行，下次启动时生效。' : '已保存。';
      onsaved(d);
    } catch (e) {
      reviewing = false;
      if (e instanceof ApiError && e.code === 'config_changed') conflict = true;
      error = e instanceof ApiError && e.issues.length ? e.issues.map((i) => `${i.path ? `${i.path}：` : ''}${i.message}`).join('；') : String(e instanceof Error ? e.message : e);
    } finally {
      saving = false;
    }
  }

  function restore(old: string) {
    text = old;
    mode = 'toml';
    reviewing = true;
  }

  let deleting = $state(false);
  async function remove() {
    if (!confirm(`删除虚拟机 ${name}？\n\n配置文件会移进历史，可以找回；磁盘镜像、UEFI 变量和 TPM 状态不会删除。`)) return;
    deleting = true;
    try {
      await call('delete_vm', { path: { name } });
      router.guard = null;
      await live.refresh();
      router.go('/');
    } catch (e) {
      error = e instanceof Error ? e.message : String(e);
    } finally {
      deleting = false;
    }
  }
</script>

<div class="bar">
  <div class="seg" role="tablist" aria-label="编辑方式">
    <button type="button" role="tab" aria-selected={mode === 'form'} class:on={mode === 'form'} disabled={reviewing} onclick={() => switchTo('form')}>表单</button>
    <button type="button" role="tab" aria-selected={mode === 'toml'} class:on={mode === 'toml'} disabled={reviewing} onclick={() => switchTo('toml')}>TOML 原文</button>
    <button type="button" role="tab" aria-selected={mode === 'history'} class:on={mode === 'history'} disabled={reviewing || dirty} title={dirty ? '先保存或撤销改动' : undefined} onclick={() => switchTo('history')}>历史</button>
  </div>
  <span class="state" class:dirty>{reviewing ? '保存前检查' : dirty ? '有没保存的改动' : notice || '和保存的一样'}</span>
  {#if mode !== 'history' && !reviewing}
    <button class="btn" type="button" disabled={!dirty || busy} onclick={revert}>撤销改动</button>
    <button class="btn primary" type="button" disabled={!dirty || busy} onclick={() => { error = ''; reviewing = true; }}>检查并保存…</button>
  {/if}
</div>

<div class="body">
  {#if error}
    <div class="banner" role="alert">
      <strong>{conflict ? '没有保存' : '出错'}</strong><span>{error}</span>
      {#if conflict}<button class="btn small" type="button" onclick={reload}>重新读取（丢掉我的改动）</button>{/if}
    </div>
  {/if}

  {#if !base}
    <p class="wait">读取中…</p>
  {:else if reviewing}
    <Review before={base.text} after={text} {running} {saving} onsave={save} oncancel={() => (reviewing = false)} />
  {:else if mode === 'history'}
    <History {name} current={base.text} onrestore={restore} />
  {:else}
    {#if issues.length}
      <div class="issues" role="status">
        <strong>配置有错误</strong>{mode === 'form' && spec ? '（表单显示的是最后一次没有错误时的内容）' : ''}
        <ul>{#each issues as i, k (k)}<li>{#if i.path}<span class="m">{i.path}</span>：{/if}{i.message}</li>{/each}</ul>
      </div>
    {/if}
    {#if mode === 'toml'}
      <textarea class="toml m" spellcheck="false" aria-label="TOML 原文" bind:value={text}></textarea>
      <p class="hint muted">注释和排版保存时原样保留。切回表单时会先检查写法。</p>
    {:else if spec}
      <Form {spec} {host} {busy} onedit={edit} />
    {:else}
      <p class="wait">配置有错误，表单打不开。请在「TOML 原文」里改好。</p>
    {/if}

    {#if mode === 'form' && !running}
      <section class="panel danger" aria-labelledby="c-del">
        <h2 id="c-del">删除虚拟机</h2>
        <div class="del">
          <span class="muted">配置文件移进历史，可以找回；磁盘镜像、UEFI 变量和 TPM 状态不删。</span>
          <button class="btn danger" type="button" disabled={deleting || dirty} onclick={remove}>删除 {name}</button>
        </div>
      </section>
    {/if}
  {/if}
</div>

<style>
  .bar { display: flex; align-items: center; gap: 8px; padding: 10px 16px; border-bottom: 1px solid var(--line-soft); background: var(--panel); }
  .seg { display: inline-flex; border: 1px solid var(--button-line); }
  .seg button { height: 26px; padding: 0 14px; border: 0; border-right: 1px solid var(--button-line); background: var(--panel); color: var(--text); font: inherit; font-size: 12.5px; cursor: pointer; }
  .seg button:last-child { border-right: 0; }
  .seg button.on { background: var(--select); font-weight: 600; }
  .seg button:disabled { color: var(--text-4); cursor: default; }
  .state { margin-right: auto; margin-left: 8px; font-size: 12.5px; color: var(--text-3); }
  .state.dirty { color: var(--warn); }
  .body { padding: 12px 16px 16px; display: flex; flex-direction: column; gap: 12px; }
  .wait { margin: 0; color: var(--text-3); }
  .banner { align-items: center; }
  .small { height: 24px; padding: 0 10px; font-size: 12px; margin-left: auto; }
  .issues { padding: 8px 12px; border: 1px solid var(--warn-line); background: var(--warn-soft); font-size: 12.5px; }
  .issues strong { color: var(--warn); }
  .issues ul { margin: 4px 0 0; padding-left: 18px; }
  .toml { width: 100%; min-height: 560px; resize: vertical; padding: 10px 12px; border: 1px solid var(--line); background: var(--field); color: var(--text); font-size: 12.5px; line-height: 1.6; tab-size: 4; }
  .toml:focus { outline: 2px solid var(--accent-soft); border-color: var(--accent); }
  .hint { margin: -6px 0 0; font-size: 12px; }
  .danger { border-color: var(--bad-line); }
  .del { display: flex; align-items: center; gap: 12px; padding: 10px 12px; font-size: 12.5px; }
  .del .btn { margin-left: auto; }
</style>
