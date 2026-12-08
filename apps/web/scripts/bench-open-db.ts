// Dev tool: time opening every row of a database from an empty device, as the
// app does. Usage: bun apps/web/scripts/bench-open-db.ts <email> <password> <workspace> <database>
import * as Y from "yjs";
import { CollabKind, Database } from "@doctree/model";
import { SyncClient } from "@doctree/sync";

const [email, password, ws, dbId] = process.argv.slice(2);
const API = "http://127.0.0.1:8730/api";
const res = await fetch(`${API}/auth/login`, {
  method: "POST",
  headers: { "content-type": "application/json" },
  body: JSON.stringify({ email, password }),
});
const me = (await res.json()) as { access_token: string };
const client = new SyncClient({
  url: `ws://127.0.0.1:8730/api/workspaces/${ws}/sync`,
  token: async () => me.access_token,
  onNotice: (n) => console.log("notice", n.code, n.message),
});
// Count the updates the client sends: opening docs should send none.
let sent = 0;
const proto = SyncClient.prototype as unknown as {
  sendUpdate(d: unknown, u: Uint8Array): void;
};
const sendUpdate = proto.sendUpdate;
proto.sendUpdate = function (d, u) {
  sent++;
  return sendUpdate.call(this, d, u);
};
const t0 = performance.now();
const dbDoc = new Y.Doc();
await client.attach(dbId!, CollabKind.Database, dbDoc).synced;
const t1 = performance.now();
const ids = new Database(dbDoc).rowIds();
const docs = ids.map(() => new Y.Doc());
await Promise.all(
  ids.map((id, i) => client.attach(id, CollabKind.Row, docs[i]!).synced),
);
const t2 = performance.now();
const filled = docs.filter((d) => d.getMap("cells").size > 0).length;
console.log(
  `database doc ${(t1 - t0).toFixed(0)} ms; ${ids.length} rows (${filled} filled) in ${(t2 - t1).toFixed(0)} ms; ${sent} updates sent`,
);
client.close();
