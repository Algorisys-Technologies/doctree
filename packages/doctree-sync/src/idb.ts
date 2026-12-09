import type { DocStore, StoredUpdate } from "./store";

const STORE = "updates";

function request<T>(req: IDBRequest<T>): Promise<T> {
  return new Promise((resolve, reject) => {
    req.onsuccess = () => resolve(req.result);
    req.onerror = () => reject(req.error);
  });
}

function done(tx: IDBTransaction): Promise<void> {
  return new Promise((resolve, reject) => {
    tx.oncomplete = () => resolve();
    tx.onerror = () => reject(tx.error);
    tx.onabort = () => reject(tx.error);
  });
}

type Pending<T, A> = { arg: A; resolve(v: T): void; reject(e: unknown): void };

/**
 * Browser storage: one IndexedDB object store of {oid, data} rows, in insertion order.
 *
 * Loads asked for in the same tick share one transaction, and so do appends:
 * opening a database opens one doc per row, and an import writes one per row,
 * and a transaction each made that thousands of transactions.
 */
export class IdbDocStore implements DocStore {
  private db: Promise<IDBDatabase>;
  private loads: Array<Pending<StoredUpdate[], string>> = [];
  private appends: Array<Pending<number, { oid: string; update: Uint8Array }>> = [];

  constructor(name = "doctree", factory: IDBFactory = indexedDB) {
    this.db = new Promise((resolve, reject) => {
      const open = factory.open(name, 1);
      open.onupgradeneeded = () => {
        const store = open.result.createObjectStore(STORE, { autoIncrement: true });
        store.createIndex("oid", "oid");
      };
      open.onsuccess = () => resolve(open.result);
      open.onerror = () => reject(open.error);
    });
  }

  load(oid: string): Promise<StoredUpdate[]> {
    return new Promise((resolve, reject) => {
      if (this.loads.push({ arg: oid, resolve, reject }) === 1) queueMicrotask(() => void this.flushLoads());
    });
  }

  private async flushLoads() {
    const batch = this.loads;
    this.loads = [];
    try {
      const db = await this.db;
      const index = db.transaction(STORE).objectStore(STORE).index("oid");
      // Rows come ordered by primary key within one oid: insertion order.
      await Promise.all(
        batch.map(async (p) => {
          try {
            const range = IDBKeyRange.only(p.arg);
            const [keys, rows] = await Promise.all([request(index.getAllKeys(range)), request(index.getAll(range))]);
            p.resolve((rows as Array<{ data: Uint8Array }>).map((r, i) => ({ key: keys[i] as number, data: r.data })));
          } catch (e) {
            p.reject(e);
          }
        }),
      );
    } catch (e) {
      for (const p of batch) p.reject(e);
    }
  }

  /** Resolves once the update is stored (its transaction is done), with its key. */
  append(oid: string, update: Uint8Array): Promise<number> {
    return new Promise((resolve, reject) => {
      if (this.appends.push({ arg: { oid, update }, resolve, reject }) === 1) queueMicrotask(() => void this.flushAppends());
    });
  }

  private async flushAppends() {
    const batch = this.appends;
    this.appends = [];
    try {
      const db = await this.db;
      const tx = db.transaction(STORE, "readwrite");
      const store = tx.objectStore(STORE);
      // Added in the order asked, so each doc's updates keep their order.
      const keys = batch.map((p) => request(store.add({ oid: p.arg.oid, data: p.arg.update })));
      await done(tx);
      const got = await Promise.all(keys);
      batch.forEach((p, i) => p.resolve(got[i] as number));
    } catch (e) {
      for (const p of batch) p.reject(e);
    }
  }

  async compact(oid: string, state: Uint8Array, replaces: number[]): Promise<number> {
    const db = await this.db;
    const tx = db.transaction(STORE, "readwrite");
    const store = tx.objectStore(STORE);
    for (const key of replaces) store.delete(key);
    const key = request(store.add({ oid, data: state }));
    await done(tx);
    return (await key) as number;
  }

  async remove(oid: string): Promise<void> {
    const db = await this.db;
    const tx = db.transaction(STORE, "readwrite");
    const store = tx.objectStore(STORE);
    const keys = await request(store.index("oid").getAllKeys(IDBKeyRange.only(oid)));
    for (const key of keys) store.delete(key);
    await done(tx);
  }
}
