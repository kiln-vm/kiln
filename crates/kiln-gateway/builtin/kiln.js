// Built-in gateway page: log in with the token, then show kilnd's status.
'use strict';

const $ = (id) => document.getElementById(id);

async function api(method, path, body) {
  const res = await fetch(path, {
    method,
    headers: body ? { 'Content-Type': 'application/json' } : {},
    body: body ? JSON.stringify(body) : undefined,
    credentials: 'same-origin',
  });
  let data = null;
  try { data = await res.json(); } catch { /* 204 or non-JSON */ }
  return { ok: res.ok, status: res.status, data };
}

async function login(token) {
  const r = await api('POST', '/auth/login', { token });
  return r.ok;
}

function show(section) {
  $('login').hidden = section !== 'login';
  $('status').hidden = section !== 'status';
}

function put(id, text, cls) {
  const el = $(id);
  el.textContent = text;
  el.className = cls || '';
}

async function loadStatus() {
  show('status');
  const [h, v, p] = await Promise.all([
    api('GET', '/api/v1/health'),
    api('GET', '/api/v1/version'),
    api('GET', '/api/v1/whoami'),
  ]);
  if (h.status === 401) return show('login');
  if (h.ok) put('s-health', '运行中', 'ok');
  else put('s-health', (h.data && h.data.message) || `不可用 (${h.status})`, 'bad');
  put('s-version', v.ok ? `${v.data.name} ${v.data.version} · API ${v.data.api_version}` : '—');
  put('s-peer', p.ok ? `uid ${p.data.uid} · ${p.data.authorized_by}` : '—');
}

async function start() {
  // A login link carries the token in the fragment, which never reaches the
  // server or its logs; drop it from the address bar straight away.
  const m = location.hash.match(/token=([A-Za-z0-9_-]+)/);
  if (m) {
    history.replaceState(null, '', location.pathname + location.search);
    await login(m[1]);
  }
  const s = await api('GET', '/auth/session');
  if (s.ok && s.data.authenticated) await loadStatus();
  else show('login');
}

$('login-form').addEventListener('submit', async (e) => {
  e.preventDefault();
  put('login-error', '', 'error');
  if (await login($('token').value)) {
    $('token').value = '';
    await loadStatus();
  } else {
    put('login-error', '令牌无效。', 'error');
  }
});

$('logout').addEventListener('click', async () => {
  await api('POST', '/auth/logout');
  show('login');
});

start();
