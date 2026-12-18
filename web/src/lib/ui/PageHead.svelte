<script lang="ts">
  import type { Snippet } from 'svelte';
  import Tabs, { type Tab } from './Tabs.svelte';

  let { title, sub, tabs, actions, meta }: { title: string; sub?: string; tabs?: Tab[]; actions?: Snippet; meta?: Snippet } = $props();
</script>

<div class="head">
  <div class="row">
    <h1>{title}</h1>
    {#if meta}{@render meta()}{/if}
    {#if sub}<span class="sub">{sub}</span>{/if}
    {#if actions}<div class="actions">{@render actions()}</div>{/if}
  </div>
  {#if tabs}<Tabs {tabs} />{/if}
</div>

<style>
  .head { background: var(--panel); border-bottom: 1px solid var(--line); padding: 10px 16px 0; display: flex; flex-direction: column; gap: 8px; }
  .row { display: flex; flex-wrap: wrap; align-items: center; gap: 10px; padding-bottom: 2px; }
  .head:not(:has(nav)) .row { padding-bottom: 10px; }
  h1 { font-size: 16px; font-weight: 600; }
  .sub { font-size: 12px; color: var(--text-3); }
  .actions { margin-left: auto; display: flex; flex-wrap: wrap; gap: 6px; }
</style>
