import { For, Show, createMemo } from "solid-js";
import { Button, EmptyState, EmptyStateDescription, EmptyStateTitle } from "@algorisys/zen-ui-solid";
import { useFolderVersion } from "./reactive";
import type { Workspace } from "./workspace";

export function TrashView(props: { ws: Workspace }) {
  const folder = props.ws.folder;
  const version = useFolderVersion(folder);
  const items = createMemo(() => {
    version();
    return folder.trashed();
  });
  const when = (t: number) => new Date(t).toLocaleString();

  return (
    <section class="dt-page">
      <h1 class="dt-heading">Trash</h1>
      <Show
        when={items().length}
        fallback={
          <EmptyState>
            <EmptyStateTitle>The trash is empty</EmptyStateTitle>
            <EmptyStateDescription>Pages you delete stay here until you delete them for good.</EmptyStateDescription>
          </EmptyState>
        }
      >
        <ul class="dt-trash">
          <For each={items()}>
            {(p) => (
              <li>
                <span class="dt-trash-name">
                  {p.icon ? `${p.icon} ` : ""}
                  {p.name || "Untitled"}
                </span>
                <span class="dt-muted">deleted {when(p.deletedAt)}</span>
                <Button size="sm" variant="outline" onClick={() => folder.restore(p.id)}>
                  Restore
                </Button>
                <Button size="sm" variant="ghost" color="error" onClick={() => void props.ws.deleteForever(p.id)}>
                  Delete for good
                </Button>
              </li>
            )}
          </For>
        </ul>
      </Show>
    </section>
  );
}
