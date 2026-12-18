<script lang="ts">
  import type { Level } from '../api/types';

  let { level }: { level: Level } = $props();
  const look = $derived(
    level === 'error' ? { bg: 'var(--bad)', mark: '×', label: '错误' }
    : level === 'warn' ? { bg: 'var(--warn-mark)', mark: '!', label: '警告' }
    : { bg: 'var(--text-4)', mark: 'i', label: '说明' },
  );
</script>

<span class="mark" style:background={look.bg} title={look.label} role="img" aria-label={look.label}>{look.mark}</span>

<style>
  .mark { width: 14px; height: 14px; color: var(--on-fill); display: inline-flex; align-items: center; justify-content: center; font-size: 10px; font-weight: 700; flex-shrink: 0; }
</style>
