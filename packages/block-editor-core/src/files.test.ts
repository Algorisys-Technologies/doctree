import { describe, expect, test } from "bun:test";
import { EditorState, NodeSelection, TextSelection } from "prosemirror-state";
import { insertMediaBlock } from "./commands";
import { formatSize } from "./files";
import { toMarkdown } from "./markdown";
import { schema } from "./schema";

const n = schema.nodes;

describe("file blocks", () => {
  test("sizes read like people write them", () => {
    expect(formatSize(820)).toBe("820 bytes");
    expect(formatSize(1024)).toBe("1 KB");
    expect(formatSize(1536)).toBe("1.5 KB");
    expect(formatSize(312 * 1024)).toBe("312 KB");
    expect(formatSize(4.2 * 1024 * 1024)).toBe("4.2 MB");
    expect(formatSize(3 * 1024 ** 3)).toBe("3 GB");
  });

  test("a file block takes the place of the empty line it was asked for on", () => {
    const doc = n.doc!.create(null, [n.paragraph!.create(null, schema.text("Notes")), n.paragraph!.create()]);
    const state = EditorState.create({ doc, selection: TextSelection.create(doc, 8) });
    let next = state;
    insertMediaBlock(n.file!)(state, (tr) => (next = state.apply(tr)));
    expect(next.doc.childCount).toBe(2);
    expect(next.doc.child(1).type.name).toBe("file");
    expect(next.selection).toBeInstanceOf(NodeSelection);
  });

  test("Markdown names the file", () => {
    const doc = n.doc!.create(null, [n.file!.create({ src: "doctree-file:w/1", name: "Q1 *plan*.pdf", size: 10 }), n.file!.create()]);
    expect(toMarkdown(doc)).toBe("📎 Q1 \\*plan\\*.pdf\n");
  });

  test("copied file blocks keep their file", () => {
    const node = n.file!.create({ src: "doctree-file:w/1", name: "a.zip", size: 3 });
    const spec = n.file!.spec.toDOM!(node) as [string, Record<string, string>, string];
    expect(spec[1]["data-src"]).toBe("doctree-file:w/1");
    expect(spec[1]["data-name"]).toBe("a.zip");
    expect(spec[2]).toBe("📎 a.zip");
  });
});
