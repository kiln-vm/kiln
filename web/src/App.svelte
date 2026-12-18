<script lang="ts">
  import { onMount } from 'svelte';
  import { loggedIn, login } from './lib/api/client';
  import Login from './Login.svelte';
  import Shell from './Shell.svelte';

  let state: 'checking' | 'login' | 'in' = $state('checking');

  onMount(async () => {
    // A login link carries the token in the fragment, which never reaches the
    // server or its logs; take it out of the address bar straight away.
    const m = location.hash.match(/token=([A-Za-z0-9_-]+)/);
    if (m) {
      history.replaceState(null, '', location.pathname + location.search);
      await login(m[1]!).catch(() => false);
    }
    state = (await loggedIn().catch(() => false)) ? 'in' : 'login';
  });
</script>

{#if state === 'login'}
  <Login onlogin={() => (state = 'in')} />
{:else if state === 'in'}
  <Shell onlogout={() => (state = 'login')} />
{/if}
