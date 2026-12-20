<script lang="ts">
  import { Button, PasswordInput } from 'carbon-components-svelte';
  import { login } from './lib/api/client';
  import Logo from './lib/ui/Logo.svelte';

  let { onlogin }: { onlogin: () => void } = $props();

  let token = $state('');
  let error = $state('');
  let busy = $state(false);

  async function submit(e: SubmitEvent) {
    e.preventDefault();
    busy = true;
    error = '';
    try {
      if (await login(token)) {
        token = '';
        onlogin();
      } else {
        error = '令牌不对。';
      }
    } catch (err) {
      error = `登录失败：${err instanceof Error ? err.message : String(err)}`;
    } finally {
      busy = false;
    }
  }
</script>

<div class="page">
  <header class="top">
    <Logo />
    <span class="name">Kiln</span>
    <span class="sub">虚拟机管理</span>
  </header>
  <main>
    <section class="panel" aria-labelledby="login-title">
      <h2 id="login-title">登录</h2>
      <form onsubmit={submit}>
        <p class="muted">
          在宿主机终端运行 <code class="m">kiln-gateway login-url</code>，打开它给出的链接就会自动登录；也可以把令牌粘贴到下面。
        </p>
        <PasswordInput id="token" labelText="令牌" autocomplete="off" spellcheck="false" required bind:value={token}
          hidePasswordLabel="隐藏" showPasswordLabel="显示" />
        {#if error}<p class="error" role="alert">{error}</p>{/if}
        <div class="actions">
          <Button kind="primary" size="small" type="submit" disabled={busy || !token.trim()}>登录</Button>
        </div>
      </form>
    </section>
  </main>
</div>

<style>
  .page { min-height: 100vh; display: flex; flex-direction: column; }
  .top {
    display: flex; align-items: center; gap: 8px; min-height: 40px; padding: 0 14px;
    background: var(--top); color: var(--top-text);
  }
  .name { font-weight: 600; letter-spacing: 0.02em; }
  .sub { color: var(--top-text-2); }
  main { flex: 1; display: flex; justify-content: center; align-items: flex-start; padding: 80px 16px; }
  section { width: 440px; max-width: 100%; }
  form { padding: 12px; display: flex; flex-direction: column; gap: 8px; }
  p { margin: 0 0 4px; }
  code { background: var(--panel-head); border: 1px solid var(--line-faint); padding: 0 4px; font-size: 12px; }
  .error { color: var(--bad); }
  .actions { display: flex; justify-content: flex-end; }
</style>
