// Dev tool: make a workspace with one large database, through the real sync
// client. Usage: bun apps/web/scripts/seed-big-db.ts [rows]   (server on :8730)
import * as Y from "yjs";
import { CollabKind, Database, Folder, Row } from "@doctree/model";
import { SyncClient } from "@doctree/sync";

const N = Number(process.argv[2] ?? 3000);
const API = "http://127.0.0.1:8730/api";
const email = `big-${Date.now()}@test.doctree`;
const password = "big-database-1";
const res = await fetch(`${API}/auth/signup`, {
  method: "POST",
  headers: { "content-type": "application/json" },
  body: JSON.stringify({ email, password, name: "Big" }),
});
const me = (await res.json()) as {
  access_token: string;
  new_workspace: string;
  user: { id: string };
};
const ws = me.new_workspace;
const client = new SyncClient({
  url: `ws://127.0.0.1:8730/api/workspaces/${ws}/sync`,
  token: async () => me.access_token,
});
const open = async (oid: string, kind: number) => {
  const doc = new Y.Doc();
  await client.attach(oid, kind, doc).synced;
  return doc;
};
const folderDoc = await open(ws, CollabKind.Folder);
const folder = new Folder(folderDoc, ws);
const top = folder.children.get(ws)?.toArray() ?? [];
const parent = top.find((id) => folder.meta(id)?.kind === "space") ?? ws;
const dbId = folder.addPage(
  parent,
  { name: `Big (${N} rows)`, kind: "database" },
  me.user.id,
);
const db = new Database(await open(dbId, CollabKind.Database));
const t0 = performance.now();
const rowIds = db.init(me.user.id, { rows: N });
const name = db.primaryField()!.id;
const status = db.fieldByName("Status")!;
const amount = db.addField("Amount", "number");
for (let i = 0; i < rowIds.length; i++) {
  const doc = new Y.Doc();
  const h = client.attach(rowIds[i]!, CollabKind.Row, doc);
  const row = new Row(doc);
  doc.transact(() => {
    row.set(name, `Task ${i + 1}`);
    row.set(status.id, status.options![i % 3]!.id);
    row.set(amount, (i * 37) % 1000);
  });
  await client.whenAcked(rowIds[i]!);
  h.detach();
}
await client.whenAcked(dbId);
await client.whenAcked(ws);
console.log(`${N} rows in ${((performance.now() - t0) / 1000).toFixed(1)} s`);
console.log(JSON.stringify({ email, password, workspace: ws, database: dbId }));
client.close();
