/**
 * Doctree's sync engine (Phase 2). For now: the storage interface that both the
 * browser (IndexedDB) and Tauri (SQLite) adapters implement in Phase 1.
 */
export interface DocStore {
  /** The stored state plus any updates appended since, in order. */
  load(oid: string): Promise<Uint8Array[]>;
  /** Append one Yjs update for a doc. Must be durable when the promise resolves. */
  append(oid: string, update: Uint8Array): Promise<void>;
  /** Replace a doc's stored updates with one merged state. */
  compact(oid: string, state: Uint8Array): Promise<void>;
}

export { CollabKind } from "@doctree/model";
