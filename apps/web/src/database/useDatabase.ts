import { CollabKind, Database, Row } from "@doctree/model";
import { createSignal, onCleanup, type Accessor } from "solid-js";
import type { PageHandle, Workspace } from "../workspace";

export interface OpenDatabase {
  db: Database;
  /** The database doc is loaded (its rows load as they come). */
  ready: Promise<void>;
  /** Changes on any edit to the database or one of its rows. */
  version: Accessor<number>;
  row(id: string): Row | undefined;
}

/**
 * Open a database doc and the docs of all its rows, for as long as the calling
 * component lives. Rows that join or leave the database are opened and closed
 * as they do.
 */
export function useDatabase(ws: Workspace, databaseId: string): OpenDatabase {
  const handle = ws.openCollab(databaseId, CollabKind.Database);
  const db = new Database(handle.doc);
  const [version, setVersion] = createSignal(0);
  // Many rows can change in one tick (a paste, a sync): re-render once.
  let queued = false;
  const bump = () => {
    if (queued) return;
    queued = true;
    queueMicrotask(() => {
      queued = false;
      setVersion((v) => v + 1);
    });
  };

  const rows = new Map<string, { handle: PageHandle; row: Row }>();
  let closed = false;
  const syncRows = () => {
    if (closed) return;
    const ids = new Set(db.rowIds());
    for (const id of ids) {
      if (rows.has(id)) continue;
      const h = ws.openCollab(id, CollabKind.Row);
      h.doc.on("update", bump);
      rows.set(id, { handle: h, row: new Row(h.doc) });
    }
    for (const [id, r] of rows) {
      if (ids.has(id)) continue;
      r.handle.doc.off("update", bump);
      void r.handle.destroy();
      rows.delete(id);
    }
  };
  const onDatabase = () => {
    syncRows();
    bump();
  };
  handle.doc.on("update", onDatabase);
  const ready = handle.ready.then(() => {
    syncRows();
    bump();
  });

  onCleanup(() => {
    closed = true;
    handle.doc.off("update", onDatabase);
    for (const r of rows.values()) {
      r.handle.doc.off("update", bump);
      void r.handle.destroy();
    }
    rows.clear();
    void handle.destroy();
  });

  return { db, ready, version, row: (id) => rows.get(id)?.row };
}
