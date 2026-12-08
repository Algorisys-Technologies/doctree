import { Plugin, PluginKey, type EditorState } from "prosemirror-state";
import { Decoration, DecorationSet, type EditorView } from "prosemirror-view";
import { ySyncPluginKey } from "y-prosemirror";
import { resolveAnchor, type Anchor } from "./anchors";

export const commentsKey = new PluginKey("dt-comments");

export interface CommentMarks {
  /** The threads to highlight. */
  threads(): Array<{ id: string; anchor: Anchor }>;
  /** The thread being looked at, highlighted more strongly. */
  active(): string | null;
  /** A highlight was clicked. */
  onPick(id: string): void;
  /** The editor's state changed (the panel orders threads by where they are). */
  onUpdate?(view: EditorView): void;
}

/** Tell the plugin that the threads or the active one changed. */
export function refreshComments(view: EditorView) {
  view.dispatch(view.state.tr.setMeta(commentsKey, true).setMeta("addToHistory", false));
}

/**
 * Highlights commented text. Decorations, not marks: the page's doc never
 * changes, so read-only readers can comment too and nothing leaks into exports.
 *
 * A local edit reaches the Yjs doc only after ProseMirror applied it, so the
 * anchors are read again only when Yjs is up to date: on a remote change (or
 * undo, which goes through Yjs), and on `refreshComments`. Local edits just
 * move the highlights along.
 */
export function commentsPlugin(marks: CommentMarks) {
  const build = (state: EditorState, doc = state.doc) => {
    const active = marks.active();
    const decos: Decoration[] = [];
    for (const t of marks.threads()) {
      const range = resolveAnchor(state, t.anchor, doc);
      if (!range) continue;
      decos.push(
        Decoration.inline(range.from, range.to, {
          class: t.id === active ? "dt-comment dt-comment-active" : "dt-comment",
          "data-comment": t.id,
        }),
      );
    }
    return DecorationSet.create(doc, decos);
  };
  return new Plugin<DecorationSet>({
    key: commentsKey,
    state: {
      init: () => DecorationSet.empty,
      apply(tr, set, old, state) {
        const sync = tr.getMeta(ySyncPluginKey) as { isChangeOrigin?: boolean } | undefined;
        // This plugin's state is computed before the sync plugin's: its binding is in `old`.
        if (tr.getMeta(commentsKey) || sync?.isChangeOrigin) return build(ySyncPluginKey.getState(state) ? state : old, tr.doc);
        return tr.docChanged ? set.map(tr.mapping, tr.doc) : set;
      },
    },
    props: {
      decorations: (state) => commentsKey.getState(state) as DecorationSet,
      handleClick(view, _pos, event) {
        const el = (event.target as HTMLElement | null)?.closest?.("[data-comment]");
        if (el && view.dom.contains(el)) marks.onPick(el.getAttribute("data-comment")!);
        return false;
      },
    },
    view: () => ({
      update: (view) => marks.onUpdate?.(view),
    }),
  });
}
