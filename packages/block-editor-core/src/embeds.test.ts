import { expect, test } from "bun:test";
import { EditorState, TextSelection } from "prosemirror-state";
import { prosemirrorToYXmlFragment, yXmlFragmentToProsemirrorJSON } from "y-prosemirror";
import * as Y from "yjs";
import { insertEmbed } from "./embeds";
import { schema } from "./schema";

test("insertEmbed adds an embed block after the selection, selected", () => {
  const doc = schema.node("doc", null, [schema.nodes.paragraph!.create(null, schema.text("intro"))]);
  let state = EditorState.create({ schema, doc });
  state = state.apply(state.tr.setSelection(TextSelection.create(state.doc, 3)));
  insertEmbed("database", "db-1")(state, (tr) => (state = state.apply(tr)));
  expect(state.doc.childCount).toBe(2);
  const embed = state.doc.child(1);
  expect(embed.type.name).toBe("embed");
  expect(embed.attrs.kind).toBe("database");
  expect(embed.attrs.ref).toBe("db-1");
  expect(state.selection.from).toBe(state.doc.child(0).nodeSize);
});

test("embed attributes survive Yjs", () => {
  const doc = schema.node("doc", null, [schema.nodes.embed!.create({ kind: "database", ref: "db-2", id: "e1" })]);
  const ydoc = new Y.Doc();
  const fragment = ydoc.getXmlFragment("content");
  prosemirrorToYXmlFragment(doc, fragment);
  const back = schema.nodeFromJSON(yXmlFragmentToProsemirrorJSON(fragment));
  expect(back.child(0).attrs).toMatchObject({ kind: "database", ref: "db-2", id: "e1" });
});
