/**
 * Docs with edits the server has not acknowledged yet, kept across restarts.
 * On startup the app re-attaches these so offline edits reach the server even
 * if their page is never opened again.
 */
export interface DirtyStore {
  all(): Map<string, number>;
  has(oid: string): boolean;
  add(oid: string, kind: number): void;
  delete(oid: string): void;
}

export class MemoryDirtyStore implements DirtyStore {
  private map = new Map<string, number>();
  all() {
    return new Map(this.map);
  }
  has(oid: string) {
    return this.map.has(oid);
  }
  add(oid: string, kind: number) {
    this.map.set(oid, kind);
  }
  delete(oid: string) {
    this.map.delete(oid);
  }
}

/**
 * Kept in localStorage under `key` (one key per workspace). Written once per
 * tick, not once per change: an import marks thousands of new docs dirty, and
 * rewriting the whole set for each made it quadratic.
 */
export class LocalDirtyStore implements DirtyStore {
  private map: Map<string, number>;
  private saving = false;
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
    if (this.saving) return;
    this.saving = true;
    queueMicrotask(() => {
      this.saving = false;
      this.storage.setItem(this.key, JSON.stringify(Object.fromEntries(this.map)));
    });
  }
  all() {
    return new Map(this.map);
  }
  has(oid: string) {
    return this.map.has(oid);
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
