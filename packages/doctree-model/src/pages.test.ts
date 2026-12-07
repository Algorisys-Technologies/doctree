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
