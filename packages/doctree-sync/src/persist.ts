import * as Y from "yjs";
import type { DocStore } from "./store";

/** Transaction origin for updates applied from storage, so they are not written back. */
export const FROM_STORE = Symbol("doctree-store");

export interface PersistedDoc {
  doc: Y.Doc;
  /** Resolves once stored updates are applied. */
  ready: Promise<void>;
  /** Resolves when every update so far is durable. */
  flush(): Promise<void>;
  destroy(): Promise<void>;
}

/**
 * Load a Y.Doc from `store` and keep it saved: every local update is appended,
 * and after `compactAfter` appends the log is merged into one state.
 */
export function openDoc(store: DocStore, oid: string, opts: { compactAfter?: number; doc?: Y.Doc } = {}): PersistedDoc {
  const doc = opts.doc ?? new Y.Doc({ guid: oid });
  const compactAfter = opts.compactAfter ?? 200;
  let appended = 0;
  let queue: Promise<void> = Promise.resolve();
  let loaded = false;
  const early: Uint8Array[] = [];

  // Writes run one at a time, in order.
  const enqueue = (job: () => Promise<void>) => {
    queue = queue.then(job, job);
    return queue;
  };

  const onUpdate = (update: Uint8Array, origin: unknown) => {
    if (origin === FROM_STORE) return;
    if (!loaded) {
      early.push(update); // edits made before loading finished
      return;
    }
    save(update);
  };

  const save = (update: Uint8Array) => {
    enqueue(async () => {
      await store.append(oid, update);
      appended++;
      if (appended >= compactAfter) {
        appended = 0;
        await store.compact(oid, Y.encodeStateAsUpdate(doc));
      }
    });
  };

  doc.on("update", onUpdate);

  const ready = (async () => {
    const updates = await store.load(oid);
    Y.transact(
      doc,
      () => {
        for (const u of updates) Y.applyUpdate(doc, u, FROM_STORE);
      },
      FROM_STORE,
    );
    appended = Math.max(0, updates.length - 1);
    loaded = true;
    for (const u of early.splice(0)) save(u);
  })();

  return {
    doc,
    ready,
    flush: () => ready.then(() => queue),
    async destroy() {
      await ready;
      await queue;
      doc.off("update", onUpdate);
      doc.destroy();
    },
  };
}
