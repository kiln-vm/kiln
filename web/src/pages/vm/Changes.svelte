<script lang="ts">
  import { call } from '../../lib/api/client';
  import type { HostChangeGroup, Plan } from '../../lib/api/types';
  import { describeChange } from '../../lib/changes';
  import { live } from '../../lib/live.svelte';
  import HostChanges from '../host/Changes.svelte';

  let { name, running, plan }: { name: string; running: boolean; plan: Plan | null } = $props();

  let groups = $state<HostChangeGroup[] | null>(null);
  async function load() {
    const all = await call('host_changes').catch(() => [] as HostChangeGroup[]);
    groups = all.filter((g) => g.vms.includes(name));
  }
  $effect(() => {
    void running;
    void live.state(name);
    void load();
  });
</script>

{#if running}
  <HostChanges {groups} onrefresh={load} />
{/if}
<div class="body" class:top={!running}>
  <section class="panel" aria-labelledby="vc-plan">
    <h2 id="vc-plan">{running ? '启动计划里的宿主机改动' : '启动时会做的宿主机改动'}<span class="aside">停止时还原</span></h2>
    {#if !plan}
      <p class="wait">读取中…</p>
    {:else if plan.host_changes.length}
      <ol class="changes">{#each plan.host_changes as c (c.id)}<li>{describeChange(c.change)}{#if c.source && c.source !== 'kiln'}<span class="src m">（{c.source}）</span>{/if}</li>{/each}</ol>
    {:else}
      <p class="wait">这台虚拟机不改动宿主机。</p>
    {/if}
  </section>
</div>

<style>
  .body { padding: 0 16px 16px; }
  .body.top { padding-top: 12px; }
  .wait { margin: 0; padding: 12px; color: var(--text-3); }
  .changes { margin: 0; padding: 8px 12px 10px 32px; display: flex; flex-direction: column; gap: 4px; font-size: 12.5px; }
  .src { color: var(--text-3); font-size: 11.5px; }
</style>
