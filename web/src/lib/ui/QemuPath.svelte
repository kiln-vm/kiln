<!--
  A QEMU path field. While typing it asks kilnd (`GET /v1/qemu`) whether the
  path runs as QEMU and shows the version or the problem; empty means the
  default, which it names.
-->
<script lang="ts">
  import { TextInput } from 'carbon-components-svelte';
  import { call } from '../api/client';
  import type { QemuCheck } from '../api/types';

  let { id, value, fallback, fallbackNote, labelText = 'QEMU 程序', onchange }: {
    id: string;
    /** The written path; '' when none is written. */
    value: string;
    /** What an empty field means: the path used instead. */
    fallback: string;
    /** Where the fallback comes from, e.g. 「设置」里的. */
    fallbackNote: string;
    labelText?: string;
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

  const known = $derived(check && check.binary === shown ? check : null);
  const helper = $derived(
    [!draft.trim() ? `留空：用${fallbackNote} ${fallback}` : '', known?.version ? `✓ ${known.version}` : ''].filter(Boolean).join('　'),
  );

  function commit() {
    const v = draft.trim();
    if (v !== value) onchange(v);
  }
</script>

<div class="qp">
  <TextInput {id} {labelText} placeholder={fallback} bind:value={draft} helperText={helper}
    invalid={!!known && !known.version} invalidText={known?.problem ?? ''}
    on:change={commit} on:keydown={(e) => { if (e.key === 'Enter') { e.preventDefault(); commit(); } }} />
</div>

<style>
  .qp { max-width: 640px; }
  .qp :global(input) { font-family: var(--mono); }
</style>
