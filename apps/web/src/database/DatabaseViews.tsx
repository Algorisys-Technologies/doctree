import { For, Match, Show, Switch, createEffect, createMemo, createResource, createSignal } from "solid-js";
import { Button, DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuTrigger, Icon, toast } from "@algorisys/zen-ui-solid";
import type { Workspace } from "../workspace";
import { isDateLike, parseCsv } from "@doctree/model";
import { Board } from "./Board";
import { Calendar } from "./Calendar";
import { Gallery } from "./Gallery";
import { List } from "./List";
import { Timeline } from "./Timeline";
import { exportViewCsv } from "./csv";
import { CsvImportDialog } from "./CsvImportDialog";
import { Grid } from "./Grid";
import { RowSheet } from "./RowSheet";
import { useDatabase } from "./useDatabase";
import { go, route } from "../route";
import { ViewBar } from "./ViewBar";

const LAYOUT_ICON = { grid: "menu", board: "chart", calendar: "calendar", gallery: "eye", list: "file", timeline: "clock" } as const;
const LAYOUT_NAME = { grid: "Grid", board: "Board", calendar: "Calendar", gallery: "Gallery", list: "List", timeline: "Timeline" } as const;

/** A database's views as tabs, and the current view. Shown on the database's page and inline in documents. */
export function DatabaseViews(props: { ws: Workspace; pageId: string; readOnly?: boolean }) {
  const open = useDatabase(props.ws, props.pageId);
  const db = open.db;
  const [loaded] = createResource(() => open.ready.then(() => true));
  const readOnly = () => props.readOnly ?? !props.ws.canEdit(props.pageId);

  const views = createMemo(() => (open.version(), db.viewIds()));
  const [chosen, setChosen] = createSignal<string | null>(null);
  const viewId = () => {
    const c = chosen();
    return c && views().includes(c) ? c : views()[0];
  };
  const [editingFilter, setEditingFilter] = createSignal<number | null>(null);
  const [renaming, setRenaming] = createSignal<string | null>(null);
  const [openRow, setOpenRow] = createSignal<string | null>(null);
  // A link to a row (`#/p/<database>?row=<row>`, from a reminder) opens it.
  createEffect(() => {
    const r = route();
    if (r.name === "page" && r.id === props.pageId && r.row && loaded()) setOpenRow(r.row);
  });

  // CSV: the file being imported (the dialog is open while it is set).
  const [csvFile, setCsvFile] = createSignal<{ name: string; table: string[][] } | null>(null);
  let csvPicker!: HTMLInputElement;
  const pickCsv = async (file: File | undefined) => {
    if (!file) return;
    const table = parseCsv(await file.text());
    if (!table.length || !table[0]!.some((h) => h.trim())) return toast.error(`${file.name} has no columns.`);
    if (table.length < 2) return toast.error(`${file.name} has a header but no rows.`);
    setCsvFile({ name: file.name, table });
  };
  const exportCsv = async () => {
    const v = viewId();
    if (!v) return;
    try {
      await exportViewCsv(open, v, props.ws.folder.meta(props.pageId)?.name ?? "");
    } catch (e) {
      toast.error(`Could not export: ${(e as Error).message}`);
    }
  };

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
        op: f.type === "checkbox" ? "checked" : f.type === "number" || f.type === "select" || isDateLike(f.type) ? "is" : "contains",
      },
    ]);
    setEditingFilter(now.length);
  };

  return (
    <div class="dt-database">
      <Show when={loaded()}>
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
                        <Icon name={LAYOUT_ICON[db.view(id)?.layout ?? "grid"]} size={13} />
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
                      <For each={Object.keys(LAYOUT_NAME) as Array<keyof typeof LAYOUT_NAME>}>
                        {(layout) => (
                          <DropdownMenuItem onSelect={() => setChosen(db.addView(`${LAYOUT_NAME[layout]} ${views().length + 1}`, layout))}>
                            <Icon name={LAYOUT_ICON[layout]} size={14} /> {LAYOUT_NAME[layout]}
                          </DropdownMenuItem>
                        )}
                      </For>
                    </DropdownMenuContent>
                  </DropdownMenu>
                  <Show when={views().length > 1}>
                    <button type="button" class="dt-icon-btn" aria-label="Delete this view" onClick={() => db.deleteView(v())}>
                      <Icon name="trash" size={14} />
                    </button>
                  </Show>
                </Show>
                <span class="dt-viewbar-spacer" />
                <DropdownMenu>
                  <DropdownMenuTrigger class="dt-icon-btn" aria-label="Database actions" title="Import and export">
                    <Icon name="more" size={14} />
                  </DropdownMenuTrigger>
                  <DropdownMenuContent>
                    <DropdownMenuItem onSelect={() => void exportCsv()}>
                      <Icon name="download" size={14} /> Export this view as CSV
                    </DropdownMenuItem>
                    <Show when={!readOnly()}>
                      <DropdownMenuItem
                        onSelect={() => {
                          csvPicker.value = "";
                          csvPicker.click();
                        }}
                      >
                        <Icon name="upload" size={14} /> Import CSV…
                      </DropdownMenuItem>
                    </Show>
                  </DropdownMenuContent>
                </DropdownMenu>
              </div>
              <input
                ref={csvPicker}
                type="file"
                hidden
                accept=".csv,.tsv,text/csv,text/tab-separated-values"
                aria-label="CSV file to import"
                onChange={(e) => void pickCsv(e.currentTarget.files?.[0])}
              />
              <CsvImportDialog ws={props.ws} open={open} file={csvFile()} onClose={() => setCsvFile(null)} />
              <ViewBar
                db={db}
                people={props.ws.people()}
                viewId={v()}
                version={open.version()}
                readOnly={readOnly()}
                editingFilter={editingFilter()}
                onEditingFilter={setEditingFilter}
              />
              <Show when={v()} keyed>
                {(id) => (
                  <>
                    <Switch
                      fallback={
                        <Grid ws={props.ws} open={open} databaseId={props.pageId} viewId={id} readOnly={readOnly()} onFilter={filterBy} onOpenRow={setOpenRow} />
                      }
                    >
                      <Match when={(open.version(), db.view(id)?.layout === "board")}>
                        <Board ws={props.ws} open={open} viewId={id} readOnly={readOnly()} onOpenRow={setOpenRow} />
                      </Match>
                      <Match when={(open.version(), db.view(id)?.layout === "calendar")}>
                        <Calendar ws={props.ws} open={open} viewId={id} readOnly={readOnly()} onOpenRow={setOpenRow} />
                      </Match>
                      <Match when={(open.version(), db.view(id)?.layout === "gallery")}>
                        <Gallery ws={props.ws} open={open} viewId={id} readOnly={readOnly()} onOpenRow={setOpenRow} />
                      </Match>
                      <Match when={(open.version(), db.view(id)?.layout === "list")}>
                        <List ws={props.ws} open={open} viewId={id} readOnly={readOnly()} onOpenRow={setOpenRow} />
                      </Match>
                      <Match when={(open.version(), db.view(id)?.layout === "timeline")}>
                        <Timeline ws={props.ws} open={open} viewId={id} readOnly={readOnly()} onOpenRow={setOpenRow} />
                      </Match>
                    </Switch>
                    <RowSheet
                      ws={props.ws}
                      open={open}
                      viewId={id}
                      rowId={openRow()}
                      readOnly={readOnly()}
                      onClose={() => {
                        setOpenRow(null);
                        // Forget a row link, so going back or reloading does not open it again.
                        const r = route();
                        if (r.name === "page" && r.id === props.pageId && r.row) go({ name: "page", id: props.pageId });
                      }}
                    />
                  </>
                )}
              </Show>
            </>
          )}
        </Show>
      </Show>
    </div>
  );
}
