/**
 * Durable local storage for Yjs docs. Each doc is a list of updates; `compact`
 * replaces the list with one merged state. Implemented by the browser
 * (IndexedDB) and by the Tauri shell (SQLite).
 */
export interface DocStore {
  /** The stored updates for a doc, oldest first. Empty for an unknown doc. */
  load(oid: string): Promise<Uint8Array[]>;
  /** Append one update. Durable when the promise resolves. */
  append(oid: string, update: Uint8Array): Promise<void>;
  /** Replace a doc's updates with one merged state. */
  compact(oid: string, state: Uint8Array): Promise<void>;
  /** Forget a doc entirely. */
  remove(oid: string): Promise<void>;
}

/** In-memory store, for tests and for running without persistence. */
export class MemoryDocStore implements DocStore {
  private docs = new Map<string, Uint8Array[]>();
  async load(oid: string) {
    return [...(this.docs.get(oid) ?? [])];
  }
  async append(oid: string, update: Uint8Array) {
    const list = this.docs.get(oid) ?? [];
    list.push(update);
    this.docs.set(oid, list);
  }
  async compact(oid: string, state: Uint8Array) {
    this.docs.set(oid, [state]);
  }
  async remove(oid: string) {
    this.docs.delete(oid);
  }
  /** Number of stored entries for a doc (tests). */
  size(oid: string) {
    return this.docs.get(oid)?.length ?? 0;
  }
}
