import { InputRule, inputRules, textblockTypeInputRule } from "prosemirror-inputrules";
import type { Attrs, NodeType } from "prosemirror-model";
import { mathInputRules } from "./math";
import { schema } from "./schema";
import { inListBlock } from "./structure";

/** Turn the current block into `type` when its text starts with `pattern`, keeping id and indent. */
function blockRule(pattern: RegExp, type: NodeType, attrs: Attrs | ((m: RegExpMatchArray) => Attrs) = {}) {
  return new InputRule(pattern, (state, match, start, end) => {
    const $start = state.doc.resolve(start);
    if (!inListBlock($start) || $start.parentOffset !== 0) return null;
    const block = $start.parent;
    if (block.type === schema.nodes.code) return null;
    const extra = typeof attrs === "function" ? attrs(match) : attrs;
    const tr = state.tr.delete(start, end);
    tr.setNodeMarkup($start.before(), type, { ...block.attrs, ...extra });
    return tr;
  });
}

/** Markdown-style shortcuts typed at the start of a block. */
export function blockInputRules() {
  const n = schema.nodes;
  return inputRules({
    rules: [
      blockRule(/^(#{1,3})\s$/, n.heading!, (m) => ({ level: m[1]!.length })),
      blockRule(/^[-*+]\s$/, n.bullet!),
      blockRule(/^\d+[.)]\s$/, n.numbered!),
      blockRule(/^\[( |x)?\]\s$/, n.todo!, (m) => ({ checked: m[1] === "x" })),
      blockRule(/^>>\s$/, n.toggle!),
      blockRule(/^>\s$/, n.quote!),
      blockRule(/^!!\s$/, n.callout!),
      ...mathInputRules(),
      new InputRule(/^```([a-z0-9+#-]*)\s$/i, (state, match, start, end) => {
        const $start = state.doc.resolve(start);
        if (!inListBlock($start)) return null;
        const block = $start.parent;
        const tr = state.tr.delete(start, end);
        tr.setNodeMarkup($start.before(), n.code!, { id: block.attrs.id, indent: block.attrs.indent, language: match[1] ?? "" });
        return tr;
      }),
      new InputRule(/^(?:---|\*\*\*|___)$/, (state, _match, start, end) => {
        const $start = state.doc.resolve(start);
        if (!inListBlock($start) || $start.parent.type === n.code) return null;
        const pos = $start.before();
        const block = $start.parent;
        const tr = state.tr.delete(start, end);
        tr.replaceWith(pos, pos + tr.doc.nodeAt(pos)!.nodeSize, [
          n.divider!.create({ indent: block.attrs.indent }),
          n.paragraph!.create({ indent: block.attrs.indent }),
        ]);
        return tr;
      }),
    ],
  });
}

// Re-exported for apps that want to add their own textblock rules.
export { textblockTypeInputRule };
