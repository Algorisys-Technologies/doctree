import { expect, test } from "bun:test";
import * as Y from "yjs";
import { addsNothing } from "./redundant";

/** The exchange between a fresh client and a server doc, as SyncClient does it. */
function exchange(server: Y.Doc, client: Y.Doc) {
  const reply = Y.encodeStateAsUpdate(server, Y.encodeStateVector(client));
  Y.applyUpdate(client, reply);
  const missing = Y.encodeStateAsUpdate(client, Y.encodeStateVector(server));
  return { reply, missing };
}

test("deletions the server sent are not sent back", () => {
  const server = new Y.Doc();
  const cells = server.getMap("cells");
  cells.set("a", 1);
  cells.set("a", 2); // overwrites: the first value is deleted
  const { reply, missing } = exchange(server, new Y.Doc());
  expect(missing.length).toBeGreaterThan(2); // Yjs sends the delete set back…
  expect(addsNothing(missing, reply)).toBe(true); // …but it tells the server nothing
  expect(addsNothing(missing, undefined)).toBe(false);
});

test("a deletion made offline is sent", () => {
  const server = new Y.Doc();
  server.getMap("cells").set("a", 1);
  const client = new Y.Doc();
  Y.applyUpdate(client, Y.encodeStateAsUpdate(server));
  client.getMap("cells").delete("a"); // offline
  const { reply, missing } = exchange(server, client);
  expect(addsNothing(missing, reply)).toBe(false);
  Y.applyUpdate(server, missing);
  expect(server.getMap("cells").has("a")).toBe(false);
});

test("content made offline is sent", () => {
  const server = new Y.Doc();
  server.getMap("cells").set("a", 1);
  server.getMap("cells").set("a", 2);
  const client = new Y.Doc();
  Y.applyUpdate(client, Y.encodeStateAsUpdate(server));
  client.getMap("cells").set("b", 3);
  const { reply, missing } = exchange(server, client);
  expect(addsNothing(missing, reply)).toBe(false);
});
