import { expect, test } from "bun:test";
import * as Y from "yjs";
import { copyDoc } from "./copy";
import { Database, Row } from "./database";

const ids = (pairs: Record<string, string>) => (s: string) => pairs[s] ?? s;
const stamp = { by: "me", at: 42 };

test("a page's content is copied with embeds pointing at the copies", () => {
  const from = new Y.Doc();
  const content = from.getXmlFragment("content");
  const p = new Y.XmlElement("paragraph");
  p.setAttribute("indent", 1 as unknown as string);
  const t = new Y.XmlText();
  p.insert(0, [t]);
  const embed = new Y.XmlElement("embed");
  embed.setAttribute("kind", "database");
  embed.setAttribute("ref", "db-old");
  content.insert(0, [p, embed]);
  t.insert(0, "Hello ");
  t.insert(6, "world", { bold: {} });
  // History is not copied: deleted text stays behind.
  t.insert(0, "gone");
  t.delete(0, 4);

  const to = new Y.Doc();
  copyDoc(from, to, "document", ids({ "db-old": "db-new" }), stamp);
  const out = to.getXmlFragment("content");
  expect(out.toString()).toBe('<paragraph indent="1">Hello <bold>world</bold></paragraph><embed kind="database" ref="db-new"></embed>');
  // And it is a copy: editing it leaves the original alone.
  (out.get(0) as Y.XmlElement).setAttribute("indent", "0");
  expect((content.get(0) as Y.XmlElement).getAttribute("indent")).toBe(1 as unknown as string);
});

test("a database is copied with new row ids, and rows with remapped links", () => {
  const from = new Y.Doc();
  const db = new Database(from);
  const [r1, r2] = db.init("someone", { rows: 2 });
  const view = db.viewIds()[0]!;
  const rel = db.addField("Links", "relation");
  db.setRelation(rel, "db-old");
  const map = ids({ [r1!]: "n1", [r2!]: "n2", "db-old": "db-new" });

  const to = new Y.Doc();
  copyDoc(from, to, "database", map, stamp);
  const copy = new Database(to);
  expect(copy.rowIds().sort()).toEqual(["n1", "n2"]);
  expect(copy.rowOrder(view)).toEqual(["n1", "n2"]);
  expect(copy.rowCreated("n1")).toEqual({ at: 42, by: "me" });
  expect(copy.field(rel)?.relation?.databaseId).toBe("db-new");
  expect(copy.fieldOrder(view)).toEqual(db.fieldOrder(view));

  const rowFrom = new Y.Doc();
  new Row(rowFrom).set(rel, [r2!], "someone");
  const rowTo = new Y.Doc();
  copyDoc(rowFrom, rowTo, "row", map, stamp);
  expect(new Row(rowTo).raw(rel)).toEqual(["n2"]);
  expect(rowTo.getMap("meta").get("editedBy")).toBe("me");
});
