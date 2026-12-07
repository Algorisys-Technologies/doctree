import type { DocStore } from "./store";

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

  async load(oid: string): Promise<Uint8Array[]> {
    const db = await this.db;
    const index = db.transaction(STORE).objectStore(STORE).index("oid");
    // The index returns rows ordered by primary key within one oid: insertion order.
    const rows = await request(index.getAll(IDBKeyRange.only(oid)));
    return (rows as Array<{ data: Uint8Array }>).map((r) => r.data);
  }

  async append(oid: string, update: Uint8Array): Promise<void> {
    const db = await this.db;
    const tx = db.transaction(STORE, "readwrite");
    tx.objectStore(STORE).add({ oid, data: update });
    await done(tx);
  }

  async compact(oid: string, state: Uint8Array): Promise<void> {
    const db = await this.db;
    const tx = db.transaction(STORE, "readwrite");
    const store = tx.objectStore(STORE);
    const keys = await request(store.index("oid").getAllKeys(IDBKeyRange.only(oid)));
    for (const key of keys) store.delete(key);
    store.add({ oid, data: state });
    await done(tx);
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
