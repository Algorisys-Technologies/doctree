import { For, Show, createMemo, createResource, createSignal } from "solid-js";
import { Button, DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuTrigger, Icon } from "@algorisys/zen-ui-solid";
import { PageHeader } from "../PageHeader";
import { useDocVersion } from "../reactive";
import type { Workspace } from "../workspace";
import { Board } from "./Board";
import { Grid } from "./Grid";
import { RowSheet } from "./RowSheet";
import { useDatabase } from "./useDatabase";
import { ViewBar } from "./ViewBar";

/** A database page: its title, its views as tabs, and the current view. The database doc has the page's id. */
export function DatabasePage(props: { ws: Workspace; pageId: string }) {
  const folder = props.ws.folder;
  const folderVersion = useDocVersion(folder.doc);
  const meta = createMemo(() => (folderVersion(), folder.meta(props.pageId)));
  const isGuest = props.ws.role === "guest";

  const open = useDatabase(props.ws, props.pageId);
  const db = open.db;
  const [loaded] = createResource(() => open.ready.then(() => true));
  const readOnly = () => !props.ws.canEdit(props.pageId);

  const views = createMemo(() => (open.version(), db.viewIds()));
  const [chosen, setChosen] = createSignal<string | null>(null);
  const viewId = () => {
    const c = chosen();
    return c && views().includes(c) ? c : views()[0];
  };
  const [editingFilter, setEditingFilter] = createSignal<number | null>(null);
  const [renaming, setRenaming] = createSignal<string | null>(null);
  const [openRow, setOpenRow] = createSignal<string | null>(null);

  const filterBy = (fieldId: string) => {
    const v = viewId();
    if (!v) return;
    const f = db.field(fieldId);
    if (!f) return;
    const now = db.filters(v);
    db.setFilters(v, [
      ...now,
      {
        fieldId,
        op: f.type === "checkbox" ? "checked" : f.type === "number" || f.type === "select" || f.type === "date" ? "is" : "contains",
      },
    ]);
    setEditingFilter(now.length);
  };

  return (
    <Show when={meta()} fallback={<p class="dt-empty">{isGuest ? "This page is not shared with you." : "This page does not exist."}</p>}>
      {(m) => (
        <article class="dt-page dt-database-page">
          <PageHeader ws={props.ws} pageId={props.pageId} name={m().name} />
          <Show when={isGuest}>
            <p class="dt-empty">Databases cannot be shared with guests yet.</p>
          </Show>
          <Show when={!isGuest && loaded()}>
            <Show
              when={viewId()}
              fallback={
                <div class="dt-empty">
                  <p>This database is empty.</p>
                  <Show when={!readOnly()}>
                    <Button size="sm" onClick={() => db.init(props.ws.userId)}>
                      Set it up
                    </Button>
                  </Show>
                </div>
              }
            >
              {(v) => (
                <>
                  <div class="dt-views" role="tablist" aria-label="Views">
                    <For each={views()}>
                      {(id) => (
                        <Show
                          when={renaming() !== id}
                          fallback={
                            <input
                              class="dt-view-rename"
                              aria-label="View name"
                              value={db.view(id)?.name ?? ""}
                              autofocus
                              onBlur={(e) => {
                                db.renameView(id, e.currentTarget.value.trim() || "Grid");
                                setRenaming(null);
                              }}
                              onKeyDown={(e) => {
                                if (e.key === "Enter" || e.key === "Escape") e.currentTarget.blur();
                              }}
                            />
                          }
                        >
                          <button
                            type="button"
                            role="tab"
                            class="dt-view-tab"
                            aria-selected={id === v()}
                            title={readOnly() ? undefined : "Double-click to rename"}
                            onClick={() => setChosen(id)}
                            onDblClick={() => !readOnly() && setRenaming(id)}
                          >
                            <Icon name={db.view(id)?.layout === "board" ? "chart" : "menu"} size={13} />
                            {(open.version(), db.view(id)?.name || "Untitled")}
                          </button>
                        </Show>
                      )}
                    </For>
                    <Show when={!readOnly()}>
                      <DropdownMenu>
                        <DropdownMenuTrigger class="dt-icon-btn" aria-label="Add a view">
                          <Icon name="plus" size={14} />
                        </DropdownMenuTrigger>
                        <DropdownMenuContent>
                          <DropdownMenuItem onSelect={() => setChosen(db.addView(`Grid ${views().length + 1}`, "grid"))}>
                            <Icon name="menu" size={14} /> Grid
                          </DropdownMenuItem>
                          <DropdownMenuItem onSelect={() => setChosen(db.addView(`Board ${views().length + 1}`, "board"))}>
                            <Icon name="chart" size={14} /> Board
                          </DropdownMenuItem>
                        </DropdownMenuContent>
                      </DropdownMenu>
                      <Show when={views().length > 1}>
                        <button type="button" class="dt-icon-btn" aria-label="Delete this view" onClick={() => db.deleteView(v())}>
                          <Icon name="trash" size={14} />
                        </button>
                      </Show>
                    </Show>
                  </div>
                  <ViewBar
                    db={db}
                    viewId={v()}
                    version={open.version()}
                    readOnly={readOnly()}
                    editingFilter={editingFilter()}
                    onEditingFilter={setEditingFilter}
                  />
                  <Show when={v()} keyed>
                    {(id) => (
                      <>
                        <Show
                          when={(open.version(), db.view(id)?.layout === "board")}
                          fallback={
                            <Grid ws={props.ws} open={open} viewId={id} readOnly={readOnly()} onFilter={filterBy} onOpenRow={setOpenRow} />
                          }
                        >
                          <Board ws={props.ws} open={open} viewId={id} readOnly={readOnly()} onOpenRow={setOpenRow} />
                        </Show>
                        <RowSheet
                          ws={props.ws}
                          open={open}
                          viewId={id}
                          rowId={openRow()}
                          readOnly={readOnly()}
                          onClose={() => setOpenRow(null)}
                        />
                      </>
                    )}
                  </Show>
                </>
              )}
            </Show>
          </Show>
        </article>
      )}
    </Show>
  );
}
