<!-- What the sampler thinks looks wrong; or that nothing does. -->
<script lang="ts">
  import type { StatsHint } from '../api/types';
  let { hints, ready, calm }: { hints: StatsHint[]; ready: boolean; calm: string } = $props();
</script>

{#if hints.length}
  <ul class="hints">
    {#each hints as h (h.code)}
      <li class:warn={h.level !== 'info'}><span class="mark" aria-hidden="true">{h.level === 'info' ? 'i' : '!'}</span><span class="sr">{h.level === 'info' ? '提示：' : '警告：'}</span>{h.message}</li>
    {/each}
  </ul>
{:else if ready}
  <p class="calm"><span class="ok" aria-hidden="true">✓</span>{calm}</p>
{:else}
  <p class="calm muted">数据还不够 10 秒，稍等再看提示。</p>
{/if}

<style>
  .hints { list-style: none; margin: 0; padding: 0; }
  li { display: flex; gap: 8px; align-items: flex-start; padding: 7px 12px; border-bottom: 1px solid var(--line-faint); font-size: 12.5px; line-height: 1.55; }
  li:last-child { border-bottom: 0; }
  .mark { flex-shrink: 0; width: 16px; height: 16px; margin-top: 1px; display: grid; place-items: center; font-size: 11px; font-weight: 700; color: var(--on-fill); background: var(--accent); }
  li.warn .mark { background: var(--warn-mark); }
  .sr { position: absolute; width: 1px; height: 1px; overflow: hidden; clip: rect(0 0 0 0); }
  .calm { margin: 0; padding: 8px 12px; font-size: 12.5px; }
  .ok { color: var(--ok); font-weight: 700; margin-right: 6px; }
</style>
