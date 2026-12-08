import { describe, expect, test } from "bun:test";
import * as Y from "yjs";
import { reconcileSubPages, subPageRefs, watchSubPages, type SubPageFolder } from "./subpages";

/** A folder that knows some pages and records what is in the trash. */
function folder(...ids: string[]): SubPageFolder & { trash: Set<string> } {
  const trash = new Set<string>();
  return {
    trash,
    meta: (id) => (ids.includes(id) ? { id } : undefined),
    isTrashed: (id) => trash.has(id),
    moveToTrash: (id) => void trash.add(id),
    restore: (id) => void trash.delete(id),
  };
}

function addBlock(content: Y.XmlFragment | Y.XmlElement, kind: string, ref: string, at = content.length) {
  const el = new Y.XmlElement("embed");
  el.setAttribute("kind", kind);
  el.setAttribute("ref", ref);
  content.insert(at, [el]);
}

describe("sub-pages", () => {
  test("refs are the page embeds of the page and its columns", () => {
    const doc = new Y.Doc();
    const content = doc.getXmlFragment("content");
    const columns = new Y.XmlElement("columns");
    const left = new Y.XmlElement("column");
    content.insert(0, [columns]);
    columns.insert(0, [left, new Y.XmlElement("column")]);
    addBlock(left, "page", "c");
    addBlock(content, "page", "a");
    expect([...subPageRefs(content)].sort()).toEqual(["a", "c"]);
  });

  test("moving a block into a column leaves its page alone; deleting the column trashes it", () => {
    const doc = new Y.Doc();
    const content = doc.getXmlFragment("content");
    const f = folder("p");
    addBlock(content, "page", "p");
    const columns = new Y.XmlElement("columns");
    const left = new Y.XmlElement("column");
    content.insert(1, [columns]);
    columns.insert(0, [left, new Y.XmlElement("column")]);
    const stop = watchSubPages(content, f, () => "me", () => true);
    doc.transact(() => {
      content.delete(0, 1);
      addBlock(left, "page", "p");
    });
    expect(f.trash.has("p")).toBe(false);
    columns.delete(0, 1);
    expect(f.trash.has("p")).toBe(true);
    stop();
  });

  test("refs are the page embeds at the top level", () => {
    const doc = new Y.Doc();
    const content = doc.getXmlFragment("content");
    addBlock(content, "page", "a");
    addBlock(content, "database", "d");
    content.insert(content.length, [new Y.XmlElement("paragraph")]);
    addBlock(content, "page", "b");
    expect([...subPageRefs(content)]).toEqual(["a", "b"]);
  });

  test("reconcile trashes pages whose block went and restores those that came back", () => {
    const f = folder("a", "b", "c");
    reconcileSubPages(f, new Set(["a", "b"]), new Set(["b"]), "me");
    expect([...f.trash]).toEqual(["a"]);
    reconcileSubPages(f, new Set(["b"]), new Set(["a", "b"]), "me");
    expect(f.trash.size).toBe(0);
    // Unknown pages are left alone.
    reconcileSubPages(f, new Set(["zz"]), new Set(), "me");
    expect(f.trash.size).toBe(0);
  });

  test("deleting the block here trashes the page; undo restores it", () => {
    const doc = new Y.Doc();
    const content = doc.getXmlFragment("content");
    addBlock(content, "page", "a");
    const f = folder("a");
    const stop = watchSubPages(content, f, () => "me", () => true);
    const undo = new Y.UndoManager(content);
    content.delete(0, 1);
    expect(f.isTrashed("a")).toBe(true);
    undo.undo();
    expect(subPageRefs(content).has("a")).toBe(true);
    expect(f.isTrashed("a")).toBe(false);
    stop();
  });

  test("moving the block (delete and insert in one change) leaves the page alone", () => {
    const doc = new Y.Doc();
    const content = doc.getXmlFragment("content");
    content.insert(0, [new Y.XmlElement("paragraph")]);
    addBlock(content, "page", "a");
    const f = folder("a");
    watchSubPages(content, f, () => "me", () => true);
    doc.transact(() => {
      content.delete(1, 1);
      addBlock(content, "page", "a", 0);
    });
    expect(f.trash.size).toBe(0);
  });

  test("a deletion from another device does not trash the page here", () => {
    const here = new Y.Doc();
    const there = new Y.Doc();
    addBlock(there.getXmlFragment("content"), "page", "a");
    Y.applyUpdate(here, Y.encodeStateAsUpdate(there));
    const f = folder("a");
    watchSubPages(here.getXmlFragment("content"), f, () => "me", () => true);
    there.getXmlFragment("content").delete(0, 1);
    Y.applyUpdate(here, Y.encodeStateAsUpdate(there));
    expect(subPageRefs(here.getXmlFragment("content")).size).toBe(0);
    expect(f.trash.size).toBe(0);
  });

  test("a reader who cannot edit trashes nothing", () => {
    const doc = new Y.Doc();
    const content = doc.getXmlFragment("content");
    addBlock(content, "page", "a");
    const f = folder("a");
    watchSubPages(content, f, () => "me", () => false);
    content.delete(0, 1);
    expect(f.trash.size).toBe(0);
  });
});
