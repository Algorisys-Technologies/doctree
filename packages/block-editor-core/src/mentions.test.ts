import { expect, test } from "bun:test";
import { EditorState, TextSelection } from "prosemirror-state";
import { prosemirrorToYXmlFragment, yXmlFragmentToProsemirrorJSON } from "y-prosemirror";
import * as Y from "yjs";
import { fromMarkdown, toMarkdown } from "./markdown";
import { insertMention, mentionKey, mentionPlugin } from "./mentions";
import { schema } from "./schema";

const para = (...content: Parameters<typeof schema.text>[0][]) =>
  schema.node("doc", null, [schema.nodes.paragraph!.create(null, content.map((t) => schema.text(t)))]);

test("a mention is written as a link to kind:id and read back for known kinds", () => {
  const mention = schema.nodes.mention!.create({ kind: "page", id: "abc-123", label: "Q3 *plans*" });
  const doc = schema.node("doc", null, [schema.nodes.paragraph!.create(null, [schema.text("See "), mention, schema.text(" now")])]);
  const md = toMarkdown(doc);
  expect(md).toBe("See [Q3 \\*plans\\*](page:abc-123) now\n");
  const back = fromMarkdown(md, { mentionKinds: ["page"] }).child(0);
  expect(back.childCount).toBe(3);
  expect(back.child(1).type.name).toBe("mention");
  expect(back.child(1).attrs).toMatchObject({ kind: "page", id: "abc-123", label: "Q3 *plans*" });
  // Without the kind, it stays an ordinary link.
  const plain = fromMarkdown(md).child(0);
  expect(plain.child(1).marks[0]?.type.name).toBe("link");
  expect(toMarkdown(doc, { mention: (a) => a.label })).toBe("See Q3 *plans* now\n");
});

test("mentions survive Yjs and count as their label in text", () => {
  const mention = schema.nodes.mention!.create({ kind: "page", id: "p1", label: "Plans" });
  const doc = schema.node("doc", null, [schema.nodes.paragraph!.create(null, [schema.text("See "), mention])]);
  expect(doc.textBetween(0, doc.content.size, "\n")).toBe("See Plans");
  const ydoc = new Y.Doc();
  const fragment = ydoc.getXmlFragment("content");
  prosemirrorToYXmlFragment(doc, fragment);
  const back = schema.nodeFromJSON(yXmlFragmentToProsemirrorJSON(fragment));
  expect(back.child(0).child(1).attrs).toMatchObject({ kind: "page", id: "p1", label: "Plans" });
});

test("typing [[ opens the picker, the query follows, and a pick replaces it", () => {
  const plugin = mentionPlugin({});
  let state = EditorState.create({ schema, doc: para("Go "), plugins: [plugin] });
  state = state.apply(state.tr.setSelection(TextSelection.create(state.doc, 4)));
  const type = (text: string) => {
    const from = state.selection.from;
    const handled = plugin.props.handleTextInput!.call(
      plugin,
      { state, dispatch: (tr: never) => (state = state.apply(tr)) } as never,
      from,
      from,
      text,
      () => state.tr,
    );
    if (!handled) state = state.apply(state.tr.insertText(text, from));
  };
  type("[");
  expect(mentionKey.getState(state)!.active).toBe(false);
  type("[");
  expect(mentionKey.getState(state)).toMatchObject({ active: true, from: 4, query: "" });
  type("pl");
  expect(mentionKey.getState(state)!.query).toBe("pl");
  state = state.apply(insertMention(state, { kind: "page", id: "p1", label: "Plans" })!);
  expect(mentionKey.getState(state)!.active).toBe(false);
  const p = state.doc.child(0);
  expect(p.child(0).text).toBe("Go ");
  expect(p.child(1).type.name).toBe("mention");
  expect(p.child(2).text).toBe(" ");
});
