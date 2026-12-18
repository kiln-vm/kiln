<script lang="ts">
  import type { VmState } from '../api/types';

  let { state, valid = true }: { state: VmState | undefined; valid?: boolean } = $props();

  const fill = $derived(
    !valid ? 'var(--bad)'
    : state === 'running' ? 'var(--ok-dot)'
    : state === 'paused' ? 'var(--warn-dot)'
    : state === 'starting' || state === 'stopping' || state === 'shutting_down' ? 'var(--accent)'
    : 'transparent',
  );
  const ring = $derived(fill === 'transparent' ? 'var(--text-4)' : fill);
</script>

<span class="dot" style:background={fill} style:border-color={ring} aria-hidden="true"></span>

<style>
  .dot { width: 8px; height: 8px; border: 1px solid; flex-shrink: 0; display: inline-block; }
</style>
