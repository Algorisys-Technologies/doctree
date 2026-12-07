import { For, Show, createMemo, createSignal } from "solid-js";
import { Icon, NativeSelect } from "@algorisys/zen-ui-solid";
import { cellText } from "@doctree/model";
import type { Workspace } from "../workspace";
import { viewRows, type GridRow } from "./Grid";
import type { OpenDatabase } from "./useDatabase";

/** A local date as YYYY-MM-DD (the format date cells hold). */
const ymd = (d: Date) => `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}-${String(d.getDate()).padStart(2, "0")}`;

/** 0 = Sunday … 6 = Saturday, from the user's locale when the browser knows it. */
function firstDayOfWeek(): number {
  try {
    const info = new Intl.Locale(navigator.language) as Intl.Locale & {
      weekInfo?: { firstDay: number };
      getWeekInfo?(): { firstDay: number };
    };
    const first = info.getWeekInfo?.().firstDay ?? info.weekInfo?.firstDay;
    if (first) return first % 7;
  } catch {
    /* older browsers */
  }
  return 1;
}

/** Rows on a month grid, by a date field. Dragging a card to a day sets its date. */
export function Calendar(props: { ws: Workspace; open: OpenDatabase; viewId: string; readOnly: boolean; onOpenRow(rowId: string): void }) {
  const db = props.open.db;
  const version = props.open.version;
  const fields = createMemo(() => (version(), db.visibleFields(props.viewId)));
  const dateFields = createMemo(
    () => (
      version(),
      db
        .fieldOrder(props.viewId)
        .map((id) => db.field(id)!)
        .filter((f) => f.type === "date")
    ),
  );
  const dateField = createMemo(() => {
    version();
    const id = db.view(props.viewId)?.dateField;
    const f = id ? db.field(id) : undefined;
    return f?.type === "date" ? f : undefined;
  });
  const primary = createMemo(() => fields().find((f) => f.primary)!);
  const rows = createMemo(() => (version(), viewRows(props.open, props.viewId, fields())));

  const today = ymd(new Date());
  const [month, setMonth] = createSignal(new Date(new Date().getFullYear(), new Date().getMonth(), 1));
  const first = firstDayOfWeek();
  const weekdays = Array.from({ length: 7 }, (_, i) =>
    new Date(2023, 0, 1 + ((first + i) % 7)).toLocaleDateString(undefined, { weekday: "short" }),
  );
  const days = createMemo(() => {
    const m = month();
    const start = new Date(m);
    start.setDate(1 - ((m.getDay() - first + 7) % 7));
    return Array.from({ length: 42 }, (_, i) => {
      const d = new Date(start);
      d.setDate(start.getDate() + i);
      return { key: ymd(d), day: d.getDate(), inMonth: d.getMonth() === m.getMonth() };
    });
  });
  const byDay = createMemo(() => {
    const f = dateField();
    const map = new Map<string, GridRow[]>();
    if (!f) return map;
    for (const r of rows()) {
      const v = r.cells[f.id];
      if (typeof v !== "string") continue;
      (map.get(v) ?? map.set(v, []).get(v)!).push(r);
    }
    return map;
  });
  const undated = () => (dateField() ? rows().filter((r) => typeof r.cells[dateField()!.id] !== "string").length : 0);

  const shift = (n: number) => setMonth((m) => new Date(m.getFullYear(), m.getMonth() + n, 1));
  const setDate = (rowId: string, day: string) => {
    const f = dateField();
    if (f && !props.readOnly) props.open.row(rowId)?.set(f.id, day, props.ws.userId);
  };
  const add = (day: string) => {
    const id = db.addRow(props.ws.userId, props.viewId);
    setDate(id, day);
    props.onOpenRow(id);
  };
  const [dragging, setDragging] = createSignal<string | null>(null);
  const [over, setOver] = createSignal<string | null>(null);

  return (
    <Show
      when={dateField()}
      fallback={
        <div class="dt-empty">
          <p>A calendar places rows by a date field.</p>
          <Show when={!props.readOnly}>
            <Show
              when={dateFields().length > 0}
              fallback={
                <button type="button" class="dt-bar-btn" onClick={() => db.setDateField(props.viewId, db.addField("Date", "date"))}>
                  <Icon name="plus" size={14} /> Add a Date field
                </button>
              }
            >
              <NativeSelect
                aria-label="Date field"
                value=""
                onChange={(e) => e.currentTarget.value && db.setDateField(props.viewId, e.currentTarget.value)}
              >
                <option value="">Show by…</option>
                <For each={dateFields()}>{(f) => <option value={f.id}>{f.name}</option>}</For>
              </NativeSelect>
            </Show>
          </Show>
        </div>
      }
    >
      {(f) => (
        <div class="dt-calendar">
          <div class="dt-cal-head">
            <button type="button" class="dt-icon-btn" aria-label="Previous month" onClick={() => shift(-1)}>
              <Icon name="chevron-left" size={16} />
            </button>
            <h3 class="dt-cal-month" aria-live="polite">
              {month().toLocaleDateString(undefined, { month: "long", year: "numeric" })}
            </h3>
            <button type="button" class="dt-icon-btn" aria-label="Next month" onClick={() => shift(1)}>
              <Icon name="chevron-right" size={16} />
            </button>
            <button type="button" class="dt-bar-btn" onClick={() => setMonth(new Date(new Date().getFullYear(), new Date().getMonth(), 1))}>
              Today
            </button>
            <span class="dt-viewbar-spacer" />
            <Show when={undated() > 0}>
              <span class="dt-muted dt-small">{undated()} without a date</span>
            </Show>
            <span class="dt-muted dt-small">By</span>
            <NativeSelect
              aria-label="Date field"
              value={f().id}
              disabled={props.readOnly}
              onChange={(e) => db.setDateField(props.viewId, e.currentTarget.value)}
            >
              <For each={dateFields()}>{(d) => <option value={d.id}>{d.name}</option>}</For>
            </NativeSelect>
          </div>
          <div class="dt-cal-grid" role="grid" aria-label="Calendar">
            <div class="dt-cal-row" role="row">
              <For each={weekdays}>
                {(w) => (
                  <div class="dt-cal-weekday" role="columnheader">
                    {w}
                  </div>
                )}
              </For>
            </div>
            <For each={[0, 1, 2, 3, 4, 5]}>
              {(week) => (
                <div class="dt-cal-row" role="row">
                  <For each={days().slice(week * 7, week * 7 + 7)}>
                    {(d) => (
                      <div
                        class="dt-cal-day"
                        role="gridcell"
                        aria-label={new Date(`${d.key}T00:00:00`).toLocaleDateString(undefined, { dateStyle: "full" })}
                        data-out={d.inMonth ? undefined : ""}
                        data-today={d.key === today ? "" : undefined}
                        data-over={over() === d.key ? "" : undefined}
                        onDragOver={(e) => {
                          if (!dragging()) return;
                          e.preventDefault();
                          setOver(d.key);
                        }}
                        onDragLeave={(e) => !e.currentTarget.contains(e.relatedTarget as Node) && setOver(null)}
                        onDrop={(e) => {
                          e.preventDefault();
                          const id = dragging();
                          setOver(null);
                          if (id) setDate(id, d.key);
                        }}
                      >
                        <div class="dt-cal-day-head">
                          <span class="dt-cal-num">{d.day}</span>
                          <Show when={!props.readOnly}>
                            <button
                              type="button"
                              class="dt-icon-btn dt-cal-add"
                              aria-label={`Add a row on ${d.key}`}
                              onClick={() => add(d.key)}
                            >
                              <Icon name="plus" size={12} />
                            </button>
                          </Show>
                        </div>
                        <For each={byDay().get(d.key) ?? []}>
                          {(r) => (
                            <button
                              type="button"
                              class="dt-cal-card"
                              draggable={!props.readOnly}
                              data-dragging={dragging() === r.id ? "" : undefined}
                              onDragStart={(e) => {
                                setDragging(r.id);
                                e.dataTransfer?.setData("text/plain", r.id);
                              }}
                              onDragEnd={() => {
                                setDragging(null);
                                setOver(null);
                              }}
                              onClick={() => props.onOpenRow(r.id)}
                            >
                              {cellText(primary(), r.cells[primary().id] ?? null) || "Untitled"}
                            </button>
                          )}
                        </For>
                      </div>
                    )}
                  </For>
                </div>
              )}
            </For>
          </div>
        </div>
      )}
    </Show>
  );
}
