import { CollabKind, Database } from "@doctree/model";
import type { Workspace } from "../workspace";

/** Add a database page under `parentId`, set up with a default grid. Returns its id at once; set-up finishes in the background. */
export function createDatabasePage(ws: Workspace, parentId: string, name = ""): { id: string; ready: Promise<void> } {
  const id = ws.folder.addPage(parentId, { name, kind: "database" }, ws.userId);
  const ready = (async () => {
    const h = ws.openCollab(id, CollabKind.Database, { fresh: true });
    await h.ready;
    const db = new Database(h.doc);
    if (db.isEmpty) db.init(ws.userId);
    await h.destroy();
  })();
  return { id, ready };
}
