import { Plugin, PluginKey, type EditorState, type Transaction } from "prosemirror-state";
import type { EditorView } from "prosemirror-view";
import { inListBlock } from "./structure";

/**
 * Tracks a "/" command being typed: where it started and the query after it.
 * The plugin only keeps state; a binding draws the menu and handles its keys
 * through `onKeyDown`.
 */
export interface SlashState {
  active: boolean;
  /** Position of the "/" itself. */
  from: number;
  query: string;
}

export const slashKey = new PluginKey<SlashState>("zbe-slash");

const CLOSED: SlashState = { active: false, from: 0, query: "" };

export interface SlashOptions {
  /** Keys while the menu is open (arrows, Enter, Escape). Return true when handled. */
  onKeyDown?: (event: KeyboardEvent) => boolean;
  /** Called after every change to the slash state, with the editor view. */
  onChange?: (state: SlashState, view: EditorView) => void;
}

export function closeSlash(tr: Transaction): Transaction {
  return tr.setMeta(slashKey, CLOSED);
}

export function slashPlugin(opts: SlashOptions = {}) {
  return new Plugin<SlashState>({
    key: slashKey,
    state: {
      init: () => CLOSED,
      apply(tr, prev, _old, state) {
        const meta = tr.getMeta(slashKey) as SlashState | undefined;
        if (meta) return meta;
        if (!prev.active) return prev;
        const from = tr.mapping.map(prev.from);
        const { $head, empty } = state.selection;
        // Close when the cursor leaves the command, the "/" is gone, or the query gets long.
        if (!empty || $head.pos <= from || state.doc.textBetween(from, Math.min(from + 1, state.doc.content.size)) !== "/") {
          return CLOSED;
        }
        const query = state.doc.textBetween(from + 1, $head.pos, "\n");
        if (query.length > 32 || query.includes("\n") || /\s{2}$/.test(query)) return CLOSED;
        return { active: true, from, query };
      },
    },
    props: {
      handleTextInput(view, from, _to, text) {
        if (text !== "/") return false;
        const $from = view.state.doc.resolve(from);
        // Only in blocks of the page or a column: not in table cells and the like.
        if ($from.parent.type.spec.code || !inListBlock($from)) return false;
        const before = $from.parent.textBetween(Math.max(0, $from.parentOffset - 1), $from.parentOffset);
        if (before !== "" && !/\s/.test(before)) return false;
        const tr = view.state.tr.insertText("/", from).setMeta(slashKey, { active: true, from, query: "" });
        view.dispatch(tr);
        return true;
      },
      handleKeyDown(view, event) {
        const s = slashKey.getState(view.state);
        if (!s?.active) return false;
        if (event.key === "Escape") {
          view.dispatch(closeSlash(view.state.tr));
          return true;
        }
        return opts.onKeyDown?.(event) ?? false;
      },
    },
    view() {
      let last: SlashState = CLOSED;
      return {
        update(view) {
          const s = slashKey.getState(view.state) ?? CLOSED;
          if (s !== last) {
            last = s;
            opts.onChange?.(s, view);
          }
        },
      };
    },
  });
}

/** Delete the "/query" text and close the menu. Run before an item's command. */
export function removeSlashText(state: EditorState): Transaction | null {
  const s = slashKey.getState(state);
  if (!s?.active) return null;
  return closeSlash(state.tr.delete(s.from, state.selection.head));
}

/** Type a "/" at the cursor and open the menu (used by the "+" button). */
export function openSlash(view: EditorView) {
  const { from } = view.state.selection;
  view.dispatch(view.state.tr.insertText("/", from).setMeta(slashKey, { active: true, from, query: "" }));
  view.focus();
}
