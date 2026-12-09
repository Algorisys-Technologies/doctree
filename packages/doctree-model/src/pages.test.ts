import { expect, test } from "bun:test";
import * as Y from "yjs";
import { Folder } from "./folder";
import { Pages, type PrivacyChange } from "./pages";

function setup() {
  const shared = new Folder(new Y.Doc(), "ws");
  const mine = new Folder(new Y.Doc(), "mine");
  const changes: PrivacyChange[] = [];
  const pages = new Pages(shared, mine, (c) => changes.push(c));
  const general = shared.addPage("ws", { name: "General", kind: "space" }, "me");
  return { shared, mine, pages, changes, general };
}

test("pages are found in either folder, and new private pages are reported", () => {
  const { pages, changes, general } = setup();
  const a = pages.addPage(general, { name: "Team doc", kind: "document" }, "me");
  const b = pages.addPage("mine", { name: "Diary", kind: "document" }, "me");
  expect(pages.meta(a)?.name).toBe("Team doc");
  expect(pages.meta(b)?.name).toBe("Diary");
  expect(pages.isPrivate(b)).toBe(true);
  expect(pages.isPrivate(a)).toBe(false);
  expect(pages.tree("mine").map((p) => p.name)).toEqual(["Diary"]);
  expect(changes).toEqual([{ docs: [{ oid: b, kind: "document" }], private: true }]);
  pages.rename(b, "Journal");
  expect(pages.meta(b)?.name).toBe("Journal");
  pages.moveToTrash(b, "me");
  expect(pages.trashed().map((p) => p.id)).toEqual([b]);
  expect(pages.ids().sort()).toEqual([general, a, b].sort());
});

test("moving across folders carries the subtree and reports the change", () => {
  const { shared, mine, pages, changes, general } = setup();
  const parent = pages.addPage(general, { name: "Plans", kind: "document" }, "me");
  const child = pages.addPage(parent, { name: "Budget", kind: "database" }, "me");
  pages.move(parent, "mine");
  expect(shared.pages.has(parent)).toBe(false);
  expect(shared.pages.has(child)).toBe(false);
  expect(shared.tree(general)).toEqual([]);
  expect(mine.tree("mine").map((p) => [p.name, p.children.map((c) => c.name)])).toEqual([["Plans", ["Budget"]]]);
  expect(changes.at(-1)).toEqual({
    docs: [
      { oid: parent, kind: "document" },
      { oid: child, kind: "database" },
    ],
    private: true,
  });
  // And back, after a page that is there.
  const other = pages.addPage(general, { name: "Other", kind: "document" }, "me");
  const first = pages.addPage(general, { name: "First", kind: "document" }, "me", undefined);
  pages.move(parent, general, other);
  expect(pages.tree(general).map((p) => p.name)).toEqual(["Other", "Plans", "First"]);
  expect(changes.at(-1)?.private).toBe(false);
  expect(pages.isPrivate(child)).toBe(false);
  // Within a folder, a plain move; a page cannot go into itself.
  pages.move(first, parent);
  expect(pages.parentOf(first)).toBe(parent);
  expect(() => pages.move(parent, child)).toThrow();
});

test("without a private folder, everything is shared", () => {
  const shared = new Folder(new Y.Doc(), "ws");
  const pages = new Pages(shared);
  const id = pages.addPage("ws", { name: "Space", kind: "space" }, "me");
  expect(pages.privateRootId).toBeUndefined();
  expect(pages.isPrivate(id)).toBe(false);
});

test("templates from both folders, and not from the trash", () => {
  const { pages, general } = setup();
  const a = pages.addPage(general, { name: "Weekly", kind: "document" }, "me");
  const b = pages.addPage("mine", { name: "Diary", kind: "document" }, "me");
  const c = pages.addPage(general, { name: "Old", kind: "document" }, "me");
  for (const id of [a, b, c]) pages.setTemplate(id, true);
  pages.moveToTrash(c, "me");
  expect(pages.templates().map((t) => t.name)).toEqual(["Diary", "Weekly"]);
  pages.setTemplate(a, false);
  expect(pages.meta(a)?.template).toBe(false);
  expect(pages.templates().map((t) => t.name)).toEqual(["Diary"]);
});

/** A section as the server makes it: the page's subtree moved to a folder doc of its own. */
function section(shared: Folder, pageId: string, access: "view" | "comment" | "edit", position = 1) {
  const parentId = shared.parentOf(pageId)!;
  const folder = new Folder(new Y.Doc(), `scope:${pageId}`);
  const ids = shared.subtree(pageId);
  folder.doc.transact(() => {
    for (const x of ids) {
      const props = new Y.Map<unknown>();
      for (const [k, v] of shared.pages.get(x)!) props.set(k, v);
      folder.pages.set(x, props);
      const kids = shared.children.get(x)?.toArray() ?? [];
      if (kids.length) folder.children.set(x, Y.Array.from(kids));
    }
    folder.children.set(folder.rootId, Y.Array.from([pageId]));
  });
  shared.removeForever(pageId);
  return { pageId, folder, parentFolder: shared.rootId, parentId: parentId === shared.rootId ? null : parentId, position, access };
}

test("sections show under their page, after its own children, with their access", () => {
  const { shared, pages, general } = setup();
  const budget = pages.addPage(general, { name: "Budget", kind: "document" }, "me");
  const q1 = pages.addPage(budget, { name: "Q1", kind: "document" }, "me");
  pages.addPage(general, { name: "Notes", kind: "document" }, "me");
  const top = pages.addPage("ws", { name: "HR", kind: "space" }, "me");
  const sections = [section(shared, budget, "view"), section(shared, top, "edit")];
  let fired = 0;
  pages.observe(() => fired++);
  pages.setSections(sections);
  expect(fired).toBe(1);
  const tree = pages.tree();
  expect(tree.map((p) => [p.name, !!p.restricted])).toEqual([
    ["General", false],
    ["HR", true],
  ]);
  expect(tree[0]!.children.map((p) => [p.name, !!p.restricted, p.children.map((c) => c.name)])).toEqual([
    ["Notes", false, []],
    ["Budget", true, ["Q1"]],
  ]);
  expect([pages.access(budget), pages.access(q1), pages.access(general), pages.access(top)]).toEqual(["view", "view", "edit", "edit"]);
  expect(pages.isRestricted(budget) && !pages.isRestricted(q1)).toBe(true);
  expect(pages.parentOf(budget)).toBe(general);
  expect(pages.parentOf(q1)).toBe(budget);
  expect(pages.meta(q1)?.name).toBe("Q1");
  // Edits in a section's folder reach observers.
  pages.rename(top, "People");
  expect(fired).toBe(2);
  // Trash above a section hides it as trashed.
  pages.moveToTrash(general, "me");
  expect(pages.isTrashed(q1)).toBe(true);
  pages.restore(general);
  expect(pages.isTrashed(q1)).toBe(false);
  // Gone (access taken away): no longer in the tree.
  pages.setSections([]);
  expect(pages.tree().map((p) => p.name)).toEqual(["General"]);
});

test("a section whose page is out of sight shows at the top", () => {
  const { shared, pages, general } = setup();
  const budget = pages.addPage(general, { name: "Budget", kind: "document" }, "me");
  const s = section(shared, budget, "edit");
  pages.setSections([{ ...s, parentId: crypto.randomUUID() }]);
  expect(pages.tree().map((p) => p.name)).toEqual(["General", "Budget"]);
});

test("moving a section's page asks the server; nothing moves into a page you cannot edit", () => {
  const shared = new Folder(new Y.Doc(), "ws");
  const moves: Array<[string, string, string | undefined]> = [];
  const pages = new Pages(shared, undefined, undefined, (id, parent, after) => moves.push([id, parent, after]));
  const general = shared.addPage("ws", { name: "General", kind: "space" }, "me");
  const other = shared.addPage("ws", { name: "Other", kind: "space" }, "me");
  const budget = shared.addPage(general, { name: "Budget", kind: "document" }, "me");
  const q1 = shared.addPage(budget, { name: "Q1", kind: "document" }, "me");
  const locked = shared.addPage(other, { name: "Locked", kind: "document" }, "me");
  pages.setSections([section(shared, budget, "edit"), section(shared, locked, "view", 2)]);
  pages.move(budget, other);
  expect(moves).toEqual([[budget, other, undefined]]);
  expect(() => pages.move(budget, q1)).toThrow();
  expect(() => pages.move(general, q1)).toThrow();
  expect(() => pages.move(q1, locked)).toThrow();
  expect(() => pages.move(locked, general)).toThrow();
  // A page moved into a section is copied into its folder (the server re-tags it).
  const loose = shared.addPage(general, { name: "Loose", kind: "document" }, "me");
  pages.move(loose, q1);
  expect(pages.sectionOf(loose)?.pageId).toBe(budget);
  expect(shared.pages.has(loose)).toBe(false);
});
