<!-- Small drawn marks for the object tree's fixed entries (16 × 16). -->
<script lang="ts">
  export type TreeIconKind = 'host' | 'vms' | 'pci' | 'usb' | 'settings' | 'about';
  let { kind }: { kind: TreeIconKind } = $props();
</script>

<svg viewBox="0 0 16 16" width="16" height="16" aria-hidden="true" fill="none" stroke="var(--icon-ink)" stroke-width="1.3" stroke-linejoin="round">
  {#if kind === 'host'}
    <!-- A tower: the machine itself. -->
    <rect x="3.5" y="1.5" width="9" height="13" fill="var(--icon-fill)" />
    <path d="M5.5 4.5h5M5.5 6.5h5" />
    <circle cx="8" cy="11.5" r="1" fill="var(--icon-ink)" stroke="none" />
  {:else if kind === 'vms'}
    <!-- Screens stacked: the virtual machines. -->
    <rect x="4.5" y="1.5" width="10" height="7" fill="var(--icon-fill-2)" />
    <rect x="1.5" y="5.5" width="10" height="7" fill="var(--icon-fill)" />
    <path d="M4.5 14.5h4M6.5 12.5v2" />
  {:else if kind === 'pci'}
    <!-- An expansion card with its edge connector. -->
    <path d="M1.5 3.5h13v7h-11v2h-2z" fill="var(--icon-fill)" />
    <path d="M4.5 10.5v3h8v-3" />
    <path d="M6 12.5v1M8 12.5v1M10 12.5v1" />
    <rect x="9.5" y="5" width="3.5" height="3.5" fill="var(--icon-ink)" stroke="none" />
  {:else if kind === 'usb'}
    <!-- The USB trident. -->
    <path d="M8 14.5V2.5M8 2.5l-1.5 2M8 2.5l1.5 2M8 11.5L4.5 9V6.5M8 9.5l3.5-2V5.5" />
    <circle cx="4.5" cy="5.8" r="1" fill="var(--icon-ink)" stroke="none" />
    <rect x="10.6" y="4.3" width="1.8" height="1.8" fill="var(--icon-ink)" stroke="none" />
    <circle cx="8" cy="14" r="1.3" fill="var(--icon-ink)" stroke="none" />
  {:else if kind === 'settings'}
    <!-- Sliders: settings. -->
    <path d="M2 4.5h12M2 11.5h12" />
    <rect x="9" y="2.5" width="2.6" height="4" fill="var(--icon-fill)" />
    <rect x="4.4" y="9.5" width="2.6" height="4" fill="var(--icon-fill)" />
  {:else}
    <circle cx="8" cy="8" r="6.3" />
    <path d="M8 7v4.5" />
    <circle cx="8" cy="4.8" r=".9" fill="var(--icon-ink)" stroke="none" />
  {/if}
</svg>

<style>
  svg { display: block; flex-shrink: 0; }
</style>
