import { Show, createEffect, createMemo, createResource, createSignal, on, onCleanup } from "solid-js";
import { Alert, AlertDescription } from "@algorisys/zen-ui-solid";
import { TextSelection } from "prosemirror-state";
import type { EditorView } from "prosemirror-view";
import { ApiError } from "./api";
import { PageHeader } from "./PageHeader";
import { BlockEditor, type BlockEditorHandle } from "@doctree/block-editor-solid";
import { yjsAdapter } from "@doctree/block-editor-core/yjs";
import { useFolderVersion } from "./reactive";
import { contentOf, type Workspace } from "./workspace";
import { databaseEmbeds, documentBlockItems } from "./database/InlineDatabase";
import { tocBlockItem, tocEmbeds } from "./blocks/Toc";
import { linkBlockItems, linkEmbeds } from "./blocks/Links";
import { syncedBlockItem, syncedEmbeds } from "./blocks/Synced";
import { AiToolbarButton, aiBlockItems } from "./ai/assist";
import type { ThreadInfo } from "./api";
import { route } from "./route";
import { anchorOf, resolveAnchor } from "./comments/anchors";
import { CommentsPanel } from "./comments/CommentsPanel";
import { commentsPlugin, refreshComments } from "./comments/plugin";
import { createCommentStore, threadAnchor } from "./comments/store";
import { Backlinks } from "./links/Backlinks";
import { linkBlockItem, pageMentions } from "./links/links";
import { renderMath } from "./math";
import { pageEmbeds, subPageBlockItem } from "./links/SubPage";
import { watchSubPages } from "./links/subpages";
import type { EmbedRenderer } from "@doctree/block-editor-core";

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
  // Sub-page blocks: deleting one trashes its page; undo brings it back.
  let stopSubPages: (() => void) | undefined;
  let closed = false;
  onCleanup(() => {
    closed = true;
    stopSubPages?.();
  });
  void page.ready.then(() => {
    if (closed) return;
    stopSubPages = watchSubPages(contentOf(page.doc), props.ws.folder, () => props.ws.userId, () => props.ws.canEdit(props.pageId));
  });
  const databases = databaseEmbeds(props.ws);
  const subPages = pageEmbeds(props.ws);
  const links = linkEmbeds(props.ws.session, props.ws.id);
  const synced = syncedEmbeds(props.ws);
  const embeds: EmbedRenderer = (host, attrs, ctx) =>
    databases(host, attrs, ctx) ?? subPages(host, attrs, ctx) ?? tocEmbeds(host, attrs, ctx) ?? links(host, attrs, ctx) ?? synced(host, attrs, ctx);


  let editor: BlockEditorHandle | undefined;
  const [view, setView] = createSignal<EditorView>();
  const [editVersion, setEditVersion] = createSignal(0);

  // Comments: for pages of a cloud workspace.
  const comments = props.ws.session ? createCommentStore(props.ws, props.pageId, () => {
    const v = view();
    if (v) refreshComments(v);
  }) : null;
  const marks = comments
    ? commentsPlugin({
        threads: () => {
          const shown = comments.data().threads.filter((t) => !t.resolvedAt || t.id === comments.active());
          const list = shown.map((t) => ({ id: t.id, anchor: threadAnchor(t) }));
          const d = comments.draft();
          if (d) list.push({ id: "draft", anchor: d.anchor });
          return list;
        },
        active: () => (comments.draft() ? "draft" : comments.active()),
        onPick(id) {
          if (id === "draft") return;
          comments.setActive(id);
          comments.setOpen(true);
        },
        onUpdate: () => setEditVersion((n) => n + 1),
      })
    : null;
  const openCount = () => comments?.data().threads.filter((t) => !t.resolvedAt).length ?? 0;

  /** Select a thread's text in the page and bring it into view. */
  const jumpTo = (t: ThreadInfo) => {
    const v = view();
    if (!v) return;
    const range = resolveAnchor(v.state, threadAnchor(t));
    if (!range) return;
    v.dispatch(v.state.tr.setSelection(TextSelection.create(v.state.doc, range.from, range.to)));
    const dom = v.domAtPos(range.from).node;
    (dom instanceof Element ? dom : dom.parentElement)?.scrollIntoView({ block: "center", behavior: "smooth" });
  };

  const startComment = (v: EditorView) => {
    if (!comments) return;
    const { from, to } = v.state.selection;
    const anchor = anchorOf(v.state, from, to);
    if (!anchor || from === to) return;
    comments.setActive(null);
    comments.setDraft({ anchor, quote: v.state.doc.textBetween(from, to, " ", " ").slice(0, 1000) });
    comments.setOpen(true);
  };

  // A link to a thread (from the inbox or an email) opens it.
  if (comments) {
    createEffect(
      on([() => route(), loaded, comments.loaded, view] as const, ([r, isLoaded, threadsLoaded, v]) => {
        if (r.name !== "page" || !r.thread || !isLoaded || !threadsLoaded || !v) return;
        const t = comments.data().threads.find((x) => x.id === r.thread);
        if (!t) return;
        comments.setOpen(true);
        comments.setActive(t.id);
        jumpTo(t);
      }),
    );
  }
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
          ? "The file could not be uploaded."
          : "Uploading files needs a connection.",
    );
    clearTimeout(errorTimer);
    errorTimer = setTimeout(() => setUploadError(""), 6000);
  };
  onCleanup(() => clearTimeout(errorTimer));

  // Links show pages' names as they are now: draw them again when pages change.
  createEffect(on(version, () => editor?.refreshMentions(), { defer: true }));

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
        <div class="dt-page-wrap" classList={{ "dt-with-comments": !!comments?.open() }}>
        <article class="dt-page" on:zbe-upload-error={onUploadError}>
          <Show when={uploadError()}>
            <Alert color="error" variant="soft" class="dt-upload-error">
              <AlertDescription>{uploadError()}</AlertDescription>
            </Alert>
          </Show>
          <PageHeader
            ws={props.ws}
            pageId={props.pageId}
            name={m().name}
            onLeaveTitle={focusEditorStart}
            actions={
              comments ? (
                <button
                  type="button"
                  class="dt-icon-btn dt-comments-btn"
                  aria-pressed={comments.open()}
                  aria-label={`Comments (${openCount()} open)`}
                  title="Comments"
                  onClick={() => comments.setOpen(!comments.open())}
                >
                  💬<Show when={openCount() > 0}> {openCount()}</Show>
                </button>
              ) : undefined
            }
          />
          <Show when={loaded()}>
            <BlockEditor
              class="dt-editor"
              adapter={yjsAdapter({ fragment: contentOf(page.doc), awareness: page.awareness })}
              files={props.ws.files}
              embeds={embeds}
              math={renderMath}
              items={[...documentBlockItems(props.ws, props.pageId), subPageBlockItem(props.ws, props.pageId), linkBlockItem(), tocBlockItem, syncedBlockItem, ...linkBlockItems, ...aiBlockItems(props.ws)]}
              mentions={pageMentions(props.ws, props.pageId)}
              plugins={marks ? [marks] : undefined}
              toolbarExtra={
                props.ws.ai() || comments
                  ? (v) => (
                      <>
                        <Show when={props.ws.ai() && canEdit()}>
                          <AiToolbarButton ws={props.ws} view={v} />
                        </Show>
                        <Show when={comments && props.ws.canComment(props.pageId)}>
                          <button type="button" class="zbe-fmt" title="Comment on this text" onClick={() => startComment(v)}>
                            💬 Comment
                          </button>
                        </Show>
                      </>
                    )
                  : undefined
              }
              editable={canEdit()}
              onReady={(ed) => {
                editor = ed;
                setView(ed.view);
                if (comments) refreshComments(ed.view);
                if (focusWhenReady) ed.view.focus();
              }}
            />
          </Show>
          <Show when={props.ws.session}>
            <Backlinks ws={props.ws} pageId={props.pageId} />
          </Show>
        </article>
        <Show when={comments?.open()}>
          <CommentsPanel ws={props.ws} store={comments!} view={view} version={editVersion} onJump={jumpTo} canComment={() => props.ws.canComment(props.pageId)} />
        </Show>
        </div>
      )}
    </Show>
  );
}
