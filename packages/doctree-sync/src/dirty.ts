/**
 * Docs with edits the server has not acknowledged yet, kept across restarts.
 * On startup the app re-attaches these so offline edits reach the server even
 * if their page is never opened again.
 */
export interface DirtyStore {
  all(): Map<string, number>;
  add(oid: string, kind: number): void;
  delete(oid: string): void;
}

export class MemoryDirtyStore implements DirtyStore {
  private map = new Map<string, number>();
  all() {
    return new Map(this.map);
  }
  add(oid: string, kind: number) {
    this.map.set(oid, kind);
  }
  delete(oid: string) {
    this.map.delete(oid);
  }
}

/** Kept in localStorage under `key` (one key per workspace). */
export class LocalDirtyStore implements DirtyStore {
  private map: Map<string, number>;
  constructor(
    private key: string,
    private storage: Storage = localStorage,
  ) {
    let saved: Record<string, number> = {};
    try {
      saved = JSON.parse(storage.getItem(key) ?? "{}") as Record<string, number>;
    } catch {
      /* a corrupt entry only costs a resync */
    }
    this.map = new Map(Object.entries(saved));
  }
  private save() {
    this.storage.setItem(this.key, JSON.stringify(Object.fromEntries(this.map)));
  }
  all() {
    return new Map(this.map);
  }
  add(oid: string, kind: number) {
    if (this.map.get(oid) === kind) return; // called on every keystroke: write only on change
    this.map.set(oid, kind);
    this.save();
  }
  delete(oid: string) {
    if (this.map.delete(oid)) this.save();
  }
}
