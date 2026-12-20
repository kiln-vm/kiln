<!--
  启动计划: what a start would do, and changes to the QEMU command line.
  Changes apply to this start only by default (not written to the
  configuration, logged as an event), or are saved into the configuration
  as `[[qemu.arg]]`. Arguments the configuration's fields decide link to
  their config page; the ones Kiln relies on are locked, with why.
-->
<script lang="ts">
  import { Button, Checkbox, TextInput } from 'carbon-components-svelte';
  import { ApiError, call } from '../../lib/api/client';
  import type { Arg, ArgEdit, Plan, QemuLocks, StartOptions, VmDocument, VmSpec } from '../../lib/api/types';
  import { describeChange } from '../../lib/changes';
  import { formatCpus } from '../../lib/cpus';
  import { addedByPlugin, configPage, describeEdit, diffEdit } from '../../lib/qemuOpts';
  import NoteMark from '../../lib/ui/NoteMark.svelte';
  import type { VmDraft } from '../../lib/vmDraft.svelte';

  let { name, plan, planError, spec, draft, stopped, onstarted, onsaved }: {
    name: string;
    /** The plan from the stored configuration. */
    plan: Plan | null;
    planError: string;
    spec: VmSpec | null;
    draft: VmDraft;
    stopped: boolean;
    onstarted: () => void;
    onsaved: (doc: VmDocument) => void;
  } = $props();

  let locks = $state<QemuLocks | null>(null);
  let locksMissing = $state(false);
  call('qemu_locks').then((l) => (locks = l), () => (locksMissing = true));
  const lockedArg = (id: string) => locks?.args.find((l) => l.name === id);

  // The changes being made: new values or removal per argument, new
  // arguments, and plugins not to run this time.
  let changed = $state<Record<string, { value: string } | { remove: true }>>({});
  let added = $state<{ flag: string; value: string; id: string }[]>([]);
  let skip = $state<string[]>([]);
  let editing = $state<string | null>(null);
  let draftValue = $state('');

  const base = (id: string) => plan?.qemu.args.find((a) => a.id === id);
  const edits: ArgEdit[] = $derived([
    ...Object.entries(changed).flatMap(([id, c]): ArgEdit[] => {
      if ('remove' in c) return [{ id, remove: true }];
      const e = diffEdit(id, base(id)?.value, c.value);
      return e ? [e] : [];
    }),
    ...added.map((a): ArgEdit => ({ flag: a.flag, id: a.id, ...(a.value ? { value: a.value } : {}) })),
  ]);
  const options: StartOptions = $derived({ args: edits, skip_plugins: skip });
  const pending = $derived(edits.length > 0 || skip.length > 0);

  // The plan with the changes, checked by kilnd as they are made.
  let preview = $state<Plan | null>(null);
  let previewError = $state('');
  $effect(() => {
    const o = options;
    void plan;
    if (!pending) {
      preview = null;
      previewError = '';
      return;
    }
    const t = setTimeout(() => {
      call('preview_start', { path: { name }, body: o }).then(
        (p) => { preview = p; previewError = ''; },
        (e: unknown) => (previewError = message(e)),
      );
    }, 300);
    return () => clearTimeout(t);
  });
  const shown = $derived(pending ? preview : plan);

  function message(e: unknown): string {
    if (e instanceof ApiError && e.issues.length) return e.issues.map((i) => `${i.path ? `${i.path}：` : ''}${i.message}`).join('；');
    return e instanceof Error ? e.message : String(e);
  }

  function startEdit(a: Arg) {
    editing = a.id;
    const c = changed[a.id];
    draftValue = c && 'value' in c ? c.value : (a.value ?? '');
  }
  function finishEdit(id: string) {
    const e = diffEdit(id, base(id)?.value, draftValue);
    const next = { ...changed };
    if (e) next[id] = { value: draftValue.trim() };
    else delete next[id];
    changed = next;
    editing = null;
  }
  function undo(id: string) {
    const next = { ...changed };
    delete next[id];
    changed = next;
    if (editing === id) editing = null;
  }

  // Adding an argument.
  let newFlag = $state('');
  let newValue = $state('');
  let newId = $state('');
  const flagLock = $derived(locks?.flags.find((l) => l.name === newFlag.trim()));
  const taken = (id: string) => !!plan?.qemu.args.some((a) => a.id === id) || added.some((a) => a.id === id) || (spec?.qemu?.arg ?? []).some((e) => e.id === id);
  function freeId(): string {
    let n = 0;
    while (taken(`user:${n}`)) n++;
    return `user:${n}`;
  }
  const newError = $derived.by(() => {
    const f = newFlag.trim();
    if (!f) return '';
    if (!/^-[A-Za-z0-9][\w.-]*$/.test(f)) return '参数要以 - 开头，例如 -device';
    if (flagLock) return `不能加 ${f}：${flagLock.why}`;
    if (newId.trim() && taken(newId.trim())) return `ID「${newId.trim()}」已经有了，换一个`;
    return '';
  });
  function add() {
    if (!newFlag.trim() || newError) return;
    added = [...added, { flag: newFlag.trim(), value: newValue.trim(), id: newId.trim() || freeId() }];
    newFlag = newValue = newId = '';
  }

  function clearAll() {
    changed = {};
    added = [];
    skip = [];
    editing = null;
  }

  let busy = $state('');
  let error = $state('');
  let notice = $state('');

  async function startOnce() {
    busy = '启动';
    error = notice = '';
    try {
      await call('start_vm', { path: { name }, body: options });
      clearAll();
      onstarted();
    } catch (e) {
      error = `启动失败：${message(e)}`;
    } finally {
      busy = '';
    }
  }

  async function saveToConfig() {
    if (draft.dirty) {
      error = '其他配置页有没保存的改动。先在那边保存或撤销，再把这里的改动保存进配置。';
      return;
    }
    busy = '保存';
    error = notice = '';
    try {
      const have = spec?.qemu?.arg?.length ?? 0;
      await draft.edit(edits.map((e, i) => ({ path: ['qemu', 'arg', have + i], value: e })));
      if (draft.error) throw new Error(draft.error);
      const d = await draft.save(!stopped);
      if (!d) throw new Error(draft.error || '没有保存');
      const skipped = skip.length;
      const count = edits.length;
      changed = {};
      added = [];
      editing = null;
      notice = `已保存进配置（${count} 处），以后每次启动都生效${skipped ? '；「这次不跑的插件」只对一次启动有效，没有保存' : ''}。`;
      onsaved(d);
    } catch (e) {
      error = `保存失败：${message(e)}`;
      if (draft.dirty) draft.revert();
    } finally {
      busy = '';
    }
  }

  const plugins = $derived((spec?.plugin ?? []).map((p) => p.name));
  const SOURCE: Record<string, string> = { kiln: 'Kiln', config: '配置', once: '这次' };
  const sourceLabel = (s: string | undefined) =>
    (s || 'kiln').split('+').map((p) => SOURCE[p] ?? p.replace(/^plugin:/, '插件 ')).join(' → ');
  const shownArg = (id: string) => shown?.qemu.args.find((a) => a.id === id);
  const render = (a: Arg) => (a.value != null && a.value !== '' ? `${a.flag} ${a.value}` : a.flag);
</script>

<div class="grid">
  {#if planError}<div class="banner wide" role="alert"><strong>生成计划失败</strong>{planError}</div>{/if}
  {#if error}<div class="banner wide" role="alert"><strong>出错</strong>{error}</div>{/if}
  {#if notice}<p class="ok wide">{notice}</p>{/if}

  {#if pending}
    <section class="panel wide edits" aria-labelledby="p-edits">
      <h2 id="p-edits">你的改动<span class="aside">默认只用于这一次启动，不写进配置</span></h2>
      <ul class="list">
        {#each edits as e, i (i)}
          <li><span class="m">{describeEdit(e)}</span>
            <Button kind="ghost" size="small" on:click={() => (e.flag ? (added = added.filter((a) => a.id !== e.id)) : undo(e.id!))}>撤销</Button></li>
        {/each}
        {#each skip as p (p)}<li>这次不跑插件 <span class="m">{p}</span></li>{/each}
      </ul>
      <div class="actions">
        <Button size="small" disabled={!!busy || !stopped || !preview?.ok || !!previewError} on:click={startOnce}>只用这一次，启动</Button>
        <Button kind="tertiary" size="small" disabled={!!busy || !edits.length || !!previewError} on:click={saveToConfig}>保存进配置</Button>
        <Button kind="ghost" size="small" disabled={!!busy} on:click={clearAll}>全部撤销</Button>
        <span class="muted">
          {#if busy}正在{busy}…
          {:else if previewError}改动有错：{previewError}
          {:else if !preview}检查中…
          {:else if !stopped}虚拟机在运行：关机后才能用这些改动启动；保存进配置的下次启动生效
          {:else if !preview.ok}改完以后的计划有错误，见下面的检查结果{/if}
        </span>
      </div>
    </section>
  {/if}

  {#if shown}
    {@const errors = shown.notes.filter((n) => n.level === 'error').length}
    {@const warns = shown.notes.filter((n) => n.level === 'warn').length}
    {#if !shown.ok}<div class="banner wide" role="alert"><strong>现在不能启动</strong>有 {errors} 个错误，见下面的检查结果。</div>{/if}
    <section class="panel wide" aria-labelledby="p-notes">
      <h2 id="p-notes">检查结果{#if pending}（含你的改动）{/if}<span class="aside">{errors} 错误 · {warns} 警告 · {shown.notes.length - errors - warns} 说明</span></h2>
      <ul class="notes">
        {#each shown.notes as n, i (i)}
          <li><NoteMark level={n.level} /><span>{n.message}<span class="code m">{n.code}{n.source !== 'kiln' ? ` · ${n.source}` : ''}</span></span></li>
        {:else}
          <li class="muted">没有提示。</li>
        {/each}
      </ul>
    </section>
    <section class="panel" aria-labelledby="p-cpu">
      <h2 id="p-cpu">CPU 布局</h2>
      <table class="kv"><tbody>
        <tr><th scope="row">绑核方式</th><td>{shown.placement.mode ?? '—'}</td></tr>
        <tr><th scope="row">vCPU</th><td class="m">{shown.placement.vcpus.length} 个{shown.placement.vcpus.length ? ` · CPU ${formatCpus(shown.placement.vcpus)}` : ''}</td></tr>
        <tr><th scope="row">其他线程</th><td class="m">{shown.placement.emulator ?? '—'}</td></tr>
        <tr><th scope="row">IO 线程</th><td class="m">{shown.placement.iothreads ?? '—'}</td></tr>
        <tr><th scope="row">宿主机保留</th><td class="m">{shown.placement.reserved ?? '—'}</td></tr>
        <tr><th scope="row">vCPU 优先级</th><td class="m">{shown.placement.nice != null ? `nice ${shown.placement.nice}` : '—'}</td></tr>
      </tbody></table>
    </section>
    <section class="panel" aria-labelledby="p-host">
      <h2 id="p-host">将要做的宿主机改动<span class="aside">停止时还原</span></h2>
      {#if shown.host_changes.length}
        <ol class="changes">
          {#each shown.host_changes as c (c.id)}<li>{describeChange(c.change)}</li>{/each}
        </ol>
      {:else}
        <p class="wait">没有。</p>
      {/if}
    </section>
  {:else if !planError}
    <p class="wait wide">生成中…</p>
  {/if}

  {#if plan}
    {#if plugins.length}
      <section class="panel wide" aria-labelledby="p-plugins">
        <h2 id="p-plugins">插件<span class="aside">在你的改动之后执行；可以只让这一次启动不跑</span></h2>
        <div class="plugins">
          {#each plugins as p (p)}
            <Checkbox labelText={`这次不跑 ${p}`} checked={skip.includes(p)}
              on:check={(e) => (skip = e.detail ? [...skip, p] : skip.filter((x) => x !== p))} />
          {/each}
        </div>
      </section>
    {/if}

    <section class="panel wide" aria-labelledby="p-args">
      <h2 id="p-args">QEMU 参数<span class="aside">按配置生成 → 你的改动 → 插件</span></h2>
      {#if locksMissing}<p class="err top">kilnd 没有告诉网页哪些参数锁定（kilnd 版本较旧）；改了 Kiln 必须用的参数会在检查结果里报错。</p>{/if}
      <div class="scroll">
        <table class="args">
          <thead><tr><th scope="col">ID</th><th scope="col">参数</th><th scope="col">来自</th><th scope="col"><span class="sr">操作</span></th></tr></thead>
          <tbody>
            {#each plan.qemu.args as a (a.id)}
              {@const lock = lockedArg(a.id)}
              {@const page = lock ? null : configPage(a)}
              {@const plugin = addedByPlugin(a)}
              {@const c = changed[a.id]}
              {@const now = shownArg(a.id)}
              <tr class:changed={!!c} class:removed={!!c && 'remove' in c}>
                <td class="m id">{a.id}</td>
                <td class="m val">
                  {#if editing === a.id}
                    {@const d = diffEdit(a.id, a.value, draftValue)}
                    <div class="editrow">
                      <span>{a.flag}</span>
                      <TextInput size="sm" hideLabel labelText={`${a.id} 的值`} bind:value={draftValue}
                        on:keydown={(e) => { if (e.key === 'Enter') finishEdit(a.id); if (e.key === 'Escape') editing = null; }} />
                      <Button size="small" on:click={() => finishEdit(a.id)}>好</Button>
                      <Button kind="ghost" size="small" on:click={() => (editing = null)}>取消</Button>
                    </div>
                    <div class="hint">{d ? `将要：${describeEdit(d)}` : '没有改动'}</div>
                  {:else if c && 'value' in c}
                    <div>{a.flag} {c.value}</div><div class="hint">原来：{render(a)}</div>
                  {:else}
                    {render(a)}
                  {/if}
                  {#if c && now && (now.source ?? '').includes('plugin:')}
                    <div class="warnline">插件又改了这条：{render(now)}</div>
                  {/if}
                </td>
                <td class="src">{sourceLabel(a.source)}</td>
                <td class="ops">
                  {#if lock}
                    <span class="lock" title={lock.why}>锁定：{lock.why}</span>
                  {:else if plugin}
                    <span class="muted">插件 {plugin} 加的，跳过插件即可去掉</span>
                  {:else if page && !c}
                    <a href={`/vms/${encodeURIComponent(name)}/${page.page}`}>在「{page.label}」页改</a>
                  {:else if c}
                    <Button kind="ghost" size="small" on:click={() => undo(a.id)}>撤销</Button>
                  {:else if editing !== a.id}
                    <Button kind="ghost" size="small" on:click={() => startEdit(a)}>修改</Button>
                    <Button kind="danger-ghost" size="small" on:click={() => (changed = { ...changed, [a.id]: { remove: true } })}>去掉</Button>
                  {/if}
                </td>
              </tr>
            {/each}
            {#each added as a (a.id)}
              <tr class="changed">
                <td class="m id">{a.id}</td>
                <td class="m val">{a.flag}{a.value ? ` ${a.value}` : ''}</td>
                <td class="src">这次（新加）</td>
                <td class="ops"><Button kind="ghost" size="small" on:click={() => (added = added.filter((x) => x.id !== a.id))}>撤销</Button></td>
              </tr>
            {/each}
          </tbody>
        </table>
      </div>
      <div class="addrow">
        <TextInput size="sm" labelText="新加参数" placeholder="-device" bind:value={newFlag} />
        <TextInput size="sm" labelText="值" placeholder="virtio-rng-pci,id=rng0" bind:value={newValue} />
        <TextInput size="sm" labelText="ID（可不填）" placeholder="自动" bind:value={newId} />
        <Button kind="tertiary" size="field" disabled={!newFlag.trim() || !!newError} on:click={add}>加入</Button>
      </div>
      {#if newError}<p class="err">{newError}</p>{/if}
    </section>
  {/if}

  {#if shown}
    <section class="panel wide" aria-labelledby="p-qemu">
      <h2 id="p-qemu">QEMU 命令行{#if pending}（含你的改动）{/if}<Button kind="tertiary" size="small" on:click={() => navigator.clipboard.writeText([shown!.qemu.binary, ...shown!.qemu.args.map(render)].join(' '))}>复制</Button></h2>
      <pre class="m">{[shown.qemu.binary, ...shown.qemu.args.map(render)].join(' \\\n  ')}</pre>
    </section>
  {/if}
</div>

<style>
  .grid { padding: 12px 16px 16px; display: grid; grid-template-columns: repeat(auto-fit, minmax(460px, 1fr)); gap: 12px; align-content: start; }
  .wide { grid-column: 1 / -1; }
  .wait { margin: 0; padding: 12px; color: var(--text-3); }
  .ok { margin: 0; color: var(--ok); font-size: 12.5px; }
  .notes { list-style: none; margin: 0; padding: 4px 12px 8px; }
  .notes li { display: flex; gap: 8px; align-items: flex-start; padding: 6px 0; border-bottom: 1px solid var(--line-faint); font-size: 12.5px; }
  .notes li:last-child { border-bottom: 0; }
  .notes :global(.mark) { margin-top: 2px; }
  .code { display: block; font-size: 11.5px; color: var(--text-3); }
  .changes { margin: 0; padding: 8px 12px 10px 32px; display: flex; flex-direction: column; gap: 4px; font-size: 12.5px; }
  pre { margin: 0; padding: 10px 12px; font-size: 12px; line-height: 1.6; white-space: pre-wrap; word-break: break-all; background: var(--code-bg); }
  .edits { border-color: var(--accent); }
  .list { list-style: none; margin: 0; padding: 6px 12px; font-size: 12.5px; }
  .list li { display: flex; align-items: center; gap: 8px; min-height: 28px; }
  .actions { display: flex; flex-wrap: wrap; align-items: center; gap: 8px; padding: 8px 12px 12px; font-size: 12.5px; }
  .plugins { display: flex; flex-wrap: wrap; gap: 4px 24px; padding: 8px 12px; }
  .scroll { overflow-x: auto; }
  .args { width: 100%; border-collapse: collapse; font-size: 12px; }
  .args th { text-align: left; font-weight: 600; padding: 6px 12px; border-bottom: 1px solid var(--line); color: var(--text-2); }
  .args td { padding: 5px 12px; border-bottom: 1px solid var(--line-faint); vertical-align: top; }
  .args .id { white-space: nowrap; color: var(--text-2); }
  .args .val { word-break: break-all; min-width: 280px; }
  .args .src { white-space: nowrap; color: var(--text-3); }
  .args .ops { white-space: nowrap; }
  .args tr.changed td { background: var(--accent-soft, rgba(15, 98, 254, 0.08)); }
  .args tr.removed .val { text-decoration: line-through; color: var(--text-3); }
  .hint { color: var(--text-3); font-size: 11.5px; margin-top: 2px; }
  .warnline { color: var(--warn); font-size: 11.5px; margin-top: 2px; }
  .lock { color: var(--text-3); font-size: 11.5px; white-space: normal; display: inline-block; max-width: 280px; }
  .editrow { display: flex; align-items: center; gap: 6px; }
  .editrow :global(.bx--form-item) { flex: 1; }
  .addrow { display: grid; grid-template-columns: 140px 1fr 140px auto; gap: 8px; align-items: end; padding: 10px 12px 4px; }
  .err { margin: 0; padding: 0 12px 10px; color: var(--bad); font-size: 12px; }
  .err.top { padding: 8px 12px 0; color: var(--warn); }
  .sr { position: absolute; width: 1px; height: 1px; overflow: hidden; clip: rect(0 0 0 0); }
</style>
