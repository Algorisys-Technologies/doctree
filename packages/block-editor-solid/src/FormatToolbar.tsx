import { For, Show, createMemo, createSignal, type JSX } from "solid-js";
import { Portal } from "solid-js/web";
import { toggleMark } from "prosemirror-commands";
import type { MarkType } from "prosemirror-model";
import { TextSelection, type EditorState } from "prosemirror-state";
import type { EditorView } from "prosemirror-view";
import { schema } from "@doctree/block-editor-core";
import type { BlockEditorMessages } from "./messages";

function markActive(state: EditorState, type: MarkType): boolean {
  const { from, $from, to, empty } = state.selection;
  if (empty) return Boolean(type.isInSet(state.storedMarks ?? $from.marks()));
  return state.doc.rangeHasMark(from, to, type);
}

export interface FormatToolbarProps {
  view: EditorView | undefined;
  /** Bumped on every editor update, so the toolbar re-reads the selection. */
  version: number;
  focused: boolean;
  messages: BlockEditorMessages;
  /**
   * More buttons at the end of the bubble, from the app. In a read-only editor
   * the bubble shows only these (for actions that do not change the text).
   */
  extra?: (view: EditorView) => JSX.Element;
}

/** Whether the page's own selection (the DOM's) lies in `view`: read-only editors never take focus. */
function selectedIn(view: EditorView): boolean {
  const sel = view.dom.ownerDocument.getSelection();
  return !!sel && !sel.isCollapsed && !!sel.anchorNode && view.dom.contains(sel.anchorNode) && !!sel.focusNode && view.dom.contains(sel.focusNode);
}

/** The bubble over a text selection: marks and links (and the app's buttons). */
export function FormatToolbar(props: FormatToolbarProps) {
  const [linking, setLinking] = createSignal(false);
  let input: HTMLInputElement | undefined;

  const info = createMemo(() => {
    props.version;
    const view = props.view;
    if (!view) return null;
    const editable = view.editable;
    if (!editable && !props.extra) return null;
    const sel = view.state.selection;
    if (!(sel instanceof TextSelection) || sel.empty || (editable && sel.$from.parent.type.spec.code)) return null;
    if (editable ? !props.focused && !linking() : !selectedIn(view)) return null;
    const start = view.coordsAtPos(sel.from);
    const end = view.coordsAtPos(sel.to);
    return { left: (start.left + end.left) / 2, top: Math.min(start.top, end.top), state: view.state, editable };
  });

  const m = schema.marks;
  const buttons = () => [
    { mark: m.bold!, label: props.messages.bold, text: "B", cls: "zbe-fmt-bold" },
    { mark: m.italic!, label: props.messages.italic, text: "I", cls: "zbe-fmt-italic" },
    { mark: m.underline!, label: props.messages.underline, text: "U", cls: "zbe-fmt-underline" },
    { mark: m.strike!, label: props.messages.strike, text: "S", cls: "zbe-fmt-strike" },
    { mark: m.inlineCode!, label: props.messages.inlineCode, text: "</>", cls: "zbe-fmt-code" },
  ];

  const run = (mark: MarkType) => {
    const view = props.view!;
    toggleMark(mark)(view.state, view.dispatch);
  };

  const applyLink = (href: string) => {
    const view = props.view!;
    const { from, to } = view.state.selection;
    const tr = view.state.tr.removeMark(from, to, m.link!);
    if (href.trim()) tr.addMark(from, to, m.link!.create({ href: href.trim() }));
    view.dispatch(tr);
    setLinking(false);
    view.focus();
  };

  return (
    <Show when={info()}>
      {(i) => (
        <Portal>
          <div
            class="zbe-toolbar"
            role="toolbar"
            style={{ left: `${i().left}px`, top: `${i().top - 8}px` }}
            onMouseDown={(e) => {
              if (e.target !== input) e.preventDefault();
            }}
          >
            <Show
              when={!linking()}
              fallback={
                <input
                  ref={(el) => {
                    input = el;
                    queueMicrotask(() => el.focus());
                  }}
                  class="zbe-link-input"
                  placeholder={props.messages.linkPlaceholder}
                  onKeyDown={(e) => {
                    if (e.key === "Enter") applyLink(e.currentTarget.value);
                    if (e.key === "Escape") {
                      setLinking(false);
                      props.view?.focus();
                    }
                  }}
                  onBlur={() => setLinking(false)}
                />
              }
            >
              <Show when={i().editable}>
                <For each={buttons()}>
                  {(b) => (
                    <button
                      type="button"
                      class={`zbe-fmt ${b.cls}`}
                      aria-label={b.label}
                      title={b.label}
                      aria-pressed={markActive(i().state, b.mark)}
                      onClick={() => run(b.mark)}
                    >
                      {b.text}
                    </button>
                  )}
                </For>
                <span class="zbe-toolbar-sep" />
                <Show
                  when={markActive(i().state, m.link!)}
                  fallback={
                    <button type="button" class="zbe-fmt" title={props.messages.link} onClick={() => setLinking(true)}>
                      {props.messages.link}
                    </button>
                  }
                >
                  <button type="button" class="zbe-fmt" aria-pressed="true" title={props.messages.removeLink} onClick={() => applyLink("")}>
                    {props.messages.link}
                  </button>
                </Show>
              </Show>
              <Show when={props.extra}>
                {(extra) => (
                  <>
                    <Show when={i().editable}>
                      <span class="zbe-toolbar-sep" />
                    </Show>
                    {extra()(props.view!)}
                  </>
                )}
              </Show>
            </Show>
          </div>
        </Portal>
      )}
    </Show>
  );
}
