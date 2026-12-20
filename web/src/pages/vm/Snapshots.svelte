<script lang="ts">
  import { Button, TextInput } from 'carbon-components-svelte';
  import { ApiError, call } from '../../lib/api/client';
  import type { Snapshot } from '../../lib/api/types';
  import { live } from '../../lib/live.svelte';

  let { name, stopped }: { name: string; stopped: boolean } = $props();

  let list = $state<Snapshot[] | null>(null);
  let error = $state('');
  let busy = $state('');
  let label = $state('');
  let done = $state('');

  const message = (e: unknown) => (e instanceof ApiError ? e.message : e instanceof Error ? e.message : String(e));

  async function load() {
    try {
      list = await call('list_snapshots', { path: { name } });
    } catch (e) {
      error = message(e);
    }
  }
  $effect(() => {
    void stopped;
    void load();
  });

  async function run(what: string, f: () => Promise<unknown>, ok: string) {
    busy = what;
    error = '';
    done = '';
    try {
      await f();
      done = ok;
    } catch (e) {
      error = message(e);
    } finally {
      busy = '';
      void load();
      void live.refresh();
    }
  }

  const title = (s: Snapshot) => s.label || '未命名快照';
  const when = (ms: number) => new Date(ms).toLocaleString('zh-CN', { hour12: false });
  const file = (p: string) => p.split('/').at(-1) ?? p;

  function take() {
    const l = label.trim();
    void run('拍快照', () => call('take_snapshot', { path: { name }, body: { label: l || null } }), `已拍快照${l ? `「${l}」` : ''}。`).then(() => (label = ''));
  }
  function revert(s: Snapshot) {
    if (!confirm(`把 ${name} 回滚到「${title(s)}」（${when(s.created)}）？\n\n磁盘和固件状态（UEFI 变量、TPM）回到拍快照时的样子，之后写进去的内容全部丢失，不能撤销。快照本身保留。`)) return;
    void run('回滚', () => call('revert_snapshot', { path: { name, id: s.id } }), `已回滚到「${title(s)}」。`);
  }
  function remove(s: Snapshot) {
    if (!confirm(`删除快照「${title(s)}」（${when(s.created)}）？删除后不能再回滚到它，磁盘里的数据不受影响。`)) return;
    void run('删除', () => call('delete_snapshot', { path: { name, id: s.id } }), `已删除「${title(s)}」。`);
  }
</script>

<div class="pad">
  <section class="panel" aria-labelledby="s-take">
    <h2 id="s-take">拍快照<span class="aside">关机时才能拍、回滚和删除</span></h2>
    <form class="take" onsubmit={(e) => { e.preventDefault(); take(); }}>
      <TextInput size="sm" hideLabel labelText="快照名称" placeholder="名称，如「装好驱动」（可不填）" maxlength={80} bind:value={label} disabled={!stopped || !!busy} />
      <Button kind="primary" size="small" type="submit" disabled={!stopped || !!busy}>{busy === '拍快照' ? '正在拍…' : '拍快照'}</Button>
      <span class="muted">{stopped ? '拍下每块可写的 qcow2 磁盘和固件状态（UEFI 变量、TPM），拍的时候虚拟机不能启动。' : '虚拟机在运行：关机后才能拍、回滚和删除快照。'}</span>
    </form>
    {#if error}<div class="msg bad" role="alert">{error}</div>{/if}
    {#if done}<div class="msg ok" role="status">{done}</div>{/if}
  </section>

  <section class="panel" aria-labelledby="s-list">
    <h2 id="s-list">快照<span class="aside">{list ? `${list.length} 个` : ''}</span></h2>
    {#if list === null}
      <p class="empty">读取中…</p>
    {:else if list.length === 0}
      <p class="empty">还没有快照。</p>
    {:else}
      <div class="scroll">
        <table class="t">
          <thead><tr><th scope="col">名称</th><th scope="col">拍摄时间</th><th scope="col">磁盘</th><th scope="col">状态</th><th scope="col"><span class="sr">操作</span></th></tr></thead>
          <tbody>
            {#each list as s (s.id)}
              <tr>
                <th scope="row" class:unnamed={!s.label}>{title(s)}</th>
                <td class="m">{when(s.created)}</td>
                <td class="m wrap" title={s.disks.join('\n')}>{s.disks.map(file).join('、')}</td>
                <td>{#if s.missing?.length}<span class="warn">{s.missing.map(file).join('、')} 里已经没有它，不能回滚</span>{:else}完整{/if}</td>
                <td class="acts">
                  <Button kind="tertiary" size="small" disabled={!stopped || !!busy || !!s.missing?.length} on:click={() => revert(s)}>回滚…</Button>
                  <Button kind="danger-tertiary" size="small" disabled={!stopped || !!busy} on:click={() => remove(s)}>删除…</Button>
                </td>
              </tr>
            {/each}
          </tbody>
        </table>
      </div>
    {/if}
  </section>
</div>

<style>
  .pad { padding: 12px 16px 16px; display: flex; flex-direction: column; gap: 12px; }
  .take { padding: 10px 12px 12px; display: flex; flex-wrap: wrap; gap: 8px; align-items: center; }
  .take :global(.bx--form-item) { flex: 0 0 300px; }
  .take .muted { flex-basis: 100%; font-size: 12.5px; }
  .msg { margin: 0 12px 12px; padding: 7px 10px; font-size: 12.5px; border: 1px solid; }
  .msg.ok { background: var(--ok-soft); border-color: var(--ok-line); }
  .msg.bad { background: var(--bad-soft); border-color: var(--bad-line); }
  .empty { margin: 0; padding: 12px; color: var(--text-3); font-size: 12.5px; }
  .scroll { overflow-x: auto; }
  .unnamed { color: var(--text-3); }
  .wrap { white-space: normal; word-break: break-all; }
  .warn { color: var(--warn); }
  .acts { display: flex; gap: 6px; justify-content: flex-end; }
  .sr { position: absolute; width: 1px; height: 1px; overflow: hidden; clip: rect(0 0 0 0); }
</style>
