// Typed calls to kilnd through the gateway (`/api/*`), and the gateway's own
// login endpoints (`/auth/*`).

import { operations, type ApiError as ApiErrorBody, type Issue, type Operations } from './types';

export type OpId = keyof Operations;
type Op<K extends OpId> = Operations[K];

/** Whether `T` is `never` (an operation without that part). */
type IsNever<T> = [T] extends [never] ? true : false;

export type CallArgs<K extends OpId> = (IsNever<Op<K>['path']> extends true
  ? { path?: undefined }
  : { path: Op<K>['path'] }) &
  (IsNever<Op<K>['query']> extends true ? { query?: undefined } : { query?: Op<K>['query'] }) &
  (IsNever<Op<K>['body']> extends true ? { body?: undefined } : { body: Op<K>['body'] });

/** An answer other than 2xx, with the daemon's or gateway's error body. */
export class ApiError extends Error {
  constructor(
    readonly status: number,
    readonly code: string,
    message: string,
    /** Problems in a submitted configuration, field by field. */
    readonly issues: Issue[] = [],
  ) {
    super(message);
    this.name = 'ApiError';
  }

  /** The browser is not logged in (any more). */
  get unauthorized(): boolean {
    return this.status === 401;
  }
}

type Entry = { method: string; path: string; body?: string; stream?: boolean };

/** The URL of an operation, with its path and query parameters filled in. */
export function url<K extends OpId>(id: K, args: CallArgs<K>): string {
  const op: Entry = operations[id];
  const params = (args.path ?? {}) as Record<string, string | number>;
  const path = op.path.replace(/\{(\w+)\}/g, (_, name: string) => {
    const v = params[name];
    if (v === undefined) throw new Error(`${id}: path parameter ${name} missing`);
    return encodeURIComponent(String(v));
  });
  const query = new URLSearchParams();
  for (const [k, v] of Object.entries((args.query ?? {}) as Record<string, unknown>)) {
    if (v !== undefined && v !== null) query.set(k, String(v));
  }
  const qs = query.toString();
  return `/api${path}${qs ? `?${qs}` : ''}`;
}

/** Calls an operation and returns its answer. */
export async function call<K extends OpId>(
  id: K,
  ...rest: IsNever<Op<K>['path']> extends true
    ? IsNever<Op<K>['body']> extends true
      ? [args?: CallArgs<K>]
      : [args: CallArgs<K>]
    : [args: CallArgs<K>]
): Promise<Op<K>['ok']> {
  const args = (rest[0] ?? {}) as CallArgs<K>;
  const op: Entry = operations[id];
  const init: RequestInit = { method: op.method, credentials: 'same-origin', headers: {} };
  if (op.body !== undefined) {
    const body = (args as { body: unknown }).body;
    init.body = op.body === 'application/json' ? JSON.stringify(body) : String(body);
    (init.headers as Record<string, string>)['Content-Type'] = op.body;
  }
  const res = await fetch(url(id, args), init);
  return answer(res) as Promise<Op<K>['ok']>;
}

async function answer(res: Response): Promise<unknown> {
  const text = await res.text();
  let data: unknown = null;
  if (text) {
    try {
      data = JSON.parse(text);
    } catch {
      data = text;
    }
  }
  if (res.ok) return data;
  const body = data as Partial<ApiErrorBody> | null;
  throw new ApiError(
    res.status,
    body?.code ?? `http_${res.status}`,
    body?.message ?? (typeof data === 'string' && data ? data : `HTTP ${res.status}`),
    body?.issues ?? [],
  );
}

/** Logs this browser in with the gateway token; false when it is wrong. */
export async function login(token: string): Promise<boolean> {
  const res = await fetch('/auth/login', {
    method: 'POST',
    credentials: 'same-origin',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ token: token.trim() }),
  });
  if (res.status === 401) return false;
  if (!res.ok) await answer(res);
  return true;
}

export async function logout(): Promise<void> {
  await fetch('/auth/logout', { method: 'POST', credentials: 'same-origin' });
}

export async function loggedIn(): Promise<boolean> {
  const res = await fetch('/auth/session', { credentials: 'same-origin' });
  const data = (await answer(res)) as { authenticated?: boolean };
  return data.authenticated === true;
}
