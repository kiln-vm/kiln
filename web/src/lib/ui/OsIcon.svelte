<!--
  The guest's operating system as a small drawn mark (16 × 16), optionally
  with a state badge in the corner. Drawn here, not taken from vendors'
  logo files.
-->
<script lang="ts">
  import type { GuestOs, VmState } from '../api/types';
  import { stateFill } from '../state-color';

  let { os, state, valid = true, badge = false, size = 16 }: {
    os: GuestOs | null | undefined;
    state?: VmState;
    valid?: boolean;
    badge?: boolean;
    size?: number;
  } = $props();

  const LABEL: Record<GuestOs, string> = { windows: 'Windows', linux: 'Linux', other: '其他系统' };
  const fill = $derived(stateFill(state, valid));
</script>

<span class="os" style:width={`${size}px`} style:height={`${size}px`} title={LABEL[os ?? 'other']}>
  <svg viewBox="0 0 16 16" width={size} height={size} aria-hidden="true">
    {#if os === 'windows'}
      <g fill="#1f6fc5">
        <rect x="1.5" y="1.5" width="6" height="6" />
        <rect x="8.5" y="1.5" width="6" height="6" />
        <rect x="1.5" y="8.5" width="6" height="6" />
        <rect x="8.5" y="8.5" width="6" height="6" />
      </g>
    {:else if os === 'linux'}
      <path fill="#23272e" d="M8 .8C6.2.8 5.2 2.2 5.2 4c0 1.2-.4 2-1.1 3-1 1.4-1.6 3-1.4 4.6.2 1.7 1.7 3 3.5 3h3.6c1.8 0 3.3-1.3 3.5-3 .2-1.6-.4-3.2-1.4-4.6-.7-1-1.1-1.8-1.1-3C10.8 2.2 9.8.8 8 .8Z" />
      <ellipse cx="8" cy="10.8" rx="2.9" ry="3.3" fill="#f4f4f2" />
      <ellipse cx="6.9" cy="3.6" rx=".75" ry=".95" fill="#fff" />
      <ellipse cx="9.1" cy="3.6" rx=".75" ry=".95" fill="#fff" />
      <circle cx="7.1" cy="3.8" r=".38" fill="#23272e" />
      <circle cx="8.9" cy="3.8" r=".38" fill="#23272e" />
      <path fill="#f0a818" d="M6.5 5.1Q8 4.4 9.5 5.1 8 6.7 6.5 5.1Z" />
      <ellipse cx="5.3" cy="14.5" rx="2.2" ry="1.1" fill="#f0a818" />
      <ellipse cx="10.7" cy="14.5" rx="2.2" ry="1.1" fill="#f0a818" />
    {:else}
      <rect x="1.5" y="2" width="13" height="9" fill="var(--icon-fill)" stroke="var(--icon-ink)" stroke-width="1.4" />
      <path d="M8 11v3M5.5 14.3h5" stroke="#5b6470" stroke-width="1.4" fill="none" />
    {/if}
  </svg>
  {#if badge && fill !== 'transparent'}<span class="badge" style:background={fill}></span>{/if}
</span>

<style>
  .os { position: relative; display: inline-flex; flex-shrink: 0; }
  .os svg { display: block; }
  .badge { position: absolute; right: -3px; bottom: -2px; width: 6px; height: 6px; box-shadow: 0 0 0 1.5px var(--side); }
</style>
