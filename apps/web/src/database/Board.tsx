import { For, Show, createMemo, createSignal } from "solid-js";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuTrigger,
  Icon,
  NativeSelect,
} from "@algorisys/zen-ui-solid";
import { cellText, isDateLike, type CellValue, type PersonNames, type FieldInfo, type SelectOption } from "@doctree/model";
import type { Workspace } from "../workspace";
import { OptionChip, formatDate } from "./cells";
import { viewRows, type GridRow } from "./Grid";
import type { OpenDatabase } from "./useDatabase";

const NONE = "__none";

/**
 * A board: one column per choice of a select field, and one for rows with
 * none. Moving a card to another column sets that field; moving it within a
 * column changes the view's row order.
 */
export function Board(props: { ws: Workspace; open: OpenDatabase; viewId: string; readOnly: boolean; onOpenRow(rowId: string): void }) {
  const db = props.open.db;
  const version = props.open.version;
  const fields = createMemo(() => (version(), db.visibleFields(props.viewId)));
  const selectFields = createMemo(
    () => (
      version(),
      db
        .fieldOrder(props.viewId)
        .map((id) => db.field(id)!)
        .filter((f) => f.type === "select")
    ),
  );
  const group = createMemo(() => {
    version();
    const id = db.view(props.viewId)?.groupBy;
    const f = id ? db.field(id) : undefined;
    return f?.type === "select" ? f : undefined;
  });
  const rows = createMemo(() => (version(), viewRows(props.open, props.viewId, fields())));

  const columns = createMemo(() => {
    const g = group();
    if (!g) return [];
    const cols: Array<{ id: string; option?: SelectOption; rows: GridRow[] }> = [
      { id: NONE, rows: [] },
      ...g.options.map((o) => ({ id: o.id, option: o, rows: [] })),
    ];
    const byId = new Map(cols.map((c) => [c.id, c]));
    for (const r of rows()) {
      const v = r.cells[g.id];
      (byId.get(typeof v === "string" ? v : NONE) ?? byId.get(NONE)!).rows.push(r);
    }
    return cols;
  });

  /** Put a card in a column, before another card or at the end. */
  const move = (rowId: string, columnId: string, beforeRowId?: string) => {
    const g = group();
    if (!g || props.readOnly) return;
    db.doc.transact(() => {
      props.open.row(rowId)?.set(g.id, columnId === NONE ? null : columnId, props.ws.userId);
      const order = db.rowOrder(props.viewId).filter((id) => id !== rowId);
      if (beforeRowId && beforeRowId !== rowId) {
        db.moveRow(props.viewId, rowId, order.indexOf(beforeRowId));
      } else {
        // At the end of the column: after its last card in the view's order.
        const col = columns().find((c) => c.id === columnId);
        const last = col?.rows.filter((r) => r.id !== rowId).at(-1);
        if (last) db.moveRow(props.viewId, rowId, order.indexOf(last.id) + 1);
      }
    });
  };

  const addCard = (columnId: string) => {
    const id = db.addRow(props.ws.userId, props.viewId);
    const g = group();
    if (g && columnId !== NONE) props.open.row(id)?.set(g.id, columnId, props.ws.userId);
    props.onOpenRow(id);
  };

  // A column shows its first cards, and more on request: a big board stays quick.
  const [shown, setShown] = createSignal<Record<string, number>>({});
  const limit = (columnId: string) => shown()[columnId] ?? CARDS_PER_PAGE;
  const showMore = (columnId: string) => setShown((s) => ({ ...s, [columnId]: limit(columnId) + CARDS_PER_PAGE }));

  const [dragging, setDragging] = createSignal<string | null>(null);
  const [over, setOver] = createSignal<string | null>(null);

  const cardFields = () => fields().filter((f) => !f.primary && f.id !== group()?.id);

  return (
    <Show
      when={group()}
      fallback={
        <div class="dt-empty">
          <p>A board groups rows by a select field.</p>
          <Show when={!props.readOnly}>
            <Show
              when={selectFields().length > 0}
              fallback={
                <button
                  type="button"
                  class="dt-bar-btn"
                  onClick={() => {
                    const id = db.addField("Status", "select");
                    for (const n of ["To do", "Doing", "Done"]) db.addOption(id, n);
                    db.setGroupBy(props.viewId, id);
                  }}
                >
                  <Icon name="plus" size={14} /> Add a Status field
                </button>
              }
            >
              <NativeSelect
                aria-label="Group by"
                value=""
                onChange={(e) => e.currentTarget.value && db.setGroupBy(props.viewId, e.currentTarget.value)}
              >
                <option value="">Group by…</option>
                <For each={selectFields()}>{(f) => <option value={f.id}>{f.name}</option>}</For>
              </NativeSelect>
            </Show>
          </Show>
        </div>
      }
    >
      {(g) => (
        <>
          <div class="dt-board-head">
            <span class="dt-muted dt-small">Grouped by</span>
            <NativeSelect
              aria-label="Group by"
              value={g().id}
              disabled={props.readOnly}
              onChange={(e) => db.setGroupBy(props.viewId, e.currentTarget.value)}
            >
              <For each={selectFields()}>{(f) => <option value={f.id}>{f.name}</option>}</For>
            </NativeSelect>
          </div>
          <div class="dt-board" role="list" aria-label="Board">
            <For each={columns()}>
              {(col) => (
                <section
                  class="dt-board-col"
                  role="listitem"
                  aria-label={col.option?.name ?? `No ${g().name}`}
                  data-over={over() === col.id ? "" : undefined}
                  onDragOver={(e) => {
                    if (!dragging()) return;
                    e.preventDefault();
                    setOver(col.id);
                  }}
                  onDragLeave={(e) => {
                    if (!e.currentTarget.contains(e.relatedTarget as Node)) setOver(null);
                  }}
                  onDrop={(e) => {
                    e.preventDefault();
                    const id = dragging();
                    setOver(null);
                    if (id) move(id, col.id);
                  }}
                >
                  <header class="dt-board-col-head">
                    <Show when={col.option} fallback={<span class="dt-muted">No {g().name}</span>}>
                      {(o) => <OptionChip option={o()} />}
                    </Show>
                    <span class="dt-muted dt-small">{col.rows.length}</span>
                  </header>
                  <ul class="dt-cards">
                    <For each={col.rows.slice(0, limit(col.id))}>
                      {(r) => (
                        <li
                          class="dt-card"
                          draggable={!props.readOnly}
                          data-dragging={dragging() === r.id ? "" : undefined}
                          onDragStart={(e) => {
                            setDragging(r.id);
                            e.dataTransfer?.setData("text/plain", r.id);
                            if (e.dataTransfer) e.dataTransfer.effectAllowed = "move";
                          }}
                          onDragEnd={() => {
                            setDragging(null);
                            setOver(null);
                          }}
                          onDrop={(e) => {
                            e.preventDefault();
                            e.stopPropagation();
                            const id = dragging();
                            setOver(null);
                            if (id) move(id, col.id, r.id);
                          }}
                        >
                          <button type="button" class="dt-card-open" onClick={() => props.onOpenRow(r.id)}>
                            <span class="dt-card-title">
                              {cellText(
                                fields().find((f) => f.primary)!,
                                r.cells[fields().find((f) => f.primary)!.id] ?? null,
                              ) || "Untitled"}
                            </span>
                            <For each={cardFields().filter((f) => !isEmpty(r.cells[f.id] ?? null))}>
                              {(f) => <CardValue field={f} value={r.cells[f.id] ?? null} names={props.open.ctx.personName} />}
                            </For>
                          </button>
                          <Show when={!props.readOnly}>
                            <DropdownMenu>
                              <DropdownMenuTrigger class="dt-icon-btn dt-card-menu" aria-label="Move to…">
                                <Icon name="more-vertical" size={14} />
                              </DropdownMenuTrigger>
                              <DropdownMenuContent>
                                <DropdownMenuLabel>Move to</DropdownMenuLabel>
                                <For each={columns().filter((c) => c.id !== col.id)}>
                                  {(c) => (
                                    <DropdownMenuItem onSelect={() => move(r.id, c.id)}>
                                      {c.option?.name ?? `No ${g().name}`}
                                    </DropdownMenuItem>
                                  )}
                                </For>
                              </DropdownMenuContent>
                            </DropdownMenu>
                          </Show>
                        </li>
                      )}
                    </For>
                  </ul>
                  <Show when={col.rows.length > limit(col.id)}>
                    <button type="button" class="dt-new-card" onClick={() => showMore(col.id)}>
                      Show {Math.min(CARDS_PER_PAGE, col.rows.length - limit(col.id))} more of {col.rows.length - limit(col.id)}
                    </button>
                  </Show>
                  <Show when={!props.readOnly}>
                    <button type="button" class="dt-new-card" onClick={() => addCard(col.id)}>
                      <Icon name="plus" size={14} /> New
                    </button>
                  </Show>
                </section>
              )}
            </For>
          </div>
        </>
      )}
    </Show>
  );
}

const CARDS_PER_PAGE = 50;

export const isEmpty = (v: CellValue) => v === null || v === "" || v === false || (Array.isArray(v) && v.length === 0);

export function CardValue(props: { field: FieldInfo; value: CellValue; names?: PersonNames }) {
  const f = () => props.field;
  return (
    <span class="dt-card-value">
      <Show
        when={f().type === "select" || f().type === "multiSelect"}
        fallback={isDateLike(f().type) ? formatDate(props.value) : cellText(f(), props.value, props.names)}
      >
        <span class="dt-chips">
          <For
            each={(Array.isArray(props.value) ? props.value : [String(props.value)]).flatMap(
              (id) => f().options.find((o) => o.id === id) ?? [],
            )}
          >
            {(o) => <OptionChip option={o} />}
          </For>
        </span>
      </Show>
    </span>
  );
}
