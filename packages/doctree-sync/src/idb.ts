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

/** Browser storage: one IndexedDB object store of {oid, data} rows, in insertion order. */
export class IdbDocStore implements DocStore {
  private db: Promise<IDBDatabase>;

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

  async load(oid: string): Promise<StoredUpdate[]> {
    const db = await this.db;
    const index = db.transaction(STORE).objectStore(STORE).index("oid");
    // Rows come ordered by primary key within one oid: insertion order.
    const [keys, rows] = await Promise.all([
      request(index.getAllKeys(IDBKeyRange.only(oid))),
      request(index.getAll(IDBKeyRange.only(oid))),
    ]);
    return (rows as Array<{ data: Uint8Array }>).map((r, i) => ({ key: keys[i] as number, data: r.data }));
  }

  async append(oid: string, update: Uint8Array): Promise<number> {
    const db = await this.db;
    const tx = db.transaction(STORE, "readwrite");
    const key = request(tx.objectStore(STORE).add({ oid, data: update }));
    await done(tx);
    return (await key) as number;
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
