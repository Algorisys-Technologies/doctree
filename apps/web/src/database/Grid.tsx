import { For, Show, createMemo, createSignal, on, untrack, type Accessor, type Setter } from "solid-js";
import {
  ContextMenuItem,
  DataTable,
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
  Icon,
  type DataTableProps,
} from "@algorisys/zen-ui-solid";
import { compareCells, isDateLike, matchesFilter, rowBodyId, type CellValue, type FieldInfo } from "@doctree/model";
import type { Workspace } from "../workspace";
import { CheckboxCell, DateCell, LinkText, OptionCell, OptionChip, formatDate } from "./cells";
import { FieldMenu } from "./FieldMenu";
import { ChecklistCell } from "./checklist";
import { MediaCell } from "./media";
import { PersonCell } from "./people";
import { ComputedText, RelationCell } from "./relation";
import type { OpenDatabase } from "./useDatabase";

export interface GridRow {
  id: string;
  cells: Record<string, CellValue>;
}
type Column = DataTableProps<GridRow>["columns"][number];

/** Above this many rows a table draws only the rows in view. */
const VIRTUALIZE_ABOVE = 100;

/** Same rows in the same order (their cells may differ). */
const sameRows = (a: GridRow[], b: GridRow[]) => a.length === b.length && a.every((r, i) => r.id === b[i]!.id);

const ADD_FIELD = "__add_field";
const ROW_MENU = "__row_menu";

/**
 * Each open database's rows with their cells, kept until `cellKey` says they
 * may read differently. An edit then recomputes one row, not all of them, and
 * unchanged rows stay the same objects, so tables keep their DOM.
 */
const cellCache = new WeakMap<OpenDatabase, Map<string, { key: string; row: GridRow }>>();

/** The rows of a view, filtered and sorted as the view says. */
export function viewRows(open: OpenDatabase, viewId: string, fields: FieldInfo[]): GridRow[] {
  const { db } = open;
  const all = db.fieldOrder(viewId).map((id) => db.field(id)!);
  const byId = new Map(all.map((f) => [f.id, f]));
  // Filters and sorts may use hidden fields too.
  const needed = [...new Map([...fields, ...all].map((f) => [f.id, f])).values()];
  // Rollups and formulas read other rows (here or in other databases).
  const wide = needed.some((f) => f.type === "rollup" || f.type === "formula");
  const shape = needed.map((f) => f.id).join(",");
  let cache = cellCache.get(open);
  if (!cache) cellCache.set(open, (cache = new Map()));
  const order = db.rowOrder(viewId);
  let rows = order.map((id) => {
    const key = `${shape}|${open.cellKey(id, wide)}`;
    const hit = cache.get(id);
    if (hit?.key === key) return hit.row;
    const row = open.row(id);
    const cells: Record<string, CellValue> = {};
    for (const f of needed) cells[f.id] = db.cell(f, id, row, open.ctx);
    const fresh = { id, cells };
    cache.set(id, { key, row: fresh });
    return fresh;
  });
  // Forget deleted rows now and then.
  if (cache.size > order.length * 2 + 100) {
    const live = new Set(db.rowIds());
    for (const id of cache.keys()) if (!live.has(id)) cache.delete(id);
  }
  const filters = db.filters(viewId);
  if (filters.length)
    rows = rows.filter((r) => filters.every((flt) => matchesFilter(byId.get(flt.fieldId)!, r.cells[flt.fieldId] ?? null, flt)));
  const sorts = db.sorts(viewId);
  if (sorts.length) {
    rows = rows
      .map((r, i) => ({ r, i }))
      .sort((a, b) => {
        for (const s of sorts) {
          const f = byId.get(s.fieldId)!;
          const x = a.r.cells[s.fieldId] ?? null;
          const y = b.r.cells[s.fieldId] ?? null;
          let c = compareCells(f, x, y, open.ctx.personName);
          // Empty cells stay last whichever the direction.
          const ex = x === null || x === "";
          const ey = y === null || y === "";
          if (s.desc && !(ex || ey)) c = -c;
          if (c) return c;
        }
        return a.i - b.i;
      })
      .map(({ r }) => r);
  }
  return rows;
}

export function Grid(props: {
  ws: Workspace;
  open: OpenDatabase;
  /** The database's id (its page's id). */
  databaseId: string;
  viewId: string;
  readOnly: boolean;
  onFilter(fieldId: string): void;
  onOpenRow(rowId: string): void;
}) {
  const db = props.open.db;
  const version = props.open.version;

  const fields = createMemo(() => (version(), db.visibleFields(props.viewId)), undefined, {
    equals: (a, b) => JSON.stringify(a) === JSON.stringify(b),
  });
  const fieldMap = createMemo(() => new Map(fields().map((f) => [f.id, f])));
  // Columns are rebuilt only when fields come, go, move or change type: a
  // rename or a new option must not remount the headers (and close their menus).
  const shape = createMemo(() =>
    fields()
      .map((f) => `${f.id}:${f.type}`)
      .join(","),
  );
  const rows = createMemo(() => {
    version();
    return viewRows(props.open, props.viewId, fields());
  });
  // What the table gets: one lasting object per row, whose cells are always the
  // latest, in a list that changes only when rows come, go or move. An edit
  // then redraws the cells of its row (they read `current`), not every row in
  // view: zen-ui's DataTable rebuilds all its rows when `data` changes.
  const live = new Map<string, { row: Accessor<GridRow>; set: Setter<GridRow>; handle: GridRow }>();
  const tableRows = createMemo(
    () => {
      const list = rows();
      const out = list.map((r) => {
        let e = live.get(r.id);
        if (!e) {
          const [row, set] = createSignal(r);
          e = { row, set, handle: { id: r.id, get cells() { return row().cells; } } };
          live.set(r.id, e);
        } else if (untrack(e.row) !== r) e.set(() => r);
        return e.handle;
      });
      if (live.size > list.length * 2 + 100) {
        const keep = new Set(list.map((r) => r.id));
        for (const id of live.keys()) if (!keep.has(id)) live.delete(id);
      }
      return out;
    },
    [],
    { equals: sameRows },
  );
  /** A row's latest cells, tracked per row. */
  const current = (r: GridRow) => live.get(r.id)?.row() ?? r;

  // Dragging rows changes the manual order, which only shows unsorted and unfiltered.
  const canReorder = () => (
    version(),
    !props.readOnly && !db.view(props.viewId)?.groupBy && db.sorts(props.viewId).length === 0 && db.filters(props.viewId).length === 0
  );

  // Which header menu and which option picker are open, by id: survives remounts.
  const [menuField, setMenuField] = createSignal<string | null>(null);
  const [pickerCell, setPickerCell] = createSignal<string | null>(null);

  const setCell = (rowId: string, fieldId: string, value: CellValue) => props.open.row(rowId)?.set(fieldId, value, props.ws.userId);

  const render = (f: FieldInfo, r: GridRow) => {
    const value = r.cells[f.id] ?? null;
    const label = `${f.name || "Untitled"}`;
    switch (f.type) {
      case "checkbox":
        return <CheckboxCell value={value} readOnly={props.readOnly} label={label} onChange={(v) => setCell(r.id, f.id, v)} />;
      case "date":
        return <DateCell value={value} readOnly={props.readOnly} label={label} onChange={(v) => setCell(r.id, f.id, v)} />;
      case "select":
      case "multiSelect":
        return (
          <OptionCell
            db={db}
            field={f}
            value={value}
            readOnly={props.readOnly}
            onChange={(v) => setCell(r.id, f.id, v)}
            open={pickerCell() === `${r.id}:${f.id}`}
            onOpenChange={(o) => setPickerCell(o ? `${r.id}:${f.id}` : null)}
          />
        );
      case "url":
        return <LinkText value={typeof value === "string" ? value : ""} />;
      case "checklist":
        return (
          <ChecklistCell
            field={f}
            value={value}
            readOnly={props.readOnly}
            onChange={(v) => setCell(r.id, f.id, v)}
            isOpen={pickerCell() === `${r.id}:${f.id}`}
            onOpenChange={(o) => setPickerCell(o ? `${r.id}:${f.id}` : null)}
          />
        );
      case "media":
        return (
          <MediaCell
            files={props.ws.files}
            field={f}
            value={value}
            readOnly={props.readOnly}
            onChange={(v) => setCell(r.id, f.id, v)}
            isOpen={pickerCell() === `${r.id}:${f.id}`}
            onOpenChange={(o) => setPickerCell(o ? `${r.id}:${f.id}` : null)}
          />
        );
      case "person":
      case "createdBy":
      case "editedBy":
        return (
          <PersonCell
            people={props.ws.people()}
            field={f}
            value={value}
            readOnly={props.readOnly}
            onChange={(v) => setCell(r.id, f.id, v)}
            isOpen={pickerCell() === `${r.id}:${f.id}`}
            onOpenChange={(o) => setPickerCell(o ? `${r.id}:${f.id}` : null)}
          />
        );
      case "relation":
        return (
          <RelationCell
            open={props.open}
            field={f}
            rowId={r.id}
            value={value}
            readOnly={props.readOnly}
            onChange={(v) => setCell(r.id, f.id, v)}
            isOpen={pickerCell() === `${r.id}:${f.id}`}
            onOpenChange={(o) => setPickerCell(o ? `${r.id}:${f.id}` : null)}
          />
        );
      case "rollup":
      case "formula":
        return <ComputedText field={f} value={value} />;
      case "createdTime":
      case "editedTime":
        return <span class="dt-cell-text dt-cell-fill dt-muted">{formatDate(value)}</span>;
      case "number":
        return <span class="dt-num dt-cell-fill">{value === null ? "" : (value as number).toLocaleString()}</span>;
      default:
        if (!f.primary) return <span class="dt-cell-text dt-cell-fill">{String(value ?? "")}</span>;
        return (
          <span class="dt-cell-fill dt-primary-wrap">
            <span class="dt-cell-text dt-cell-primary">{value === null ? <span class="dt-muted">Untitled</span> : String(value)}</span>
            {/* A mouse shortcut; keyboard users have "Open" in the row menu. */}
            <button
              type="button"
              class="dt-open-row"
              tabIndex={-1}
              aria-hidden="true"
              onClick={(e) => {
                e.stopPropagation();
                props.onOpenRow(r.id);
              }}
              onDblClick={(e) => e.stopPropagation()}
            >
              Open
            </button>
          </span>
        );
    }
  };

  const columns = createMemo<Column[]>(
    on(shape, () => {
      const cols: Column[] = untrack(fields).map((f) => ({
        id: f.id,
        accessorFn: (r: GridRow) => {
          const v = r.cells[f.id] ?? null;
          return isDateLike(f.type) ? formatDate(v) : v;
        },
        header: () => (
          <Show when={fieldMap().get(f.id)}>
            {(live) => (
              <FieldMenu
                ws={props.ws}
                source={props.open}
                databaseId={props.databaseId}
                db={db}
                viewId={props.viewId}
                field={live()}
                readOnly={props.readOnly}
                onFilter={props.onFilter}
                open={menuField() === f.id}
                onOpenChange={(o) => setMenuField(o ? f.id : null)}
              />
            )}
          </Show>
        ),
        cell: (ctx: { row: { original: GridRow } }) => <>{render(fieldMap().get(f.id) ?? f, current(ctx.row.original))}</>,
        size: db.width(props.viewId, f.id) ?? (f.primary ? 260 : 170),
        enableSorting: false,
        meta:
          f.type === "text" || f.type === "url" || f.type === "number"
            ? {
                editable: !props.readOnly,
                editVariant: f.type === "number" ? "number" : "text",
              }
            : undefined,
      }));
      if (!props.readOnly) {
        // Row actions. (The right-click menu also has them, but zen-ui's DataTable
        // offers it only while rows cannot be dragged.)
        cols.unshift({
          id: ROW_MENU,
          header: () => null,
          cell: (ctx: { row: { original: GridRow } }) => (
            <DropdownMenu>
              <DropdownMenuTrigger class="dt-icon-btn dt-row-menu" aria-label="Row actions">
                <Icon name="more-vertical" size={14} />
              </DropdownMenuTrigger>
              <DropdownMenuContent>
                <DropdownMenuItem onSelect={() => props.onOpenRow(ctx.row.original.id)}>Open</DropdownMenuItem>
                <DropdownMenuItem onSelect={() => db.addRow(props.ws.userId, props.viewId, ctx.row.original.id)}>
                  Insert a row below
                </DropdownMenuItem>
                <DropdownMenuItem class="dt-danger" onSelect={() => void deleteRows([ctx.row.original.id])}>
                  Delete row
                </DropdownMenuItem>
              </DropdownMenuContent>
            </DropdownMenu>
          ),
          size: 36,
          enableSorting: false,
        });
        cols.push({
          id: ADD_FIELD,
          header: () => (
            <button
              type="button"
              class="dt-icon-btn"
              aria-label="Add a field"
              onClick={() => db.addField(`Field ${db.fields.size + 1}`, "text")}
            >
              <Icon name="plus" size={14} />
            </button>
          ),
          cell: () => null,
          size: 44,
          enableSorting: false,
        });
      }
      return cols;
    }),
  );

  const onCellEdit = (edit: { rowId: string; columnId: string; value: unknown }) => {
    const f = db.field(edit.columnId);
    if (!f) return;
    if (f.type === "number") {
      const raw = edit.value;
      const n =
        typeof raw === "number" ? raw : raw === "" || raw === null || raw === undefined ? NaN : Number(String(raw).replace(/[, ]/g, ""));
      setCell(edit.rowId, f.id, Number.isFinite(n) ? n : null);
    } else {
      setCell(edit.rowId, f.id, String(edit.value ?? ""));
    }
  };

  const deleteRows = async (ids: string[]) => {
    const gone = db.deleteRows(ids);
    const bodies = await Promise.all(gone.map(rowBodyId));
    await props.ws.deleteDocs([...gone, ...bodies]);
  };

  /** Which row moved, from the order before and after one drag. */
  const onRowOrderChange = (ids: string[]) => {
    const before = rows().map((r) => r.id);
    const i = ids.findIndex((id, k) => id !== before[k]);
    if (i < 0) return;
    const movedUp = before.indexOf(ids[i]!) > i;
    const moved = movedUp ? ids[i]! : before[i]!;
    db.moveRow(props.viewId, moved, ids.indexOf(moved));
  };

  // Grouped by a select field: one table per option, and one for rows without a value.
  const groupField = createMemo(() => {
    version();
    const id = db.view(props.viewId)?.groupBy;
    const f = id ? db.field(id) : undefined;
    return f?.type === "select" ? f : undefined;
  });
  const groupOf = (r: GridRow) => {
    const f = groupField()!;
    const v = r.cells[f.id];
    return typeof v === "string" && f.options.some((o) => o.id === v) ? v : "";
  };
  const groupIds = createMemo(() => {
    const f = groupField();
    if (!f) return [];
    const ids = f.options.map((o) => o.id);
    return rows().some((r) => groupOf(r) === "") ? ["", ...ids] : ids;
  });
  const [collapsed, setCollapsed] = createSignal<string[]>([]);
  const toggle = (id: string) => setCollapsed((c) => (c.includes(id) ? c.filter((x) => x !== id) : [...c, id]));
  const addRowIn = (group: string) => {
    const id = db.addRow(props.ws.userId, props.viewId);
    if (group) setCell(id, groupField()!.id, group);
  };

  // `data` is read inside the table, so new rows update it rather than build a new one
  // (which would lose the scroll position and redraw every row).
  let gridEl: HTMLDivElement | undefined;
  /** Add a row; in a table that scrolls inside itself, show it (new rows go last). */
  const addRowAtEnd = () => {
    db.addRow(props.ws.userId, props.viewId);
    requestAnimationFrame(() => {
      const body = gridEl?.querySelector("tbody");
      let box = body?.parentElement ?? null;
      while (box && box !== gridEl && box.scrollHeight <= box.clientHeight + 1) box = box.parentElement;
      if (box && box !== gridEl) box.scrollTop = box.scrollHeight;
    });
  };

  const table = (data: () => GridRow[], grouped = false) => (
    <DataTable<GridRow>
      data={data()}
      columns={columns()}
      getRowId={(r) => r.id}
      // Big tables draw only the rows in view, scrolling inside the table.
      enableRowVirtualization={data().length > VIRTUALIZE_ABOVE}
      maxBodyHeight={Math.max(320, Math.round(window.innerHeight * 0.7))}
      rowEstimatedHeight={49}
      enableColumnResizing
      enableColumnOrdering={!props.readOnly}
      onColumnOrderChange={(order) =>
        db.setFieldOrder(
          props.viewId,
          order.filter((id) => id !== ADD_FIELD && id !== ROW_MENU),
        )
      }
      enableRowOrdering={canReorder()}
      onRowOrderChange={onRowOrderChange}
      enableCellNavigation
      onCellEdit={onCellEdit}
      onCellsEdit={(edits) => db.doc.transact(() => edits.forEach(onCellEdit))}
      enableColumnSeparators
      headerVariant="plain"
      emptyMessage={grouped ? "No rows." : db.filters(props.viewId).length ? "No rows match the filters." : "No rows yet."}
      contextMenu={
        props.readOnly
          ? undefined
          : ({ row, selection }) => (
              <>
                <ContextMenuItem onSelect={() => db.addRow(props.ws.userId, props.viewId, row.original.id)}>
                  Insert a row below
                </ContextMenuItem>
                <ContextMenuItem variant="destructive" onSelect={() => void deleteRows(selection.map((r) => r.original.id))}>
                  {selection.length > 1 ? `Delete ${selection.length} rows` : "Delete row"}
                </ContextMenuItem>
              </>
            )
      }
    />
  );

  return (
    <div class="dt-grid" ref={gridEl}>
      {/* DataTable reads which columns are editable when it mounts: remount when fields change shape. */}
      <Show when={shape()} keyed>
        {(_) => (
          <Show when={groupField()} fallback={table(tableRows)}>
            {(f) => (
              <For each={groupIds()}>
                {(g) => {
                  const option = () => f().options.find((o) => o.id === g);
                  const data = createMemo(() => tableRows().filter((r) => groupOf(r) === g), [], { equals: sameRows });
                  return (
                    <section class="dt-group" aria-label={option()?.name ?? "No value"}>
                      <header class="dt-group-head">
                        <button
                          type="button"
                          class="dt-icon-btn"
                          aria-expanded={!collapsed().includes(g)}
                          aria-label={`Show or hide ${option()?.name || "No value"}`}
                          onClick={() => toggle(g)}
                        >
                          <Icon name={collapsed().includes(g) ? "chevron-right" : "chevron-down"} size={14} />
                        </button>
                        <Show when={option()} fallback={<span class="dt-muted">No {f().name || "value"}</span>}>
                          {(o) => <OptionChip option={o()} />}
                        </Show>
                        <span class="dt-muted dt-small">{data().length}</span>
                        <Show when={!props.readOnly}>
                          <button
                            type="button"
                            class="dt-icon-btn"
                            aria-label={`Add a row to ${option()?.name || "No value"}`}
                            onClick={() => addRowIn(g)}
                          >
                            <Icon name="plus" size={13} />
                          </button>
                        </Show>
                      </header>
                      <Show when={!collapsed().includes(g)}>{table(data, true)}</Show>
                    </section>
                  );
                }}
              </For>
            )}
          </Show>
        )}
      </Show>
      <Show when={!props.readOnly && !groupField()}>
        <button type="button" class="dt-new-row" onClick={addRowAtEnd}>
          <Icon name="plus" size={14} /> New row
        </button>
      </Show>
    </div>
  );
}
