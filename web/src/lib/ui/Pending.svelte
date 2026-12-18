<script lang="ts">
  let { what, step }: { what: string; step: number } = $props();
</script>

<div class="body">
  <section class="panel">
    <h2>{what}</h2>
    <p>这一页还没做，在 M4 第 {step} 步完成（见 docs/ROADMAP.md）。</p>
  </section>
</div>

<style>
  .body { padding: 12px 16px; }
  p { margin: 0; padding: 12px; color: var(--text-3); }
</style>
