import { Show, createMemo } from "solid-js";
import { PageHeader } from "../PageHeader";
import { useFolderVersion } from "../reactive";
import type { Workspace } from "../workspace";
import { DatabaseViews } from "./DatabaseViews";
/** A database page: its title, its views as tabs, and the current view. The database doc has the page's id. */
export function DatabasePage(props: { ws: Workspace; pageId: string }) {
  const folder = props.ws.folder;
  const folderVersion = useFolderVersion(folder);
  const meta = createMemo(() => (folderVersion(), folder.meta(props.pageId)));
  const isGuest = props.ws.role === "guest";

  return (
    <Show when={meta()} fallback={<p class="dt-empty">{isGuest ? "This page is not shared with you." : "This page does not exist."}</p>}>
      {(m) => (
        <article class="dt-page dt-database-page">
          <PageHeader ws={props.ws} pageId={props.pageId} name={m().name} />
          <DatabaseViews ws={props.ws} pageId={props.pageId} />
        </article>
      )}
    </Show>
  );
}
