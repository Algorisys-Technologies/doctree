/**
 * Durable local storage for Yjs docs. Each doc is a list of updates; `compact`
 * replaces the list with one merged state. Implemented by the browser
 * (IndexedDB) and by the Tauri shell (SQLite).
 */
/** One stored update and its row key (increasing in insertion order). */
export interface StoredUpdate {
  key: number;
  data: Uint8Array;
}

/**
 * Durable storage for Yjs docs as a log of updates. Several tabs may share one
 * store, so compaction replaces only rows the caller has merged and never a
 * row another tab wrote in the meantime.
 */
export interface DocStore {
  /** The stored updates for a doc, oldest first. Empty for an unknown doc. */
  load(oid: string): Promise<StoredUpdate[]>;
  /** Append one update. Durable when the promise resolves; returns its key. */
  append(oid: string, update: Uint8Array): Promise<number>;
  /** Replace the rows `replaces` (all folded into `state`) with one row holding `state`. */
  compact(oid: string, state: Uint8Array, replaces: number[]): Promise<number>;
  /** Forget a doc entirely. */
  remove(oid: string): Promise<void>;
}

/** In-memory store, for tests and for running without persistence. */
export class MemoryDocStore implements DocStore {
  private docs = new Map<string, StoredUpdate[]>();
  private next = 1;
  async load(oid: string) {
    return [...(this.docs.get(oid) ?? [])];
  }
  async append(oid: string, update: Uint8Array) {
    const key = this.next++;
    this.docs.set(oid, [...(this.docs.get(oid) ?? []), { key, data: update }]);
    return key;
  }
  async compact(oid: string, state: Uint8Array, replaces: number[]) {
    const gone = new Set(replaces);
    const key = this.next++;
    const kept = (this.docs.get(oid) ?? []).filter((r) => !gone.has(r.key));
    this.docs.set(oid, [...kept, { key, data: state }].sort((a, b) => a.key - b.key));
    return key;
  }
  async remove(oid: string) {
    this.docs.delete(oid);
  }
  /** Number of stored entries for a doc (tests). */
  size(oid: string) {
    return this.docs.get(oid)?.length ?? 0;
  }
}
