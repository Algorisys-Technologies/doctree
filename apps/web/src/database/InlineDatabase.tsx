import { Show, createMemo, createSignal } from "solid-js";
import { render } from "solid-js/web";
import { Icon } from "@algorisys/zen-ui-solid";
import { defaultBlockItems, insertEmbed, type BlockItem, type EmbedRenderer } from "@doctree/block-editor-core";
import { useFolderVersion } from "../reactive";
import { go } from "../route";
import type { Workspace } from "../workspace";
import { createDatabasePage } from "./create";
import { DatabaseViews } from "./DatabaseViews";

/** A database shown inside a document: its name, a link to its page, and its views. */
function InlineDatabase(props: { ws: Workspace; pageId: string; editable: boolean }) {
  const folder = props.ws.folder;
  const version = useFolderVersion(folder);
  const meta = createMemo(() => (version(), folder.isTrashed(props.pageId) ? undefined : folder.meta(props.pageId)));
  const readOnly = () => !props.editable || !props.ws.canEdit(props.pageId);
  return (
    <Show when={meta()} fallback={<p class="dt-empty dt-small">This database was deleted or is not shared with you.</p>}>
      {(m) => (
        <section class="dt-inline-db" aria-label={m().name || "Untitled database"}>
          <header class="dt-inline-db-head">
            <Show when={!readOnly()} fallback={<h3 class="dt-inline-db-name">{m().name || "Untitled"}</h3>}>
              <input
                class="dt-inline-db-name"
                aria-label="Database name"
                placeholder="Untitled"
                value={m().name}
                onChange={(e) => folder.rename(props.pageId, e.currentTarget.value.trim())}
                onKeyDown={(e) => e.key === "Enter" && e.currentTarget.blur()}
              />
            </Show>
            <button
              type="button"
              class="dt-icon-btn"
              aria-label="Open as a page"
              title="Open as a page"
              onClick={() => go({ name: "page", id: props.pageId })}
            >
              <Icon name="external-link" size={14} />
            </button>
          </header>
          <DatabaseViews ws={props.ws} pageId={props.pageId} readOnly={readOnly()} />
        </section>
      )}
    </Show>
  );
}

/** The editor's embed renderer for a document: draws inline databases. */
export function databaseEmbeds(ws: Workspace): EmbedRenderer {
  return (host, attrs, ctx) => {
    if (attrs.kind !== "database") return undefined;
    const [editable, setEditable] = createSignal(ctx.editable);
    const dispose = render(() => <InlineDatabase ws={ws} pageId={attrs.ref} editable={editable()} />, host);
    return {
      update: (_, next) => setEditable(next.editable),
      destroy: dispose,
    };
  };
}

/** Slash-menu items for a document: the built-in blocks, plus a new inline database (a child page of `pageId`). */
export function documentBlockItems(ws: Workspace, pageId: string): BlockItem[] {
  return [
    ...defaultBlockItems(),
    {
      id: "database",
      group: "Database",
      title: "Database",
      description: "A grid inside this page",
      icon: "▦",
      keywords: ["database", "table", "grid", "board", "calendar", "gallery", "list", "timeline"],
      command: (state, dispatch, view) => {
        if (!dispatch) return true;
        const { id } = createDatabasePage(ws, pageId);
        return insertEmbed("database", id)(state, dispatch, view);
      },
    },
  ];
}
