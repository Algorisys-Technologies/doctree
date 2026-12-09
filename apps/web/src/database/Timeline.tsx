import { For, Show, createMemo, createSignal } from "solid-js";
import { Icon, NativeSelect } from "@algorisys/zen-ui-solid";
import { cellText, dayDate, dayNumber, moveBar, timelineBars, type Bar } from "@doctree/model";
import type { Workspace } from "../workspace";
import { viewRows } from "./Grid";
import type { OpenDatabase } from "./useDatabase";

/** How wide a day is, and how many days show, per scale. */
const SCALES = {
  weeks: { day: 36, days: 42, step: 7 },
  months: { day: 10, days: 183, step: 30 },
} as const;
type Scale = keyof typeof SCALES;
const ROWS_PER_PAGE = 200;

const todayNumber = () => {
  const d = new Date();
  return dayNumber(`${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}-${String(d.getDate()).padStart(2, "0")}`)!;
};
const utc = (day: number) => new Date(day * 86_400_000);

/**
 * Rows as bars from a start date to an end date. Drag a bar to move it, or
 * its ends to change one date. Rows without a start date are counted, not drawn.
 */
export function Timeline(props: { ws: Workspace; open: OpenDatabase; viewId: string; readOnly: boolean; onOpenRow(rowId: string): void }) {
  const db = props.open.db;
  const version = props.open.version;
  const fields = createMemo(() => (version(), db.visibleFields(props.viewId)));
  const primary = createMemo(() => fields().find((f) => f.primary)!);
  const dateFields = createMemo(
    () => (
      version(),
      db
        .fieldOrder(props.viewId)
        .map((id) => db.field(id)!)
        .filter((f) => f.type === "date")
    ),
  );
  const startField = createMemo(() => {
    version();
    const id = db.view(props.viewId)?.dateField;
    return id && db.field(id)?.type === "date" ? id : undefined;
  });
  const endField = createMemo(() => {
    version();
    const id = db.view(props.viewId)?.endField;
    return id && id !== startField() && db.field(id)?.type === "date" ? id : undefined;
  });
  const rows = createMemo(() => (version(), viewRows(props.open, props.viewId, fields())));
  const bars = createMemo(() => {
    const s = startField();
    return s ? timelineBars(rows(), s, endField()) : [];
  });
  const titles = createMemo(() => new Map(rows().map((r) => [r.id, cellText(primary(), r.cells[primary().id] ?? null) || "Untitled"])));
  const undated = () => rows().length - bars().length;
  const [shown, setShown] = createSignal(ROWS_PER_PAGE);

  const [scale, setScale] = createSignal<Scale>("weeks");
  const size = () => SCALES[scale()];
  // The first day shown: a little before today, on a Monday for weeks.
  const startOfWeek = (day: number) => day - ((utc(day).getUTCDay() + 6) % 7);
  const [from, setFrom] = createSignal(startOfWeek(todayNumber()) - 7);
  const days = createMemo(() => Array.from({ length: size().days }, (_, i) => from() + i));
  const months = createMemo(() => {
    const out: Array<{ label: string; start: number; length: number }> = [];
    for (const d of days()) {
      const date = utc(d);
      const label = date.toLocaleDateString(undefined, { month: "short", year: "numeric", timeZone: "UTC" });
      const last = out.at(-1);
      if (last && last.label === label) last.length++;
      else out.push({ label, start: d, length: 1 });
    }
    return out;
  });
  const today = todayNumber();

  // Dragging: which bar, which part, and how many days so far.
  const [drag, setDrag] = createSignal<{ bar: Bar; edge: "both" | "start" | "end"; x: number; days: number } | null>(null);
  let moved = false;
  const begin = (e: PointerEvent, bar: Bar, edge: "both" | "start" | "end") => {
    if (props.readOnly || e.button !== 0) return;
    e.stopPropagation();
    (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
    moved = false;
    setDrag({ bar, edge, x: e.clientX, days: 0 });
  };
  const onMove = (e: PointerEvent) => {
    const d = drag();
    if (!d) return;
    const n = Math.round((e.clientX - d.x) / size().day);
    if (n !== d.days) {
      moved = true;
      setDrag({ ...d, days: n });
    }
  };
  const end = () => {
    const d = drag();
    setDrag(null);
    if (!d || d.days === 0) return;
    const s = startField()!;
    const e = endField();
    const next = moveBar(d.bar, d.days, e ? d.edge : "both");
    props.open.row(d.bar.id)?.setMany(e ? { [s]: next.start, [e]: next.end } : { [s]: next.start }, props.ws.userId);
  };
  /** Where a bar is drawn while it is dragged. */
  const shownBar = (b: Bar): Bar => {
    const d = drag();
    if (!d || d.bar.id !== b.id) return b;
    const next = moveBar(b, d.days, endField() ? d.edge : "both");
    return { id: b.id, start: dayNumber(next.start)!, end: dayNumber(next.end)! };
  };

  const add = () => {
    const s = startField();
    if (!s) return;
    const id = db.addRow(props.ws.userId, props.viewId);
    props.open.row(id)?.set(s, dayDate(today), props.ws.userId);
    props.onOpenRow(id);
  };
  const jump = (bar: Bar) => setFrom(scale() === "weeks" ? startOfWeek(bar.start) - 7 : bar.start - 14);

  const fieldPicker = (label: string, value: string | undefined, onChange: (id: string | null) => void, none?: string) => (
    <NativeSelect aria-label={label} value={value ?? ""} disabled={props.readOnly} onChange={(e) => onChange(e.currentTarget.value || null)}>
      <Show when={none}>
        <option value="">{none}</option>
      </Show>
      <For each={dateFields()}>{(f) => <option value={f.id}>{f.name}</option>}</For>
    </NativeSelect>
  );

  return (
    <Show
      when={startField()}
      fallback={
        <div class="dt-empty">
          <p>A timeline draws rows from a start date to an end date.</p>
          <Show when={!props.readOnly}>
            <Show
              when={dateFields().length > 0}
              fallback={
                <button
                  type="button"
                  class="dt-bar-btn"
                  onClick={() => {
                    db.doc.transact(() => {
                      db.setDateField(props.viewId, db.addField("Start", "date"));
                      db.setEndField(props.viewId, db.addField("End", "date"));
                    });
                  }}
                >
                  <Icon name="plus" size={14} /> Add Start and End fields
                </button>
              }
            >
              {fieldPicker("Start date field", undefined, (id) => id && db.setDateField(props.viewId, id), "Start from…")}
            </Show>
          </Show>
        </div>
      }
    >
      <div class="dt-timeline-view">
        <div class="dt-cal-head">
          <button type="button" class="dt-icon-btn" aria-label="Earlier" onClick={() => setFrom((f) => f - size().step)}>
            <Icon name="chevron-left" size={16} />
          </button>
          <button type="button" class="dt-icon-btn" aria-label="Later" onClick={() => setFrom((f) => f + size().step)}>
            <Icon name="chevron-right" size={16} />
          </button>
          <button type="button" class="dt-bar-btn" onClick={() => setFrom(startOfWeek(today) - 7)}>
            Today
          </button>
          <NativeSelect aria-label="Scale" value={scale()} onChange={(e) => setScale(e.currentTarget.value as Scale)}>
            <option value="weeks">Weeks</option>
            <option value="months">Months</option>
          </NativeSelect>
          <span class="dt-viewbar-spacer" />
          <Show when={undated() > 0}>
            <span class="dt-muted dt-small">{undated()} without a start date</span>
          </Show>
          <span class="dt-muted dt-small">From</span>
          {fieldPicker("Start date field", startField(), (id) => id && db.setDateField(props.viewId, id))}
          <span class="dt-muted dt-small">to</span>
          {fieldPicker("End date field", endField(), (id) => db.setEndField(props.viewId, id), "One day")}
        </div>
        <div class="dt-timeline" style={{ "--dt-day": `${size().day}px` }} aria-label="Timeline" role="region">
          <div class="dt-tl-names">
            <div class="dt-tl-corner" />
            <For each={bars().slice(0, shown())}>
              {(b) => (
                <button type="button" class="dt-tl-name" title="Show on the timeline" onClick={() => jump(b)}>
                  {titles().get(b.id)}
                </button>
              )}
            </For>
          </div>
          <div class="dt-tl-scroll">
            <div class="dt-tl-canvas" style={{ width: `${size().days * size().day}px` }}>
              <div class="dt-tl-head">
                <div class="dt-tl-months">
                  <For each={months()}>
                    {(m) => (
                      <span class="dt-tl-month" style={{ width: `${m.length * size().day}px` }}>
                        {m.label}
                      </span>
                    )}
                  </For>
                </div>
                <div class="dt-tl-days">
                  <For each={days()}>
                    {(d) => (
                      <span
                        class="dt-tl-day"
                        data-today={d === today ? "" : undefined}
                        data-weekend={[0, 6].includes(utc(d).getUTCDay()) ? "" : undefined}
                      >
                        {scale() === "weeks" ? utc(d).getUTCDate() : ""}
                      </span>
                    )}
                  </For>
                </div>
              </div>
              <div class="dt-tl-lanes" onPointerMove={onMove} onPointerUp={end} onPointerCancel={() => setDrag(null)}>
                <Show when={today >= from() && today < from() + size().days}>
                  <div class="dt-tl-now" style={{ left: `${(today - from() + 0.5) * size().day}px` }} />
                </Show>
                <For each={bars().slice(0, shown())}>
                  {(b) => {
                    const s = () => shownBar(b);
                    const left = () => Math.max(s().start - from(), -1);
                    const right = () => Math.min(s().end - from() + 1, size().days + 1);
                    const visible = () => right() > 0 && left() < size().days;
                    const label = () =>
                      `${titles().get(b.id)}: ${utc(s().start).toLocaleDateString(undefined, { timeZone: "UTC" })}` +
                      (s().end > s().start ? ` to ${utc(s().end).toLocaleDateString(undefined, { timeZone: "UTC" })}` : "");
                    return (
                      <div class="dt-tl-lane">
                        <Show when={visible()}>
                          <div
                            class="dt-tl-bar"
                            role="button"
                            tabindex="0"
                            aria-label={label()}
                            title={label()}
                            data-dragging={drag()?.bar.id === b.id ? "" : undefined}
                            style={{ left: `${left() * size().day}px`, width: `${(right() - left()) * size().day - 2}px` }}
                            onPointerDown={(e) => begin(e, b, "both")}
                            onClick={() => !moved && props.onOpenRow(b.id)}
                            onKeyDown={(e) => e.key === "Enter" && props.onOpenRow(b.id)}
                          >
                            <Show when={!props.readOnly && endField()}>
                              <span class="dt-tl-handle" data-edge="start" onPointerDown={(e) => begin(e, b, "start")} />
                            </Show>
                            <span class="dt-tl-bar-label">{titles().get(b.id)}</span>
                            <Show when={!props.readOnly && endField()}>
                              <span class="dt-tl-handle" data-edge="end" onPointerDown={(e) => begin(e, b, "end")} />
                            </Show>
                          </div>
                        </Show>
                      </div>
                    );
                  }}
                </For>
              </div>
            </div>
          </div>
        </div>
        <Show when={bars().length > shown()}>
          <button type="button" class="dt-new-card" onClick={() => setShown((n) => n + ROWS_PER_PAGE)}>
            Show {Math.min(ROWS_PER_PAGE, bars().length - shown())} more of {bars().length - shown()}
          </button>
        </Show>
        <Show when={!props.readOnly}>
          <button type="button" class="dt-new-card" onClick={add}>
            <Icon name="plus" size={14} /> New
          </button>
        </Show>
      </div>
    </Show>
  );
}
