// What every page shares: the VM list with live states (from
// `GET /v1/events`), the daemon's identity, and whether it is reachable.

import { ApiError, call, loggedIn } from './api/client';
import type { LogEntry, Peer, StatsSample, VersionInfo, VmState, VmSummary } from './api/types';

export type Link = 'connecting' | 'up' | 'down';

class Live {
  vms: VmSummary[] = $state([]);
  version: VersionInfo | null = $state(null);
  peer: Peer | null = $state(null);
  link: Link = $state('connecting');
  /** When the VM list was last read. */
  updated: Date | null = $state(null);
  /** Set when the session ran out; the shell goes back to the login page. */
  loggedOut = $state(false);
  /** kilnd's event log, oldest first, kept up to date by the event stream. */
  log: LogEntry[] = $state([]);
  /** Monitoring samples, oldest first: the last 10 minutes. */
  stats: StatsSample[] = $state.raw([]);
  /** Milliseconds between samples. */
  statsInterval = $state(2000);

  #events: EventSource | null = null;

  start(): void {
    this.#connect();
    void this.refresh();
    void call('version').then((v) => (this.version = v), () => {});
    void call('whoami').then((p) => (this.peer = p), () => {});
  }

  stop(): void {
    this.#events?.close();
    this.#events = null;
  }

  async #loadStats(): Promise<void> {
    try {
      const h = await call('stats_history');
      this.statsInterval = h.interval_ms;
      // Keep samples that arrived on the stream meanwhile.
      const last = h.samples.at(-1)?.time ?? 0;
      this.stats = [...h.samples, ...this.stats.filter((s) => s.time > last)].slice(-STATS_KEPT);
    } catch {
      // The stream fills it in.
    }
  }

  async refresh(): Promise<void> {
    try {
      const [vms, log] = await Promise.all([call('list_vms'), call('event_log', { query: { limit: LOG_KEPT } })]);
      this.vms = vms;
      this.#merge(log);
      this.updated = new Date();
    } catch (e) {
      this.#failed(e);
    }
  }

  /** Entries about `vm`, or all, newest first. */
  recent(vm?: string, limit = LOG_KEPT): LogEntry[] {
    const out: LogEntry[] = [];
    for (let i = this.log.length - 1; i >= 0 && out.length < limit; i--) {
      const e = this.log[i]!;
      if (vm === undefined || e.vm === vm) out.push(e);
    }
    return out;
  }

  #merge(entries: LogEntry[]): void {
    const last = this.log.at(-1)?.seq ?? 0;
    // A lower sequence than ours means kilnd restarted: start over.
    const restarted = entries.length > 0 && entries.at(-1)!.seq < last;
    const base = restarted ? [] : this.log;
    const fresh = entries.filter((e) => restarted || e.seq > last);
    if (!restarted && fresh.length === 0) return;
    this.log = [...base, ...fresh].slice(-LOG_KEPT);
  }

  state(name: string): VmState {
    return this.vms.find((v) => v.name === name)?.state ?? 'stopped';
  }

  #connect(): void {
    const es = new EventSource('/api/v1/events');
    this.#events = es;
    es.addEventListener('open', () => {
      this.link = 'up';
      // Changes made while the stream was down are not replayed.
      void this.refresh();
      void this.#loadStats();
    });
    es.addEventListener('state', (e) => {
      const { vm, state } = JSON.parse((e as MessageEvent<string>).data) as { vm: string; state: VmState };
      const known = this.vms.find((v) => v.name === vm);
      if (known) known.state = state;
      else void this.refresh();
      this.updated = new Date();
    });
    es.addEventListener('log', (e) => {
      const entry = JSON.parse((e as MessageEvent<string>).data) as LogEntry;
      this.#merge([entry]);
      // A configuration was created, saved or deleted: the list may differ.
      if (entry.message.startsWith('配置：')) void this.refresh();
    });
    es.addEventListener('stats', (e) => {
      const s = JSON.parse((e as MessageEvent<string>).data) as StatsSample;
      this.stats = [...this.stats, s].slice(-STATS_KEPT);
    });
    es.addEventListener('error', () => {
      this.link = 'down';
      // EventSource retries on its own, but not after a 401: find out which.
      void loggedIn().then(
        (ok) => {
          if (!ok) {
            this.stop();
            this.loggedOut = true;
          }
        },
        () => {},
      );
    });
  }

  #failed(e: unknown): void {
    if (e instanceof ApiError && e.unauthorized) {
      this.stop();
      this.loggedOut = true;
    } else {
      this.link = 'down';
    }
  }
}

const LOG_KEPT = 500;
const STATS_KEPT = 300;

export const live = new Live();

export const STATE_LABEL: Record<VmState, string> = {
  stopped: '已停止',
  starting: '启动中',
  running: '运行中',
  paused: '已暂停',
  shutting_down: '关机中',
  stopping: '停止中',
  lost: '失联',
};
