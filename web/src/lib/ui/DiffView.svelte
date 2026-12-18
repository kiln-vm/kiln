<!-- Line diff of two texts, unchanged runs folded. -->
<script lang="ts">
  import { changed, diffLines, hunks } from '../diff';

  let { before, after, context = 3, empty = '没有改动。' }: { before: string; after: string; context?: number; empty?: string } = $props();

  const lines = $derived(diffLines(before, after));
  const shown = $derived(hunks(lines, context));
  const count = $derived(changed(lines));
</script>

{#if shown.length === 0}
  <p class="none">{empty}</p>
{:else}
  <div class="sum m"><span class="add">+{count.added}</span> <span class="del">−{count.removed}</span></div>
  <table class="diff m">
    <tbody>
      {#each shown as l, i (i)}
        {#if l === null}
          <tr class="gap"><td colspan="4">⋯</td></tr>
        {:else}
          <tr class={l.kind}>
            <td class="n">{l.old ?? ''}</td>
            <td class="n">{l.new ?? ''}</td>
            <td class="s">{l.kind === 'add' ? '+' : l.kind === 'del' ? '−' : ''}</td>
            <td class="x">{l.text}</td>
          </tr>
        {/if}
      {/each}
    </tbody>
  </table>
{/if}

<style>
  .none { margin: 0; padding: 12px; color: var(--text-3); }
  .sum { padding: 6px 12px; font-size: 12px; border-bottom: 1px solid var(--line-faint); }
  .sum .add { color: var(--ok); }
  .sum .del { color: var(--bad); }
  .diff { width: 100%; border-collapse: collapse; font-size: 12px; line-height: 1.55; }
  .diff td { padding: 0 6px; vertical-align: top; }
  .n { width: 1%; color: var(--text-4); text-align: right; user-select: none; white-space: nowrap; }
  .s { width: 1%; user-select: none; }
  .x { white-space: pre-wrap; word-break: break-all; }
  tr.add { background: var(--add-bg); }
  tr.del { background: var(--del-bg); }
  tr.add .s { color: var(--ok); }
  tr.del .s { color: var(--bad); }
  tr.gap td { color: var(--text-4); background: var(--panel-head); text-align: center; }
</style>
