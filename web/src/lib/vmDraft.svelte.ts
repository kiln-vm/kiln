// The configuration of one VM while it is being edited. Every config page
// of the VM (处理器, 内存, 存储…, and the TOML text) edits this one draft,
// so changes made on several pages are reviewed and saved together.

import { ApiError, call } from './api/client';
import type { Issue, TextEdit, VmDocument, VmSpec, KeyPart } from './api/types';
import { router } from './router.svelte';

function describe(e: unknown): string {
  if (e instanceof ApiError && e.issues.length) {
    return e.issues.map((i) => `${i.path ? `${i.path}：` : ''}${i.message}`).join('；');
  }
  return e instanceof Error ? e.message : String(e);
}

export class VmDraft {
  readonly name: string;
  /** The stored document the draft started from. */
  base = $state<VmDocument | null>(null);
  /** The edited TOML text. */
  text = $state('');
  /** The edited configuration, parsed; the last valid one while `issues` has errors. */
  spec = $state<VmSpec | null>(null);
  issues = $state<Issue[]>([]);
  busy = $state(false);
  saving = $state(false);
  reviewing = $state(false);
  error = $state('');
  /** The file changed on disk since the draft started. */
  conflict = $state(false);
  notice = $state('');

  constructor(name: string) {
    this.name = name;
  }

  get dirty(): boolean {
    return this.base !== null && this.text !== this.base.text;
  }

  /** Takes the stored document, unless there are unsaved edits. */
  take(doc: VmDocument): void {
    if (this.base && this.dirty) return;
    if (this.base && this.base.revision === doc.revision && this.base.text === doc.text) return;
    this.#reset(doc);
  }

  #reset(doc: VmDocument): void {
    this.base = doc;
    this.text = doc.text;
    this.spec = doc.spec ?? null;
    this.issues = doc.issues ?? [];
  }

  /** Field edits, applied by kilnd to the text so comments stay. */
  async edit(edits: TextEdit[]): Promise<void> {
    this.busy = true;
    this.error = '';
    this.notice = '';
    try {
      const r = await call('edit_text', { body: { text: this.text, edits } });
      this.text = r.text;
      if (r.spec) this.spec = r.spec;
      this.issues = r.issues ?? [];
    } catch (e) {
      this.error = describe(e);
    } finally {
      this.busy = false;
    }
  }

  /** Re-reads the typed TOML text (after editing it by hand). */
  /** Sets one setting; `''`, `null` or a value equal to `dflt` removes it. */
  set(path: KeyPart[], value: unknown, dflt?: unknown): void {
    void this.edit([{ path, value: value === '' || value === null || value === undefined || value === dflt ? null : value }]);
  }

  async parse(): Promise<boolean> {
    await this.edit([]);
    return !this.error;
  }

  revert(): void {
    if (!this.base) return;
    this.#reset(this.base);
    this.error = '';
    this.conflict = false;
    this.reviewing = false;
  }

  async reload(): Promise<VmDocument | null> {
    try {
      const d = await call('get_vm', { path: { name: this.name } });
      this.#reset(d);
      this.error = '';
      this.conflict = false;
      this.reviewing = false;
      return d;
    } catch (e) {
      this.error = describe(e);
      return null;
    }
  }

  async save(running: boolean): Promise<VmDocument | null> {
    if (!this.base) return null;
    this.saving = true;
    this.error = '';
    this.conflict = false;
    try {
      const d = await call('put_vm', {
        path: { name: this.name },
        query: { revision: this.base.revision },
        body: this.text,
      });
      this.#reset(d);
      this.reviewing = false;
      this.notice = running ? '已保存。虚拟机正在运行，下次启动时生效。' : '已保存。';
      return d;
    } catch (e) {
      this.reviewing = false;
      if (e instanceof ApiError && e.code === 'config_changed') this.conflict = true;
      this.error = describe(e);
      return null;
    } finally {
      this.saving = false;
    }
  }

  /** Asks before leaving the VM's pages with unsaved edits. Returns the cleanup. */
  guard(): () => void {
    const own = `/vms/${encodeURIComponent(this.name)}`;
    // Moving between this VM's pages keeps the draft; leaving the VM asks.
    router.guard = (to) =>
      to === own ||
      to.startsWith(`${own}/`) ||
      !this.dirty ||
      confirm(`${this.name} 的配置有没保存的改动，离开会丢掉这些改动。离开吗？`);
    const unload = (e: BeforeUnloadEvent) => {
      if (this.dirty) e.preventDefault();
    };
    addEventListener('beforeunload', unload);
    return () => {
      router.guard = null;
      removeEventListener('beforeunload', unload);
    };
  }
}
