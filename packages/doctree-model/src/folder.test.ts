import { describe, expect, test } from "bun:test";
import * as Y from "yjs";
import { Folder } from "./folder";

const ROOT = "ws";
const names = (f: Folder, parent = ROOT) => f.tree(parent).map((t) => t.name);

describe("Folder", () => {
  test("adds pages in order and after a sibling", () => {
    const f = new Folder(new Y.Doc(), ROOT);
    const a = f.addPage(ROOT, { name: "A", kind: "document" }, "u");
    f.addPage(ROOT, { name: "C", kind: "document" }, "u");
    f.addPage(ROOT, { name: "B", kind: "document" }, "u", a);
    expect(names(f)).toEqual(["A", "B", "C"]);
  });

  test("moves a subtree and refuses cycles", () => {
    const f = new Folder(new Y.Doc(), ROOT);
    const a = f.addPage(ROOT, { name: "A", kind: "document" }, "u");
    const b = f.addPage(ROOT, { name: "B", kind: "document" }, "u");
    const c = f.addPage(a, { name: "C", kind: "document" }, "u");
    f.move(a, b);
    expect(names(f)).toEqual(["B"]);
    expect(names(f, b)).toEqual(["A"]);
    expect(names(f, a)).toEqual(["C"]);
    expect(() => f.move(b, c)).toThrow();
  });

  test("trash hides a page and its subtree; restore brings it back", () => {
    const f = new Folder(new Y.Doc(), ROOT);
    const a = f.addPage(ROOT, { name: "A", kind: "document" }, "u");
    f.addPage(a, { name: "child", kind: "document" }, "u");
    f.moveToTrash(a, "u");
    expect(names(f)).toEqual([]);
    f.restore(a);
    expect(f.tree()[0]?.children.map((t) => t.name)).toEqual(["child"]);
  });

  test("concurrent renames of different pages both survive a sync", () => {
    const d1 = new Y.Doc();
    const f1 = new Folder(d1, ROOT);
    const a = f1.addPage(ROOT, { name: "A", kind: "document" }, "u1");
    const b = f1.addPage(ROOT, { name: "B", kind: "document" }, "u1");
    const d2 = new Y.Doc();
    Y.applyUpdate(d2, Y.encodeStateAsUpdate(d1));
    const f2 = new Folder(d2, ROOT);

    f1.rename(a, "A1");
    f2.rename(b, "B2");
    Y.applyUpdate(d1, Y.encodeStateAsUpdate(d2));
    Y.applyUpdate(d2, Y.encodeStateAsUpdate(d1));
    expect(names(f1)).toEqual(["A1", "B2"]);
    expect(names(f2)).toEqual(["A1", "B2"]);
  });

  test("removeForever deletes the subtree and reports its ids", () => {
    const f = new Folder(new Y.Doc(), ROOT);
    const a = f.addPage(ROOT, { name: "A", kind: "document" }, "u");
    const b = f.addPage(a, { name: "B", kind: "document" }, "u");
    f.addPage(ROOT, { name: "C", kind: "document" }, "u");
    f.moveToTrash(a, "u");
    expect(f.trashed().map((p) => p.name)).toEqual(["A"]);
    expect(f.isTrashed(b)).toBe(true);
    expect(f.removeForever(a).sort()).toEqual([a, b].sort());
    expect(f.meta(b)).toBeUndefined();
    expect(f.trashed()).toEqual([]);
    expect(names(f)).toEqual(["C"]);
  });
});
