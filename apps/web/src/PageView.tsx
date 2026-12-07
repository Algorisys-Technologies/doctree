import { Show, createMemo, createResource, onCleanup } from "solid-js";
import { BlockEditor, type BlockEditorHandle } from "@doctree/block-editor-solid";
import { yjsAdapter } from "@doctree/block-editor-core/yjs";
import { useDocVersion } from "./reactive";
import { contentOf, type Workspace } from "./workspace";

/** One page: its title (stored in the folder) and its blocks (stored in its own doc). */
export function PageView(props: { ws: Workspace; pageId: string }) {
  const folder = props.ws.folder;
  const version = useDocVersion(folder.doc);
  const meta = createMemo(() => {
    version();
    return folder.meta(props.pageId);
  });

  const page = props.ws.openPage(props.pageId);
  onCleanup(() => void page.destroy());
  const [loaded] = createResource(() => page.ready.then(() => true));

  let editor: BlockEditorHandle | undefined;
  let title: HTMLInputElement | undefined;

  // Enter in the title moves to the editor, once it exists.
  let focusWhenReady = false;
  const focusEditorStart = () => {
    const view = editor?.view;
    if (!view) {
      focusWhenReady = true;
      return;
    }
    view.focus();
  };

  return (
    <Show when={meta()} fallback={<p class="dt-empty">This page does not exist.</p>}>
      {(m) => (
        <article class="dt-page">
          <input
            ref={title}
            class="dt-title"
            value={m().name}
            placeholder="Untitled"
            aria-label="Page title"
            autofocus={m().name === ""}
            onInput={(e) => folder.rename(props.pageId, e.currentTarget.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter" || e.key === "ArrowDown") {
                e.preventDefault();
                focusEditorStart();
              }
            }}
          />
          <Show when={loaded()}>
            <BlockEditor
              class="dt-editor"
              adapter={yjsAdapter({ fragment: contentOf(page.doc), awareness: page.awareness })}
              onReady={(ed) => {
                editor = ed;
                if (focusWhenReady) ed.view.focus();
              }}
            />
          </Show>
        </article>
      )}
    </Show>
  );
}
