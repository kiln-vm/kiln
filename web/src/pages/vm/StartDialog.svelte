<!--
  启动前的确认: what this start will do (checks, host changes, CPUs) and
  the QEMU command, which can be edited as text. Kiln reads the edited
  text back into edits of its own arguments (changed, removed, added), so
  it still checks locked arguments, passes files to QEMU and runs plugins
  after the edits. Starting uses the edits once; saving writes them into
  the configuration as `[[qemu.arg]]`, so later configuration changes
  still flow through.
-->
<script lang="ts">
  import { Button, Checkbox, Modal } from 'carbon-components-svelte';
  import { ApiError, call } from '../../lib/api/client';
  import type { ArgEdit, Plan, QemuLocks, StartOptions, VmDocument, VmSpec } from '../../lib/api/types';
  import { describeChange } from '../../lib/changes';
  import { formatCpus } from '../../lib/cpus';
  import { argsToText, describeEdit, textToEdits } from '../../lib/qemuOpts';
  import NoteMark from '../../lib/ui/NoteMark.svelte';
  import type { VmDraft } from '../../lib/vmDraft.svelte';

  let { name, open = $bindable(), spec, draft, onstarted, onsaved }: {
    name: string;
    open: boolean;
    spec: VmSpec | null;
    draft: VmDraft;
    onstarted: () => void;
    onsaved: (doc: VmDocument) => void;
  } = $props();

  let base = $state<Plan | null>(null);
  let loadError = $state('');
  let text = $state('');
  let skip = $state<string[]>([]);
  let locks = $state<QemuLocks | null>(null);
  let busy = $state('');
  let error = $state('');

  // A fresh plan and command each time the dialog opens.
  $effect(() => {
    if (!open) return;
    base = null;
    loadError = error = '';
    skip = [];
    call('vm_plan', { path: { name } }).then(
      (p) => { base = p; text = argsToText(p.qemu.args); },
      (e: unknown) => (loadError = message(e)),
    );
  });
  call('qemu_locks').then((l) => (locks = l), () => {});

  function message(e: unknown): string {
    if (e instanceof ApiError && e.issues.length) return e.issues.map((i) => `${i.path ? `${i.path}：` : ''}${i.message}`).join('；');
    return e instanceof Error ? e.message : String(e);
  }

  const configIds = $derived(new Set((spec?.qemu?.arg ?? []).map((e) => e.id).filter((x): x is string => !!x)));
  const parsed = $derived(base ? textToEdits(base.qemu.args, text, (taken) => {
    let n = 0;
    while (taken.has(`user:${n}`) || configIds.has(`user:${n}`)) n++;
    return `user:${n}`;
  }) : { edits: [] as ArgEdit[], problems: [] as string[] });
  const edits = $derived(parsed.edits);
  /** Edits the lists forbid, with why; kilnd refuses them too. */
  const refused = $derived(edits.flatMap((e) => {
    const why = e.flag ? locks?.flags.find((l) => l.name === e.flag)?.why : locks?.args.find((l) => l.name === e.id)?.why;
    return why ? [`${describeEdit(e)}：不行，${why}`] : [];
  }));
  const options: StartOptions = $derived({ args: edits, skip_plugins: skip });
  const pending = $derived(edits.length > 0 || skip.length > 0);

  let preview = $state<Plan | null>(null);
  let previewError = $state('');
  $effect(() => {
    const o = options;
    if (!open || !base || !pending || parsed.problems.length) {
      preview = null;
      previewError = '';
      return;
    }
    const t = setTimeout(() => {
      call('preview_start', { path: { name }, body: o }).then(
        (p) => { preview = p; previewError = ''; },
        (e: unknown) => { preview = null; previewError = message(e); },
      );
    }, 400);
    return () => clearTimeout(t);
  });
  const shown = $derived(pending ? preview : base);
  const checking = $derived(pending && !preview && !previewError && !parsed.problems.length);
  const canStart = $derived(!!shown?.ok && !busy && !checking && !previewError && !parsed.problems.length && !refused.length);

  async function start(save: boolean) {
    error = '';
    try {
      if (save) {
        if (draft.dirty) throw new Error('配置页还有没保存的改动，先在那边保存或撤销');
        busy = '保存';
        const have = spec?.qemu?.arg?.length ?? 0;
        await draft.edit(edits.map((e, i) => ({ path: ['qemu', 'arg', have + i], value: e })));
        if (draft.error) throw new Error(draft.error);
        const d = await draft.save(false);
        if (!d) throw new Error(draft.error || '没有保存');
        onsaved(d);
      }
      busy = '启动';
      await call('start_vm', { path: { name }, body: save ? { skip_plugins: skip } : options });
      open = false;
      onstarted();
    } catch (e) {
      error = `${busy || '启动'}失败：${message(e)}`;
      if (save && draft.dirty) draft.revert();
    } finally {
      busy = '';
    }
  }

  const plugins = $derived((spec?.plugin ?? []).map((p) => p.name));
  const important = $derived(shown?.notes.filter((n) => n.level !== 'info') ?? []);
  const infos = $derived(shown ? shown.notes.length - important.length : 0);
</script>

<Modal bind:open passiveModal size="lg" modalHeading={`启动 ${name}`} on:close={() => (open = false)}>
  {#if loadError}
    <div class="banner" role="alert"><strong>生成计划失败</strong>{loadError}</div>
  {:else if !base}
    <p class="muted">生成启动计划…</p>
  {:else}
    {#if shown && !shown.ok}<div class="banner" role="alert"><strong>现在不能启动</strong>计划有错误，见下面。</div>{/if}
    {#if error}<div class="banner" role="alert"><strong>出错</strong>{error}</div>{/if}

    <section class="block">
      <h3>这次启动会做什么{#if pending}（含你的改动）{/if}</h3>
      {#if shown}
        <p class="line">vCPU {shown.placement.vcpus.length} 个{shown.placement.vcpus.length ? `，绑在 CPU ${formatCpus(shown.placement.vcpus)}` : ''}{shown.placement.emulator ? `；其他线程在 ${shown.placement.emulator}` : ''}{shown.placement.reserved ? `；宿主机保留 ${shown.placement.reserved}` : ''}</p>
        {#if shown.host_changes.length}
          <p class="line">宿主机改动（关机时还原）：</p>
          <ol class="changes">{#each shown.host_changes as c (c.id)}<li>{describeChange(c.change)}</li>{/each}</ol>
        {:else}
          <p class="line">不改宿主机。</p>
        {/if}
        <ul class="notes">
          {#each important as n, i (i)}<li><NoteMark level={n.level} /><span>{n.message}</span></li>{/each}
          {#if infos}<li class="muted">另有 {infos} 条说明，见「启动计划」页。</li>{/if}
        </ul>
      {:else if checking}
        <p class="muted">检查改动…</p>
      {/if}
    </section>

    {#if plugins.length}
      <section class="block">
        <h3>插件<span class="aside">在你的改动之后执行</span></h3>
        <div class="plugins">
          {#each plugins as p (p)}
            <Checkbox labelText={`这次不跑 ${p}`} checked={skip.includes(p)}
              on:check={(e) => (skip = e.detail ? [...skip, p] : skip.filter((x) => x !== p))} />
          {/each}
        </div>
      </section>
    {/if}

    <section class="block">
      <h3>QEMU 命令<span class="aside">一行一个参数，可以直接改、删、加；
        <button class="link" type="button" disabled={text === argsToText(base.qemu.args)} onclick={() => (text = argsToText(base!.qemu.args))}>恢复原样</button></span></h3>
      <p class="bin m">{base.qemu.binary}</p>
      <textarea class="cmd m" bind:value={text} spellcheck="false" rows="16" aria-label="QEMU 命令，一行一个参数"></textarea>
      {#if parsed.problems.length || refused.length || edits.length || previewError}
        <div class="understood">
          {#each parsed.problems as p, i (i)}<p class="bad">{p}</p>{/each}
          {#each refused as r, i (i)}<p class="bad">{r}</p>{/each}
          {#if previewError}<p class="bad">{previewError}</p>{/if}
          {#if edits.length}
            <p>Kiln 理解为 {edits.length} 处改动（顺序以 Kiln 生成的为准）：</p>
            <ul>{#each edits as e, i (i)}<li class="m">{describeEdit(e)}</li>{/each}</ul>
          {/if}
        </div>
      {/if}
    </section>
  {/if}

  <div class="actions">
    <span class="muted">{busy ? `正在${busy}…` : edits.length ? '「启动」只用这一次，不写进配置' : ''}</span>
    <Button kind="secondary" size="small" disabled={!!busy} on:click={() => (open = false)}>取消</Button>
    {#if edits.length}
      <Button kind="tertiary" size="small" disabled={!canStart} on:click={() => start(true)}>保存进配置并启动</Button>
    {/if}
    <Button size="small" disabled={!canStart} on:click={() => start(false)}>启动</Button>
  </div>
</Modal>

<style>
  .block { margin: 0 0 14px; }
  h3 { display: flex; align-items: baseline; gap: 8px; margin: 0 0 6px; font-size: 13px; font-weight: 600; }
  .aside { margin-left: auto; font-weight: 400; font-size: 12px; color: var(--text-3); }
  .line { margin: 0 0 4px; font-size: 12.5px; }
  .changes { margin: 0 0 6px; padding-left: 20px; font-size: 12.5px; }
  .notes { list-style: none; margin: 0; padding: 0; font-size: 12.5px; }
  .notes li { display: flex; gap: 8px; align-items: flex-start; padding: 3px 0; }
  .plugins { display: flex; flex-wrap: wrap; gap: 4px 24px; }
  .bin { margin: 0 0 4px; font-size: 12px; color: var(--text-3); }
  .cmd { width: 100%; box-sizing: border-box; font-size: 12px; line-height: 1.55; padding: 8px 10px; background: var(--code-bg); color: var(--text); border: 1px solid var(--line); resize: vertical; white-space: pre; overflow-x: auto; }
  .understood { margin-top: 6px; font-size: 12.5px; }
  .understood p { margin: 2px 0; }
  .understood ul { margin: 2px 0; padding-left: 20px; }
  .bad { color: var(--bad); }
  .link { background: none; border: 0; padding: 0; color: var(--accent); cursor: pointer; font: inherit; }
  .link:disabled { color: var(--text-3); cursor: default; }
  .actions { display: flex; align-items: center; justify-content: flex-end; gap: 8px; margin-top: 8px; }
  .actions .muted { margin-right: auto; font-size: 12px; }
</style>
