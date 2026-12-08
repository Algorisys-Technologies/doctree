import { describe, expect, test } from "bun:test";
import { EditorState } from "prosemirror-state";
import { schema } from "@doctree/block-editor-core";
import { initProseMirrorDoc, ySyncPlugin } from "y-prosemirror";
import * as Y from "yjs";
import { anchorOf, fromHex, resolveAnchor, toHex } from "./anchors";
import { mentionQuery, mentionsIn } from "./mentions";

describe("mentions", () => {
  test("finds the @word before the caret", () => {
    expect(mentionQuery("Hi @an", 6)).toEqual({ at: 3, query: "an" });
    expect(mentionQuery("@", 1)).toEqual({ at: 0, query: "" });
    expect(mentionQuery("mail me@home", 12)).toBeNull();
    expect(mentionQuery("Hi @an there", 12)).toBeNull();
  });

  test("keeps only the people still named", () => {
    const picked = [
      { id: "a", name: "Ann Lee" },
      { id: "b", name: "Bo" },
      { id: "a", name: "Ann Lee" },
    ];
    expect(mentionsIn("Thanks @Ann Lee!", picked)).toEqual(["a"]);
    expect(mentionsIn("@Bo and @Ann Lee", picked)).toEqual(["a", "b"]);
    expect(mentionsIn("nobody", picked)).toEqual([]);
  });
});

/** An editor state bound to `fragment`, as the page's editor is (no view needed). */
function stateOf(fragment: Y.XmlFragment) {
  const { doc, mapping } = initProseMirrorDoc(fragment, schema);
  return EditorState.create({ schema, doc, plugins: [ySyncPlugin(fragment, { mapping })] });
}

function paragraph(fragment: Y.XmlFragment, text: string) {
  const p = new Y.XmlElement("paragraph");
  p.insert(0, [new Y.XmlText(text)]);
  fragment.push([p]);
}

describe("anchors", () => {
  test("hex round-trips", () => {
    const bytes = new Uint8Array([0, 1, 171, 255]);
    expect(fromHex(toHex(bytes))).toEqual(bytes);
    expect(fromHex("abc")).toBeNull();
    expect(fromHex("zz")).toBeNull();
  });

  test("a range follows its text through others' edits, and is gone with it", () => {
    const ydoc = new Y.Doc();
    const fragment = ydoc.getXmlFragment("content");
    paragraph(fragment, "Ship it in March");
    let state = stateOf(fragment);
    // "March" is at 12..17 inside the paragraph, which starts at 1.
    const from = 1 + "Ship it in ".length;
    const to = from + "March".length;
    const anchor = anchorOf(state, from, to)!;
    expect(resolveAnchor(state, anchor)).toEqual({ from, to });

    // Someone adds a paragraph above, and words before "March".
    const p = new Y.XmlElement("paragraph");
    p.insert(0, [new Y.XmlText("Intro")]);
    fragment.insert(0, [p]);
    ((fragment.get(1) as Y.XmlElement).get(0) as Y.XmlText).insert(0, "We ");
    state = stateOf(fragment);
    const moved = resolveAnchor(state, anchor)!;
    expect(state.doc.textBetween(moved.from, moved.to)).toBe("March");

    // The text is deleted: the anchor no longer resolves.
    const text = (fragment.get(1) as Y.XmlElement).get(0) as Y.XmlText;
    text.delete(0, text.length);
    state = stateOf(fragment);
    expect(resolveAnchor(state, anchor)).toBeNull();
  });
});
