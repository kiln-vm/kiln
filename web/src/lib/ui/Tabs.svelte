<script lang="ts" module>
  export type Tab = { label: string; href: string };
</script>

<script lang="ts">
  import { router } from '../router.svelte';

  let { tabs }: { tabs: Tab[] } = $props();
</script>

<nav aria-label="视图">
  {#each tabs as t (t.href)}
    <a href={t.href} aria-current={router.path === t.href ? 'page' : undefined}>{t.label}</a>
  {/each}
</nav>

<style>
  nav { display: flex; flex-wrap: wrap; font-size: 13px; }
  a { padding: 6px 14px; color: var(--text-2); }
  a:hover { color: var(--text); text-decoration: none; background: var(--hover); }
  a[aria-current='page'] { color: var(--text); font-weight: 600; box-shadow: inset 0 -2px 0 var(--accent); }
</style>
