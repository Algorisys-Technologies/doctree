import { CollabKind, Database, Row, type CellContext } from "@doctree/model";
import { createEffect, createSignal, getOwner, on, onCleanup, runWithOwner, type Accessor } from "solid-js";
import { personName, type PageHandle, type Workspace } from "../workspace";

/** Least time (ms) between two re-renders of an open database. */
const BUMP_EVERY = 100;

export interface OpenDatabase {
  db: Database;
  /** The database doc is loaded (its rows load as they come). */
  ready: Promise<void>;
  /** Changes on any edit to the database or one of its rows. */
  version: Accessor<number>;
  row(id: string): Row | undefined;
  /** For cells that read other databases (relations, rollups). */
  ctx: CellContext;
  /** Another open database by id (this one, or one a relation points to). */
  other(id: string): OpenDatabase | undefined;
  /** Resolves when the database, its rows and the databases it links to are all loaded. */
  loaded(): Promise<void>;
}

/**
 * Open a database doc and the docs of all its rows, for as long as the calling
 * component lives. Rows that join or leave the database are opened and closed
 * as they do.
 */
export function useDatabase(ws: Workspace, databaseId: string, opts: { related?: boolean } = { related: true }): OpenDatabase {
  const handle = ws.openCollab(databaseId, CollabKind.Database);
  const db = new Database(handle.doc);
  const [version, setVersion] = createSignal(0);
  // Rows change in bursts (a paste; a first sync, which brings every row's
  // doc as its own message). Re-render at most every BUMP_EVERY ms: once at
  // once for a lone edit, and once more when the burst is over. Each render
  // reads every row, so one per row would take minutes for thousands of rows.
  let timer: ReturnType<typeof setTimeout> | undefined;
  let last = -Infinity;
  const bump = () => {
    if (timer !== undefined) return;
    const wait = Math.max(0, last + BUMP_EVERY - performance.now());
    timer = setTimeout(() => {
      timer = undefined;
      last = performance.now();
      setVersion((v) => v + 1);
    }, wait);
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
  // The databases relations point to, opened (one level deep) while this one is.
  const owner = getOwner();
  const related = new Map<string, OpenDatabase>();
  const syncRelated = () => {
    if (closed || !opts.related) return;
    for (const id of db.fields.keys()) {
      const target = db.field(id)?.relation?.databaseId;
      if (!target || target === databaseId || related.has(target)) continue;
      runWithOwner(owner, () => {
        const other = useDatabase(ws, target, { related: false });
        related.set(target, other);
        createEffect(on(other.version, bump, { defer: true }));
      });
    }
  };
  const onDatabase = () => {
    syncRows();
    syncRelated();
    bump();
  };
  handle.doc.on("update", onDatabase);
  const ready = handle.ready.then(() => {
    syncRows();
    syncRelated();
    bump();
  });

  onCleanup(() => {
    closed = true;
    clearTimeout(timer);
    handle.doc.off("update", onDatabase);
    for (const r of rows.values()) {
      r.handle.doc.off("update", bump);
      void r.handle.destroy();
    }
    rows.clear();
    void handle.destroy();
  });

  const self: OpenDatabase = {
    db,
    ready,
    version,
    row: (id) => rows.get(id)?.row,
    other: (id) => (id === databaseId ? self : related.get(id)),
    async loaded() {
      await ready;
      await Promise.all([...rows.values()].map((r) => r.handle.ready));
      await Promise.all([...related.values()].map((o) => o.loaded()));
    },
    ctx: {
      personName: (id) => personName(ws.people(), id),
      database: (id) => {
        const o = id === databaseId ? self : related.get(id);
        return o && { db: o.db, row: o.row };
      },
    },
  };
  return self;
}
