import { Show, createMemo, createSignal } from "solid-js";
import { render } from "solid-js/web";
import { insertEmbed, type BlockItem, type EmbedRenderer } from "@doctree/block-editor-core";
import { useFolderVersion } from "../reactive";
import { go } from "../route";
import type { Workspace } from "../workspace";

/** One sub-page block: the page's icon and name; a click opens it. */
function SubPageLink(props: { ws: Workspace; pageId: string; editable: boolean }) {
  const folder = props.ws.folder;
  const version = useFolderVersion(folder);
  const meta = createMemo(() => (version(), folder.meta(props.pageId)));
  const trashed = createMemo(() => (version(), folder.isTrashed(props.pageId)));
  return (
    <Show when={meta()} fallback={<p class="dt-subpage dt-subpage-gone">This page was deleted or is not shared with you.</p>}>
      {(m) => (
        <Show
          when={!trashed()}
          fallback={
            <p class="dt-subpage dt-subpage-gone">
              <span class="dt-subpage-icon">🗑</span>
              <span class="dt-subpage-name">{m().name || "Untitled"}</span>
              <span class="dt-small">is in the trash.</span>
              <Show when={props.editable && props.ws.canEdit(props.pageId)}>
                <button type="button" class="dt-link-btn" onClick={() => folder.restore(props.pageId)}>
                  Restore
                </button>
              </Show>
            </p>
          }
        >
          <button type="button" class="dt-subpage" onClick={() => go({ name: "page", id: props.pageId })}>
            <span class="dt-subpage-icon">{m().icon || (m().kind === "database" ? "🗂" : "📄")}</span>
            <span class="dt-subpage-name">{m().name || "Untitled"}</span>
          </button>
        </Show>
      )}
    </Show>
  );
}

/** The editor's embed renderer for sub-page blocks. */
export function pageEmbeds(ws: Workspace): EmbedRenderer {
  return (host, attrs, ctx) => {
    if (attrs.kind !== "page") return undefined;
    const [editable, setEditable] = createSignal(ctx.editable);
    const dispose = render(() => <SubPageLink ws={ws} pageId={attrs.ref} editable={editable()} />, host);
    return { update: (_, next) => setEditable(next.editable), destroy: dispose };
  };
}

/** The "Page" item of the "/" menu: a new child page of `pageId`, as a block here; opens it. */
export function subPageBlockItem(ws: Workspace, pageId: string): BlockItem {
  return {
    id: "subpage",
    group: "Basic",
    title: "Page",
    description: "A new page inside this one",
    icon: "📄",
    keywords: ["page", "subpage", "child", "new page", "nested"],
    command: (state, dispatch, view) => {
      if (!dispatch) return true;
      const id = ws.folder.addPage(pageId, { name: "", kind: "document" }, ws.userId);
      insertEmbed("page", id)(state, dispatch, view);
      // Open the new page once the block is saved here.
      setTimeout(() => go({ name: "page", id }), 0);
      return true;
    },
  };
}
