import { CollabKind, Database, Row, type CellContext } from "@doctree/model";
import type * as Y from "yjs";
import { createEffect, createSignal, getOwner, on, onCleanup, runWithOwner, type Accessor } from "solid-js";
import { personName, type PageHandle, type Workspace } from "../workspace";

/** Whether a transaction changed anything. */
const changedAnything = (tr: Y.Transaction) => tr.changed.size > 0 || tr.deleteSet.clients.size > 0;

/** Least time (ms) between two re-renders of an open database. */
const BUMP_EVERY = 100;

export interface OpenDatabase {
  /** The database's id (its page's id). */
  id: string;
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
  /**
   * Changes whenever row `id`'s cells may read differently: an edit of the
   * row, or of the fields. With `wide` (for rollups and formulas, which read
   * other rows) also any change here or in a related database. For caching
   * computed cells; not reactive (read `version` for that).
   */
  cellKey(id: string, wide: boolean): string;
  /** How many changes this database and its rows have had (not reactive). */
  changes(): number;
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

  // Change counters, for cellKey.
  let changes = 0;
  let schema = 0;
  const rowChanges = new Map<string, number>();
  db.fields.observeDeep(() => {
    schema++;
    changes++;
  });

  const rows = new Map<string, { handle: PageHandle; row: Row; onUpdate: (tr: Y.Transaction) => void }>();
  let closed = false;
  const syncRows = () => {
    if (closed) return;
    const ids = new Set(db.rowIds());
    for (const id of ids) {
      if (rows.has(id)) continue;
      const h = ws.openCollab(id, CollabKind.Row);
      // "afterTransaction", not "update": we only need to know, and "update"
      // makes Yjs encode every change (all of a row's content when it loads).
      const onUpdate = (tr: Y.Transaction) => {
        if (!changedAnything(tr)) return;
        rowChanges.set(id, (rowChanges.get(id) ?? 0) + 1);
        changes++;
        bump();
      };
      h.doc.on("afterTransaction", onUpdate);
      rows.set(id, { handle: h, row: new Row(h.doc), onUpdate });
    }
    for (const [id, r] of rows) {
      if (ids.has(id)) continue;
      r.handle.doc.off("afterTransaction", r.onUpdate);
      void r.handle.destroy();
      rows.delete(id);
      rowChanges.delete(id);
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
  const onDatabase = (tr: Y.Transaction) => {
    if (!changedAnything(tr)) return;
    changes++;
    syncRows();
    syncRelated();
    bump();
  };
  handle.doc.on("afterTransaction", onDatabase);
  const ready = handle.ready.then(() => {
    syncRows();
    syncRelated();
    bump();
  });

  onCleanup(() => {
    closed = true;
    clearTimeout(timer);
    handle.doc.off("afterTransaction", onDatabase);
    for (const r of rows.values()) {
      r.handle.doc.off("afterTransaction", r.onUpdate);
      void r.handle.destroy();
    }
    rows.clear();
    void handle.destroy();
  });

  const self: OpenDatabase = {
    id: databaseId,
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
    changes: () => changes,
    cellKey(id, wide) {
      const own = `${rowChanges.get(id) ?? 0}:${schema}`;
      if (!wide) return own;
      let all = changes;
      for (const o of related.values()) all += o.changes();
      return `${own}:${all}`;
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
