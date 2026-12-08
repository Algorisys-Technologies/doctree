import type { Node as PMNode } from "prosemirror-model";
import { Plugin, PluginKey, type EditorState, type Transaction } from "prosemirror-state";
import type { EditorView, NodeView } from "prosemirror-view";
import { schema } from "./schema";

/**
 * Mentions: inline references to things the app knows (pages, people…).
 * Typing the trigger ("[[" by default) opens a picker; the app searches, draws
 * the chosen item (its current name, so renames show) and opens it on click.
 * The document stores `kind`, `id` and the label at the time.
 */
export interface MentionItem {
  kind: string;
  id: string;
  label: string;
  icon?: string;
  /** A second line in the picker, e.g. where a page is. */
  hint?: string;
}

export interface MentionLook {
  label: string;
  icon?: string;
  /** The item is gone or not visible to this reader. */
  missing?: boolean;
}

export interface MentionOptions {
  /** What opens the picker. Default "[[". */
  trigger?: string;
  search(query: string): MentionItem[] | Promise<MentionItem[]>;
  /** How a mention looks now. Without it, the stored label. */
  describe?(kind: string, id: string): MentionLook | undefined;
  /** Clicked (or Enter on a selected mention). */
  open?(kind: string, id: string): void;
}

export interface MentionState {
  active: boolean;
  /** Position of the trigger's first character. */
  from: number;
  query: string;
}

export const mentionKey = new PluginKey<MentionState>("zbe-mention");
const CLOSED: MentionState = { active: false, from: 0, query: "" };

export function closeMention(tr: Transaction): Transaction {
  return tr.setMeta(mentionKey, CLOSED);
}

/**
 * Tracks the trigger being typed, like the slash menu. A binding draws the
 * picker (`onChange`) and handles its keys (`onKeyDown`).
 */
export function mentionPlugin(opts: {
  trigger?: string;
  onKeyDown?: (event: KeyboardEvent) => boolean;
  onChange?: (state: MentionState, view: EditorView) => void;
}) {
  const trigger = opts.trigger ?? "[[";
  return new Plugin<MentionState>({
    key: mentionKey,
    state: {
      init: () => CLOSED,
      apply(tr, prev, _old, state) {
        const meta = tr.getMeta(mentionKey) as MentionState | undefined;
        if (meta) return meta;
        if (!prev.active) return prev;
        const from = tr.mapping.map(prev.from);
        const { $head, empty } = state.selection;
        const start = from + trigger.length;
        if (!empty || $head.pos < start || state.doc.textBetween(from, Math.min(start, state.doc.content.size)) !== trigger) return CLOSED;
        const query = state.doc.textBetween(start, $head.pos, "\n");
        if (query.length > 60 || query.includes("\n") || query.includes("]")) return CLOSED;
        return { active: true, from, query };
      },
    },
    props: {
      handleTextInput(view, from, to, text) {
        const last = trigger.slice(-1);
        if (!text.endsWith(last) || from !== to) return false;
        const $from = view.state.doc.resolve(from);
        if ($from.parent.type.spec.code || !$from.parent.inlineContent) return false;
        const head = trigger.slice(0, -1);
        const before = $from.parent.textBetween(Math.max(0, $from.parentOffset - head.length), $from.parentOffset);
        if (text !== last || before !== head) return false;
        const at = from - head.length;
        view.dispatch(view.state.tr.insertText(text, from).setMeta(mentionKey, { active: true, from: at, query: "" }));
        return true;
      },
      handleKeyDown(view, event) {
        const s = mentionKey.getState(view.state);
        if (!s?.active) return false;
        if (event.key === "Escape") {
          view.dispatch(closeMention(view.state.tr));
          return true;
        }
        return opts.onKeyDown?.(event) ?? false;
      },
    },
    view() {
      let last: MentionState = CLOSED;
      return {
        update(view) {
          const s = mentionKey.getState(view.state) ?? CLOSED;
          if (s !== last) {
            last = s;
            opts.onChange?.(s, view);
          }
        },
      };
    },
  });
}

/** Replace the trigger and query with a mention of `item` (and a space after it). */
export function insertMention(state: EditorState, item: MentionItem): Transaction | null {
  const s = mentionKey.getState(state);
  const node = schema.nodes.mention!.create({ kind: item.kind, id: item.id, label: item.label });
  const from = s?.active ? s.from : state.selection.from;
  const to = s?.active ? state.selection.head : state.selection.to;
  const tr = state.tr.replaceWith(from, to, [node, schema.text(" ")]);
  return closeMention(tr);
}

/** Type the trigger at the cursor and open the picker (a slash item can do this). */
export function openMention(view: EditorView, trigger = "[[") {
  const { from } = view.state.selection;
  view.dispatch(view.state.tr.insertText(trigger, from).setMeta(mentionKey, { active: true, from, query: "" }));
  view.focus();
}

/** Draws a mention with the app's current look; a click opens it. */
export class MentionView implements NodeView {
  dom: HTMLElement;

  constructor(
    private node: PMNode,
    private opts: MentionOptions | undefined,
    private onDestroy?: (v: MentionView) => void,
  ) {
    this.dom = document.createElement("span");
    this.dom.className = "zbe-mention";
    this.dom.contentEditable = "false";
    this.dom.dataset.mentionKind = node.attrs.kind as string;
    this.dom.dataset.mentionId = node.attrs.id as string;
    this.dom.addEventListener("mousedown", (e) => {
      // A plain click opens; keep the editor from moving the cursor here first.
      if (e.button === 0 && !e.shiftKey && this.opts?.open) e.preventDefault();
    });
    this.dom.addEventListener("click", (e) => {
      if (e.button !== 0 || e.shiftKey || !this.opts?.open) return;
      e.preventDefault();
      this.opts.open(this.node.attrs.kind as string, this.node.attrs.id as string);
    });
    this.refresh();
  }

  /** Draw again, e.g. after the item was renamed. */
  refresh() {
    const a = this.node.attrs;
    const look = this.opts?.describe?.(a.kind as string, a.id as string);
    const label = look?.label || (a.label as string) || (a.id as string);
    this.dom.replaceChildren();
    if (look?.icon) {
      const icon = document.createElement("span");
      icon.className = "zbe-mention-icon";
      icon.textContent = look.icon;
      this.dom.append(icon);
    }
    const text = document.createElement("span");
    text.className = "zbe-mention-label";
    text.textContent = label;
    this.dom.append(text);
    this.dom.classList.toggle("zbe-mention-missing", !!look?.missing);
    this.dom.title = look?.missing ? `${label} (not available)` : label;
  }

  update(node: PMNode): boolean {
    if (node.type !== this.node.type) return false;
    this.node = node;
    this.refresh();
    return true;
  }

  ignoreMutation(): boolean {
    return true;
  }

  destroy() {
    this.onDestroy?.(this);
  }
}
