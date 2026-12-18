<!-- How much history the monitoring charts show. -->
<script lang="ts">
  let { minutes = $bindable() }: { minutes: number } = $props();
</script>

<div class="seg" role="radiogroup" aria-label="时间范围">
  {#each [2, 5, 10] as m (m)}
    <button type="button" role="radio" aria-checked={minutes === m} class:on={minutes === m} onclick={() => (minutes = m)}>{m} 分钟</button>
  {/each}
</div>

<style>
  .seg { display: inline-flex; border: 1px solid var(--button-line); width: max-content; }
  .seg button { height: 24px; padding: 0 12px; border: 0; border-right: 1px solid var(--button-line); background: var(--panel); color: var(--text); font: inherit; font-size: 12px; cursor: pointer; }
  .seg button:last-child { border-right: 0; }
  .seg button.on { background: var(--select); font-weight: 600; }
</style>
