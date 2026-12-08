import { InputRule } from "prosemirror-inputrules";
import { keymap } from "prosemirror-keymap";
import type { Node as PMNode } from "prosemirror-model";
import { NodeSelection, TextSelection, type Command, type Plugin } from "prosemirror-state";
import type { EditorView, NodeView } from "prosemirror-view";
import { schema } from "./schema";
import { blockIndexAt, indentOf, posOfBlock, subtreeRange } from "./structure";

/**
 * Math: block and inline equations written in TeX. The editor stores the TeX
 * and leaves drawing it to the app (KaTeX, MathJax…), so this package stays
 * free of a math library. Without a renderer, the TeX is shown as it is.
 *
 * Click an equation (or select it and press Enter) to edit its TeX; the
 * preview follows as you type. Escape, or clicking away, finishes; so does
 * Enter for an inline equation and Mod+Enter for a block one.
 */

/** Draw `tex` into `el`. Throw on a TeX error: the editor then shows the TeX and marks it as wrong. */
export type MathRenderer = (tex: string, el: HTMLElement, opts: { display: boolean }) => void;

export interface MathMessages {
  /** Shown in a block equation with no TeX yet. */
  mathEmpty: string;
  /** Shown in an inline equation with no TeX yet. */
  mathInlineEmpty: string;
  /** Tooltip on an equation whose TeX does not parse. */
  mathError: string;
  /** Placeholder of the TeX field. */
  mathPlaceholder: string;
}

const n = schema.nodes;

/** The view drawing each equation's element, so keys can open its editor. */
const views = new WeakMap<Node, MathView>();

/**
 * Insert a block equation after the block holding the selection, or in place
 * of it when it is an empty text block, and open its editor.
 */
export const insertMathBlock: Command = (state, dispatch) => {
  const index = blockIndexAt(state.doc, state.selection.from);
  const block = state.doc.child(index);
  const node = n.math!.create({ indent: indentOf(block) });
  const tr = state.tr;
  let pos: number;
  if (block.isTextblock && block.type !== n.code && block.content.size === 0) {
    pos = posOfBlock(state.doc, index);
    tr.replaceWith(pos, pos + block.nodeSize, node);
  } else {
    pos = posOfBlock(state.doc, subtreeRange(state.doc, index)[1]);
    tr.insert(pos, node);
  }
  dispatch?.(tr.setSelection(NodeSelection.create(tr.doc, pos)).scrollIntoView());
  return true;
};

/** Insert an inline equation at the cursor (the selected text becomes its TeX) and open its editor. */
export const insertMathInline: Command = (state, dispatch) => {
  const { from, to, $from } = state.selection;
  if (!$from.parent.inlineContent || $from.parent.type.spec.code) return false;
  const tex = state.doc.textBetween(from, to, " ");
  const tr = state.tr.replaceWith(from, to, n.math_inline!.create({ tex }));
  dispatch?.(tr.setSelection(NodeSelection.create(tr.doc, from)).scrollIntoView());
  return true;
};

/** Enter on a selected equation opens its editor. */
export const editSelectedMath: Command = (state, _dispatch, view) => {
  const sel = state.selection;
  if (!(sel instanceof NodeSelection) || (sel.node.type !== n.math && sel.node.type !== n.math_inline)) return false;
  if (!view || !view.editable) return false;
  const dom = view.nodeDOM(sel.from);
  const v = dom ? views.get(dom) : undefined;
  if (!v) return false;
  v.open();
  return true;
};

/** "$$ " at the start of an empty block makes a block equation; "$x^2$" typed in text makes an inline one. */
export function mathInputRules(): InputRule[] {
  return [
    new InputRule(/^\$\$\s$/, (state, _match, start, end) => {
      const $start = state.doc.resolve(start);
      if ($start.depth !== 1 || $start.parent.type === n.code) return null;
      if ($start.parent.content.size !== end - start) return null; // only "$$" in the block
      const pos = $start.before(1);
      const block = $start.parent;
      const tr = state.tr.replaceWith(pos, pos + block.nodeSize, n.math!.create({ id: block.attrs.id, indent: block.attrs.indent }));
      return tr.setSelection(NodeSelection.create(tr.doc, pos));
    }),
    // An opening "$" not right after a word, and TeX that does not start or end with a space,
    // so prices like "$5 to $10" stay text.
    new InputRule(/(^|[^$\\\p{L}\p{N}])\$([^\s$](?:[^$]*[^\s$])?)\$$/u, (state, match, start, end) => {
      const from = start + match[1]!.length;
      const $from = state.doc.resolve(from);
      if ($from.parent.type.spec.code || !$from.parent.inlineContent) return null;
      return state.tr.replaceWith(from, end, n.math_inline!.create({ tex: match[2] }));
    }),
  ];
}

export function mathKeymap(): Plugin {
  return keymap({ Enter: editSelectedMath });
}

/** Draws an equation, and edits its TeX in place. */
export class MathView implements NodeView {
  dom: HTMLElement;
  private preview: HTMLElement;
  private editor: HTMLElement | null = null;
  private field: HTMLTextAreaElement | HTMLInputElement | null = null;
  private closing = false;
  private readonly display: boolean;

  constructor(
    private node: PMNode,
    private view: EditorView,
    private getPos: () => number | undefined,
    private render: MathRenderer | undefined,
    private messages: MathMessages,
  ) {
    this.display = node.type === n.math;
    this.dom = document.createElement(this.display ? "div" : "span");
    this.preview = document.createElement(this.display ? "div" : "span");
    this.preview.className = "zbe-math-preview";
    this.dom.append(this.preview);
    this.dom.addEventListener("click", (e) => {
      if (this.editor?.contains(e.target as Node)) return;
      if (this.view.editable) this.open();
    });
    views.set(this.dom, this);
    this.sync();
    this.draw(node.attrs.tex as string);
  }

  private sync() {
    const d = this.dom;
    if (this.display) {
      d.className = "zbe-block zbe-math";
      d.dataset.blockType = "math";
      d.dataset.id = (this.node.attrs.id as string | null) ?? "";
      d.dataset.indent = String(this.node.attrs.indent);
      d.style.setProperty("--zbe-indent", String(this.node.attrs.indent));
    } else {
      d.className = "zbe-math-inline";
    }
    if (this.editor) d.classList.add("zbe-math-editing");
  }

  private draw(tex: string) {
    const p = this.preview;
    p.replaceChildren();
    p.classList.remove("zbe-math-empty", "zbe-math-error", "zbe-math-raw");
    p.removeAttribute("title");
    if (!tex.trim()) {
      p.textContent = this.display ? this.messages.mathEmpty : this.messages.mathInlineEmpty;
      p.classList.add("zbe-math-empty");
      return;
    }
    if (!this.render) {
      p.textContent = tex;
      p.classList.add("zbe-math-raw");
      return;
    }
    try {
      this.render(tex, p, { display: this.display });
    } catch {
      p.replaceChildren();
      p.textContent = tex;
      p.classList.add("zbe-math-error");
      p.title = this.messages.mathError;
    }
  }

  /** Show the TeX field. */
  open() {
    if (this.editor || !this.view.editable) return;
    const editor = document.createElement(this.display ? "div" : "span");
    editor.className = "zbe-math-edit";
    editor.contentEditable = "false";
    const field: HTMLTextAreaElement | HTMLInputElement = this.display ? document.createElement("textarea") : document.createElement("input");
    field.className = "zbe-math-field";
    field.value = this.node.attrs.tex as string;
    field.placeholder = this.messages.mathPlaceholder;
    field.spellcheck = false;
    field.setAttribute("aria-label", this.messages.mathPlaceholder);
    if (field instanceof HTMLTextAreaElement) field.rows = Math.max(2, field.value.split("\n").length);
    field.addEventListener("input", () => {
      if (field instanceof HTMLTextAreaElement) field.rows = Math.max(2, field.value.split("\n").length);
      this.draw(field.value);
    });
    field.addEventListener("keydown", (ev) => {
      const e = ev as KeyboardEvent;
      const finish = e.key === "Escape" || (e.key === "Enter" && (!this.display || e.metaKey || e.ctrlKey));
      if (finish) {
        e.preventDefault();
        this.close(true);
      }
      e.stopPropagation();
    });
    field.addEventListener("blur", () => this.close(false));
    editor.append(field);
    this.editor = editor;
    this.field = field;
    this.dom.append(editor);
    this.dom.classList.add("zbe-math-editing");
    field.focus();
  }

  /** Save the TeX and hide the field. `refocus` puts the cursor back in the document by the equation. */
  private close(refocus: boolean) {
    if (!this.editor || !this.field || this.closing) return;
    this.closing = true;
    const tex = this.field.value;
    this.editor.remove();
    this.editor = null;
    this.field = null;
    this.dom.classList.remove("zbe-math-editing");
    this.closing = false;
    const pos = this.getPos();
    if (pos === undefined) return;
    const { state } = this.view;
    const tr = state.tr;
    if (!this.display && !tex.trim()) {
      // An inline equation left empty goes away.
      tr.delete(pos, pos + this.node.nodeSize);
      if (refocus) tr.setSelection(TextSelection.create(tr.doc, pos));
    } else {
      if (tex !== this.node.attrs.tex) tr.setNodeAttribute(pos, "tex", tex);
      if (refocus) {
        tr.setSelection(this.display ? NodeSelection.create(tr.doc, pos) : TextSelection.create(tr.doc, pos + 1));
      }
    }
    if (tr.docChanged || refocus) this.view.dispatch(tr);
    this.draw(tex);
    if (refocus) this.view.focus();
  }

  update(node: PMNode): boolean {
    if (node.type !== this.node.type) return false;
    const changed = node.attrs.tex !== this.node.attrs.tex;
    this.node = node;
    this.sync();
    if (changed && !this.editor) this.draw(node.attrs.tex as string);
    return true;
  }

  selectNode() {
    this.dom.classList.add("ProseMirror-selectednode");
    // A new, empty equation opens for typing at once.
    if (!(this.node.attrs.tex as string) && this.view.editable) queueMicrotask(() => this.open());
  }

  deselectNode() {
    this.dom.classList.remove("ProseMirror-selectednode");
  }

  stopEvent(event: Event): boolean {
    return !!this.editor && this.editor.contains(event.target as Node);
  }

  ignoreMutation(): boolean {
    return true;
  }

  destroy() {
    views.delete(this.dom);
  }
}
