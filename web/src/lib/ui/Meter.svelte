<script lang="ts">
  let { label, value, ratio, note }: { label: string; value: string; ratio: number; note?: string } = $props();
  const pct = $derived(Math.max(0, Math.min(1, ratio)) * 100);
  const color = $derived(pct >= 90 ? 'var(--bad)' : pct >= 75 ? 'var(--warn-mark)' : 'var(--accent)');
</script>

<div class="meter">
  <div class="row"><span>{label}</span><span class="m v">{value}</span></div>
  <div class="bar" role="meter" aria-label={label} aria-valuemin={0} aria-valuemax={100} aria-valuenow={Math.round(pct)}>
    <div style:width={`${pct}%`} style:background={color}></div>
  </div>
  {#if note}<span class="note">{note}</span>{/if}
</div>

<style>
  .meter { display: flex; flex-direction: column; gap: 4px; }
  .row { display: flex; font-size: 12.5px; }
  .v { margin-left: auto; color: var(--text-2); }
  .bar { height: 10px; background: var(--track); border: 1px solid var(--track-line); }
  .bar > div { height: 100%; }
  .note { font-size: 11.5px; color: var(--text-3); }
</style>
