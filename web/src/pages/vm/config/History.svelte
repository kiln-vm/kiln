<!-- Earlier versions of the file: pick one, see what changed since, restore it. -->
<script lang="ts">
  import { call } from '../../../lib/api/client';
  import type { ConfigVersion } from '../../../lib/api/types';
  import DiffView from '../../../lib/ui/DiffView.svelte';

  let { name, current, onrestore }: { name: string; current: string; onrestore: (text: string) => void } = $props();

  let versions = $state<ConfigVersion[] | null>(null);
  let picked = $state<string | null>(null);
  let text = $state<string | null>(null);
  let error = $state('');

  $effect(() => {
    void current;
    call('vm_history', { path: { name } }).then(
      (v) => {
        versions = v;
        if (!picked && v[0]) pick(v[0].id);
      },
      (e: unknown) => (error = e instanceof Error ? e.message : String(e)),
    );
  });

  function pick(id: string) {
    picked = id;
    text = null;
    call('vm_history_version', { path: { name, id } }).then(
      (v) => (text = v.text),
      (e: unknown) => (error = e instanceof Error ? e.message : String(e)),
    );
  }

  const when = (ms: number) => {
    const d = new Date(ms);
    const p = (n: number) => String(n).padStart(2, '0');
    return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}:${p(d.getSeconds())}`;
  };
</script>

{#if error}<div class="banner" role="alert"><strong>出错</strong>{error}</div>{/if}
<div class="hist">
  <section class="panel" aria-labelledby="h-list">
    <h2 id="h-list">历史版本<span class="aside">最多留 50 份</span></h2>
    {#if !versions}
      <p class="wait">读取中…</p>
    {:else if versions.length === 0}
      <p class="wait">还没有历史版本。每次保存时，被替换的旧配置会留在这里。</p>
    {:else}
      <ul class="list">
        {#each versions as v (v.id)}
          <li><button type="button" class:on={picked === v.id} onclick={() => pick(v.id)}>
            <span class="m">{when(v.time)}</span><span class="muted">被替换 · {v.size} 字节</span>
          </button></li>
        {/each}
      </ul>
    {/if}
  </section>

  <section class="panel" aria-labelledby="h-diff">
    <h2 id="h-diff">从这个版本到现在的配置
      {#if text !== null}<button class="btn small aside-btn" type="button" onclick={() => text !== null && onrestore(text)}>恢复这个版本…</button>{/if}
    </h2>
    {#if picked && text === null}
      <p class="wait">读取中…</p>
    {:else if text !== null}
      <DiffView before={text} after={current} empty="和现在的配置一样。" />
    {/if}
  </section>
</div>

<style>
  .hist { display: grid; grid-template-columns: 300px minmax(0, 1fr); gap: 12px; align-items: start; }
  .wait { margin: 0; padding: 12px; color: var(--text-3); }
  .list { list-style: none; margin: 0; padding: 0; max-height: 620px; overflow: auto; }
  .list button { width: 100%; display: flex; flex-direction: column; gap: 1px; padding: 6px 12px; border: 0; border-bottom: 1px solid var(--line-faint); background: none; text-align: left; font: inherit; font-size: 12.5px; cursor: pointer; }
  .list button:hover { background: var(--accent-soft); }
  .list button.on { background: var(--select); }
  .list .muted { font-size: 11.5px; }
  .aside-btn { margin-left: auto; }
  .small { height: 22px; padding: 0 8px; font-size: 12px; font-weight: 400; }
  .banner { margin-bottom: 12px; }
</style>
