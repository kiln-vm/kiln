import { afterEach, describe, expect, it, vi } from 'vitest';
import { ApiError, call, url } from './client';

afterEach(() => vi.unstubAllGlobals());

function respond(status: number, body: unknown) {
  const fetch = vi.fn(async () => new Response(body === undefined ? null : JSON.stringify(body), { status }));
  vi.stubGlobal('fetch', fetch);
  return fetch;
}

describe('url', () => {
  it('fills path parameters, escaped', () => {
    expect(url('detach_usb', { path: { name: 'win 11', id: 'kiln-usb/1' } })).toBe(
      '/api/v1/vms/win%2011/usb/kiln-usb%2F1',
    );
  });

  it('adds query parameters that are set', () => {
    expect(url('shutdown_vm', { path: { name: 'win11' }, query: { timeout: 30 } })).toBe(
      '/api/v1/vms/win11/shutdown?timeout=30',
    );
    expect(url('shutdown_vm', { path: { name: 'win11' }, query: {} })).toBe('/api/v1/vms/win11/shutdown');
  });
});

describe('call', () => {
  it('sends JSON bodies and parses the answer', async () => {
    const fetch = respond(200, { vm: 'win11', saved: false, placement: {} });
    const out = await call('adjust_vm', { path: { name: 'win11' }, body: { save: false } });
    expect(out.vm).toBe('win11');
    const [u, init] = fetch.mock.calls[0] as unknown as [string, RequestInit];
    expect(u).toBe('/api/v1/vms/win11/adjust');
    expect(init.method).toBe('POST');
    expect(init.body).toBe('{"save":false}');
    expect((init.headers as Record<string, string>)['Content-Type']).toBe('application/json');
  });

  it('sends TOML as text', async () => {
    const fetch = respond(200, { ok: true });
    await call('plan_text', { body: 'name = "x"\n' });
    const [, init] = fetch.mock.calls[0] as unknown as [string, RequestInit];
    expect(init.body).toBe('name = "x"\n');
    expect((init.headers as Record<string, string>)['Content-Type']).toBe('application/toml');
  });

  it('turns error bodies into ApiError', async () => {
    respond(409, { code: 'vm_not_running', message: '虚拟机 win11 没有在运行' });
    const err = await call('pause_vm', { path: { name: 'win11' } }).catch((e: unknown) => e);
    expect(err).toBeInstanceOf(ApiError);
    expect((err as ApiError).status).toBe(409);
    expect((err as ApiError).code).toBe('vm_not_running');
    expect((err as ApiError).message).toBe('虚拟机 win11 没有在运行');
  });

  it('marks 401 as unauthorized', async () => {
    respond(401, { code: 'unauthorized', message: 'log in first' });
    const err = (await call('list_vms').catch((e: unknown) => e)) as ApiError;
    expect(err.unauthorized).toBe(true);
  });
});
