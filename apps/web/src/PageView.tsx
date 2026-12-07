import { Show, createMemo, createResource, createSignal, onCleanup } from "solid-js";
import { Alert, AlertDescription } from "@algorisys/zen-ui-solid";
import { ApiError } from "./api";
import { PageHeader } from "./PageHeader";
import { BlockEditor, type BlockEditorHandle } from "@doctree/block-editor-solid";
import { yjsAdapter } from "@doctree/block-editor-core/yjs";
import { useFolderVersion } from "./reactive";
import { contentOf, type Workspace } from "./workspace";
import { databaseEmbeds, documentBlockItems } from "./database/InlineDatabase";
import { AiToolbarButton, aiBlockItems } from "./ai/assist";

/** One page: its title (stored in the folder) and its blocks (stored in its own doc). */
export function PageView(props: { ws: Workspace; pageId: string }) {
  const folder = props.ws.folder;
  const version = useFolderVersion(folder);
  const meta = createMemo(() => {
    version();
    return folder.meta(props.pageId);
  });

  const page = props.ws.openPage(props.pageId);
  onCleanup(() => void page.destroy());
  const [loaded] = createResource(() => page.ready.then(() => true));

  let editor: BlockEditorHandle | undefined;
  const isGuest = props.ws.role === "guest";
  const canEdit = () => props.ws.canEdit(props.pageId);

  // Failed uploads are reported here for a few seconds.
  const [uploadError, setUploadError] = createSignal("");
  let errorTimer: ReturnType<typeof setTimeout> | undefined;
  const onUploadError = (e: Event) => {
    const err = (e as CustomEvent<{ error?: unknown }>).detail?.error;
    setUploadError(
      err instanceof ApiError
        ? err.message
        : navigator.onLine
          ? "The image could not be uploaded."
          : "Uploading images needs a connection.",
    );
    clearTimeout(errorTimer);
    errorTimer = setTimeout(() => setUploadError(""), 6000);
  };
  onCleanup(() => clearTimeout(errorTimer));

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
    <Show when={meta()} fallback={<p class="dt-empty">{isGuest ? "This page is not shared with you." : "This page does not exist."}</p>}>
      {(m) => (
        <article class="dt-page" on:zbe-upload-error={onUploadError}>
          <Show when={uploadError()}>
            <Alert color="error" variant="soft" class="dt-upload-error">
              <AlertDescription>{uploadError()}</AlertDescription>
            </Alert>
          </Show>
          <PageHeader ws={props.ws} pageId={props.pageId} name={m().name} onLeaveTitle={focusEditorStart} />
          <Show when={loaded()}>
            <BlockEditor
              class="dt-editor"
              adapter={yjsAdapter({ fragment: contentOf(page.doc), awareness: page.awareness })}
              files={props.ws.files}
              embeds={databaseEmbeds(props.ws)}
              items={[...documentBlockItems(props.ws, props.pageId), ...aiBlockItems(props.ws)]}
              toolbarExtra={props.ws.ai() ? (view) => <AiToolbarButton ws={props.ws} view={view} /> : undefined}
              editable={canEdit()}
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
