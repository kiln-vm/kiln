<!--
  The frame of every config page of a VM: the save bar (shared by all of
  them, since they edit one draft), errors, and the review before saving.
-->
<script lang="ts">
  import type { Snippet } from 'svelte';
  import { Button, InlineNotification } from 'carbon-components-svelte';
  import type { VmDocument } from '../../lib/api/types';
  import type { VmDraft } from '../../lib/vmDraft.svelte';
  import Review from './config/Review.svelte';

  let { draft, running, title, note, onsaved, children }: {
    draft: VmDraft;
    running: boolean;
    title: string;
    /** One line under the title: what this page sets, when it takes effect. */
    note?: string;
    onsaved: (doc: VmDocument) => void;
    children: Snippet;
  } = $props();

  async function save() {
    const d = await draft.save(running);
    if (d) onsaved(d);
  }
  async function reload() {
    const d = await draft.reload();
    if (d) onsaved(d);
  }
</script>

<div class="bar" class:dirty={draft.dirty}>
  <div class="head">
    <h2>{title}</h2>
    {#if note}<p>{note}</p>{/if}
  </div>
  <span class="state">
    {#if draft.reviewing}保存前检查{:else if draft.dirty}有没保存的改动（这台虚拟机的所有配置页一起保存）{:else}{draft.notice || '和保存的一样'}{/if}
  </span>
  {#if !draft.reviewing}
    <Button kind="secondary" size="small" disabled={!draft.dirty || draft.busy} on:click={() => draft.revert()}>撤销改动</Button>
    <Button size="small" disabled={!draft.dirty || draft.busy} on:click={() => { draft.error = ''; draft.reviewing = true; }}>检查并保存…</Button>
  {/if}
</div>

<div class="body">
  {#if draft.error}
    <InlineNotification lowContrast hideCloseButton kind="error" title={draft.conflict ? '没有保存' : '出错'} subtitle={draft.error} />
    {#if draft.conflict}<Button kind="tertiary" size="small" on:click={reload}>重新读取（丢掉我的改动）</Button>{/if}
  {/if}

  {#if !draft.base}
    <p class="wait">读取中…</p>
  {:else if draft.reviewing}
    <Review before={draft.base.text} after={draft.text} {running} saving={draft.saving} onsave={save} oncancel={() => (draft.reviewing = false)} />
  {:else}
    {#if draft.issues.length}
      <InlineNotification lowContrast hideCloseButton kind="warning" title="配置有错误" subtitle={draft.issues.map((i) => `${i.path ? `${i.path}：` : ''}${i.message}`).join('；')} />
    {/if}
    <div class="pages" class:busy={draft.busy}>{@render children()}</div>
  {/if}
</div>

<style>
  .bar { position: sticky; top: 0; z-index: 5; display: flex; align-items: center; gap: 8px; padding: 10px 16px; border-bottom: 1px solid var(--line); background: var(--panel); }
  .bar.dirty { box-shadow: inset 0 -2px 0 var(--warn); }
  .head { margin-right: auto; min-width: 0; }
  .head h2 { font-size: 15px; font-weight: 600; }
  .head p { margin: 2px 0 0; font-size: 12px; color: var(--text-3); }
  .state { font-size: 12.5px; color: var(--text-3); }
  .dirty .state { color: var(--warn); }
  .body { padding: 16px; display: flex; flex-direction: column; gap: 16px; max-width: 1100px; }
  .wait { margin: 0; color: var(--text-3); }
  .pages { display: flex; flex-direction: column; gap: 16px; }
  .busy { pointer-events: none; }
</style>
