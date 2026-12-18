<!--
  A QEMU path field. While typing it asks kilnd (`GET /v1/qemu`) whether the
  path runs as QEMU and shows the version or the problem; empty means the
  default, which it names.
-->
<script lang="ts">
  import { call } from '../api/client';
  import type { QemuCheck } from '../api/types';

  let { id, value, fallback, fallbackNote, onchange }: {
    id: string;
    /** The written path; '' when none is written. */
    value: string;
    /** What an empty field means: the path used instead. */
    fallback: string;
    /** Where the fallback comes from, e.g. 「设置」里的. */
    fallbackNote: string;
    onchange: (path: string) => void;
  } = $props();

  let draft = $state('');
  $effect.pre(() => { draft = value; });
  let check = $state<QemuCheck | null>(null);
  let timer: ReturnType<typeof setTimeout> | undefined;
  let asked = 0;

  const shown = $derived(draft.trim() || fallback);
  $effect(() => {
    const path = shown;
    clearTimeout(timer);
    if (!path) { check = null; return; }
    const n = ++asked;
    timer = setTimeout(() => {
      call('check_qemu', { query: { binary: path } }).then(
        (c) => { if (n === asked) check = c; },
        () => { if (n === asked) check = null; },
      );
    }, 300);
    return () => clearTimeout(timer);
  });

  function commit() {
    const v = draft.trim();
    if (v !== value) onchange(v);
  }
</script>

<div>
  <input {id} class="input m path" placeholder={fallback} bind:value={draft} onchange={commit}
    onkeydown={(e) => { if (e.key === 'Enter') { e.preventDefault(); commit(); } }} />
  <span class="note">
    {#if !draft.trim()}<span class="muted">留空：用{fallbackNote} <span class="m">{fallback}</span>。</span>{/if}
    {#if check && check.binary === shown}
      {#if check.version}<span class="good">✓ {check.version}</span>{:else}<span class="bad">✗ {check.problem}</span>{/if}
    {/if}
  </span>
</div>

<style>
  .path { width: 100%; max-width: 640px; }
  .note { display: flex; gap: 10px; flex-wrap: wrap; margin-top: 3px; font-size: 12px; }
  .good { color: var(--ok); }
  .bad { color: var(--bad); }
</style>
