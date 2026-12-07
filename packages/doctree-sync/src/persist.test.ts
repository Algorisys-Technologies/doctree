import { describe, expect, test } from "bun:test";
import "fake-indexeddb/auto";
import * as Y from "yjs";
import { IdbDocStore } from "./idb";
import { openDoc } from "./persist";
import { MemoryDocStore, type DocStore } from "./store";

async function roundTrip(store: DocStore) {
  const a = openDoc(store, "doc-1", { compactAfter: 3 });
  await a.ready;
  const text = a.doc.getText("t");
  for (const ch of "hello") text.insert(text.length, ch);
  await a.flush();
  await a.destroy();

  const b = openDoc(store, "doc-1");
  await b.ready;
  expect(b.doc.getText("t").toString()).toBe("hello");
  // Loading must not write the stored updates back.
  const before = (await store.load("doc-1")).length;
  await b.flush();
  expect((await store.load("doc-1")).length).toBe(before);
  await b.destroy();
}

describe("openDoc", () => {
  test("round-trips through memory and compacts the log", async () => {
    const store = new MemoryDocStore();
    await roundTrip(store);
    // 5 single-character edits with compactAfter 3: 1 compacted state + 2 updates.
    expect(store.size("doc-1")).toBeLessThanOrEqual(3);
  });

  test("round-trips through IndexedDB", async () => {
    await roundTrip(new IdbDocStore(`test-${Math.random()}`));
  });

  test("keeps edits made before loading finished", async () => {
    const store = new MemoryDocStore();
    const seed = new Y.Doc();
    seed.getText("t").insert(0, "stored ");
    await store.append("d", Y.encodeStateAsUpdate(seed));

    const p = openDoc(store, "d");
    p.doc.getText("t").insert(0, "early "); // before ready
    await p.flush();
    await p.destroy();

    const q = openDoc(store, "d");
    await q.ready;
    const s = q.doc.getText("t").toString();
    expect(s).toContain("stored");
    expect(s).toContain("early");
  });

  for (const [name, make] of [
    ["memory", () => new MemoryDocStore()],
    ["IndexedDB", () => new IdbDocStore(`test-${Math.random()}`)],
  ] as const) {
    test(`two tabs on one ${name} store never lose each other's edits when compacting`, async () => {
      const store: DocStore = make();
      const a = openDoc(store, "shared", { compactAfter: 2 });
      const b = openDoc(store, "shared", { compactAfter: 2 });
      await Promise.all([a.ready, b.ready]);
      // Neither tab sees the other's edits; each compacts several times.
      for (const ch of "abcde") a.doc.getText("t").insert(0, ch);
      for (const ch of "12345") b.doc.getText("t").insert(0, ch);
      for (const ch of "fgh") a.doc.getText("t").insert(0, ch);
      await Promise.all([a.flush(), b.flush()]);
      await Promise.all([a.destroy(), b.destroy()]);

      const c = openDoc(store, "shared");
      await c.ready;
      const text = c.doc.getText("t").toString();
      for (const ch of "abcdefgh12345") expect(text).toContain(ch);
      await c.destroy();
    });
  }

  test("remove forgets a doc", async () => {
    const store = new IdbDocStore(`test-${Math.random()}`);
    await store.append("x", new Uint8Array([1, 2, 3]));
    await store.remove("x");
    expect(await store.load("x")).toEqual([]);
  });
});
