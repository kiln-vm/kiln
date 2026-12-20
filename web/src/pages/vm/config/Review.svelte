<!--
  Before a save: what changes in the file, and the start plan of the new
  version (errors, warnings, host changes).
-->
<script lang="ts">
  import { Button } from 'carbon-components-svelte';
  import { ApiError, call } from '../../../lib/api/client';
  import type { Issue, Plan } from '../../../lib/api/types';
  import { describeChange } from '../../../lib/changes';
  import DiffView from '../../../lib/ui/DiffView.svelte';
  import NoteMark from '../../../lib/ui/NoteMark.svelte';

  let { before, after, creating = false, running = false, saving, notes = [], onsave, oncancel }: {
    before: string;
    after: string;
    creating?: boolean;
    /** Extra things that will happen, said before the plan. */
    notes?: string[];
    running?: boolean;
    saving: boolean;
    onsave: () => void;
    oncancel: () => void;
  } = $props();

  let plan = $state<Plan | null>(null);
  let issues = $state<Issue[]>([]);
  let failure = $state('');

  $effect(() => {
    const text = after;
    plan = null;
    issues = [];
    failure = '';
    call('plan_text', { body: text }).then(
      (p) => (plan = p),
      (e: unknown) => {
        if (e instanceof ApiError && e.issues.length) issues = e.issues;
        else failure = e instanceof Error ? e.message : String(e);
      },
    );
  });

  const errors = $derived(plan?.notes.filter((n) => n.level === 'error') ?? []);
  const warns = $derived(plan?.notes.filter((n) => n.level === 'warn') ?? []);
  const invalid = $derived(issues.length > 0 || !!failure);
</script>

<div class="review">
  <section class="panel" aria-labelledby="r-diff">
    <h2 id="r-diff">{creating ? '新配置' : '配置的改动'}</h2>
    {#if creating}
      <pre class="m new">{after}</pre>
    {:else}
      <DiffView {before} {after} />
    {/if}
  </section>

  <section class="panel" aria-labelledby="r-plan">
    <h2 id="r-plan">按新配置生成的启动计划</h2>
    {#if notes.length}<ul class="extra">{#each notes as n, i (i)}<li>{n}</li>{/each}</ul>{/if}
    {#if invalid}
      <div class="bad">
        <strong>配置有错误，不能保存</strong>
        {#if failure}<p>{failure}</p>{/if}
        <ul>{#each issues as i, k (k)}<li>{#if i.path}<span class="m">{i.path}</span>：{/if}{i.message}</li>{/each}</ul>
      </div>
    {:else if !plan}
      <p class="wait">生成中…</p>
    {:else}
      <p class="verdict" class:err={errors.length > 0}>
        {errors.length ? `有 ${errors.length} 个错误：可以保存，但改好之前启动不了。` : warns.length ? `可以启动，有 ${warns.length} 个警告。` : '可以启动。'}
        {#if running}现在正在运行，保存后下次启动时生效。{/if}
      </p>
      {#if errors.length || warns.length}
        <ul class="notes">
          {#each [...errors, ...warns] as n, i (i)}
            <li><NoteMark level={n.level} /><span>{n.message}</span></li>
          {/each}
        </ul>
      {/if}
      <h3>启动时的宿主机改动</h3>
      {#if plan.host_changes.length}
        <ol class="changes">{#each plan.host_changes as c (c.id)}<li>{describeChange(c.change)}</li>{/each}</ol>
      {:else}
        <p class="wait">没有。</p>
      {/if}
    {/if}
  </section>

  <div class="actions">
    <Button kind="tertiary" size="small" disabled={saving} on:click={oncancel}>返回修改</Button>
    <Button kind="primary" size="small" disabled={saving || invalid || !plan} on:click={onsave}>
      {saving ? '保存中…' : creating ? '创建' : '保存'}
    </Button>
  </div>
</div>

<style>
  .review { display: grid; grid-template-columns: minmax(0, 1.2fr) minmax(0, 1fr); gap: 12px; align-items: start; }
  .actions { grid-column: 1 / -1; display: flex; gap: 8px; justify-content: flex-end; }
  .new { margin: 0; padding: 10px 12px; font-size: 12px; white-space: pre-wrap; max-height: 520px; overflow: auto; }
  .wait { margin: 0; padding: 10px 12px; color: var(--text-3); }
  .verdict { margin: 0; padding: 10px 12px; color: var(--ok); }
  .verdict.err { color: var(--bad); }
  .bad { padding: 10px 12px; color: var(--bad); }
  .bad p, .bad ul { margin: 6px 0 0; color: var(--text); }
  .bad ul { padding-left: 18px; }
  .notes { list-style: none; margin: 0; padding: 0 12px 6px; }
  .notes li { display: flex; gap: 8px; align-items: flex-start; padding: 5px 0; border-bottom: 1px solid var(--line-faint); font-size: 12.5px; }
  .notes li:last-child { border-bottom: 0; }
  .extra { margin: 0; padding: 8px 12px 8px 30px; border-bottom: 1px solid var(--line-faint); font-size: 12.5px; color: var(--accent); }
  h3 { margin: 0; padding: 8px 12px 0; font-size: 12.5px; color: var(--text-2); }
  .changes { margin: 0; padding: 6px 12px 10px 32px; display: flex; flex-direction: column; gap: 4px; font-size: 12.5px; }
</style>
