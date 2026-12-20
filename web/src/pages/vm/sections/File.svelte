<!--
  配置文件: the TOML text itself, its history, and deleting the VM.
  Edits to the text join the same draft as the form pages.
-->
<script lang="ts">
  import { Button, ContentSwitcher, Switch } from 'carbon-components-svelte';
  import { call } from '../../../lib/api/client';
  import { live } from '../../../lib/live.svelte';
  import { router } from '../../../lib/router.svelte';
  import type { VmDraft } from '../../../lib/vmDraft.svelte';
  import History from '../config/History.svelte';

  let { draft, name, running }: { draft: VmDraft; name: string; running: boolean } = $props();

  let mode = $state(0); // 0 TOML, 1 history
  let typed = $state(false);

  async function leaveText(next: number) {
    if (mode === 0 && typed) {
      if (!(await draft.parse())) return;
      typed = false;
    }
    mode = next;
  }

  function restore(old: string) {
    draft.text = old;
    typed = true;
    mode = 0;
    draft.reviewing = true;
  }

  let deleting = $state(false);
  let error = $state('');
  async function remove() {
    if (!confirm(`删除虚拟机 ${name}？\n\n配置文件会移进历史，可以找回；磁盘镜像、UEFI 变量和 TPM 状态不会删除。`)) return;
    deleting = true;
    try {
      await call('delete_vm', { path: { name } });
      router.guard = null;
      await live.refresh();
      router.go('/');
    } catch (e) {
      error = e instanceof Error ? e.message : String(e);
    } finally {
      deleting = false;
    }
  }
</script>

<div class="switch">
  <ContentSwitcher size="sm" selectedIndex={mode} on:change={(e) => void leaveText(e.detail)}>
    <Switch text="TOML 原文" />
    <Switch text="历史版本" disabled={draft.dirty} />
  </ContentSwitcher>
</div>

{#if mode === 0}
  <textarea class="toml m" spellcheck="false" aria-label="TOML 原文" bind:value={draft.text} oninput={() => (typed = true)}
    onblur={() => { if (typed) void draft.parse().then((ok) => { if (ok) typed = false; }); }}></textarea>
  <p class="hint">注释和排版保存时原样保留。离开输入框时会检查写法，其他配置页随之更新。</p>
{:else if draft.base}
  <History {name} current={draft.base.text} onrestore={restore} />
{/if}

{#if !running}
  <section class="panel danger" aria-labelledby="f-del">
    <h2 id="f-del">删除虚拟机</h2>
    <div class="del">
      <span class="muted">配置文件移进历史，可以找回；磁盘镜像、UEFI 变量和 TPM 状态不删。</span>
      {#if error}<span class="bad">{error}</span>{/if}
      <Button kind="danger" size="small" disabled={deleting || draft.dirty} on:click={remove}>删除 {name}</Button>
    </div>
  </section>
{/if}

<style>
  .switch { max-width: 320px; }
  .toml { width: 100%; min-height: 560px; resize: vertical; padding: 10px 12px; border: 1px solid var(--line); background: var(--field); color: var(--text); font-size: 12.5px; line-height: 1.6; tab-size: 4; }
  .toml:focus { outline: 2px solid var(--accent-soft); border-color: var(--accent); }
  .hint { margin: -8px 0 0; font-size: 12px; color: var(--text-3); }
  .danger { border-color: var(--bad-line); }
  .del { display: flex; align-items: center; gap: 12px; padding: 10px 12px; font-size: 12.5px; }
  .del :global(.bx--btn) { margin-left: auto; }
  .bad { color: var(--bad); }
</style>
