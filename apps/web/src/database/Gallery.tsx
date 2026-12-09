import { For, Show, createMemo, createSignal } from "solid-js";
import { Icon, NativeSelect } from "@algorisys/zen-ui-solid";
import { cellText } from "@doctree/model";
import type { Workspace } from "../workspace";
import { CardValue, isEmpty } from "./Board";
import { viewRows } from "./Grid";
import { Thumb } from "./media";
import type { OpenDatabase } from "./useDatabase";

const CARDS_PER_PAGE = 60;

/** Rows as cards in a grid, each topped by the first picture of a media field. */
export function Gallery(props: { ws: Workspace; open: OpenDatabase; viewId: string; readOnly: boolean; onOpenRow(rowId: string): void }) {
  const db = props.open.db;
  const version = props.open.version;
  const fields = createMemo(() => (version(), db.visibleFields(props.viewId)));
  const primary = createMemo(() => fields().find((f) => f.primary)!);
  const mediaFields = createMemo(
    () => (
      version(),
      db
        .fieldOrder(props.viewId)
        .map((id) => db.field(id)!)
        .filter((f) => f.type === "media")
    ),
  );
  const cover = createMemo(() => {
    version();
    const id = db.view(props.viewId)?.coverField;
    return id && db.field(id)?.type === "media" ? id : undefined;
  });
  const rows = createMemo(() => (version(), viewRows(props.open, props.viewId, fields())));
  const cardFields = () => fields().filter((f) => !f.primary && f.id !== cover());
  const [shown, setShown] = createSignal(CARDS_PER_PAGE);

  const coverOf = (cells: Record<string, unknown>) => {
    const c = cover();
    const v = c ? cells[c] : undefined;
    return Array.isArray(v) && typeof v[0] === "string" ? v[0] : undefined;
  };

  return (
    <div class="dt-gallery-view">
      <div class="dt-board-head">
        <span class="dt-muted dt-small">Pictures from</span>
        <NativeSelect
          aria-label="Card pictures"
          value={cover() ?? ""}
          disabled={props.readOnly}
          onChange={(e) => db.setCoverField(props.viewId, e.currentTarget.value || null)}
        >
          <option value="">None</option>
          <For each={mediaFields()}>{(f) => <option value={f.id}>{f.name}</option>}</For>
        </NativeSelect>
      </div>
      <ul class="dt-gallery" aria-label="Gallery">
        <For each={rows().slice(0, shown())}>
          {(r) => (
            <li class="dt-card dt-gallery-card">
              <button type="button" class="dt-card-open" onClick={() => props.onOpenRow(r.id)}>
                <Show when={cover()}>
                  <Show when={coverOf(r.cells)} fallback={<span class="dt-gallery-cover dt-thumb-empty" />}>
                    {(src) => <Thumb files={props.ws.files} src={src()} class="dt-gallery-cover" />}
                  </Show>
                </Show>
                <span class="dt-card-title">{cellText(primary(), r.cells[primary().id] ?? null) || "Untitled"}</span>
                <For each={cardFields().filter((f) => !isEmpty(r.cells[f.id] ?? null))}>
                  {(f) => <CardValue field={f} value={r.cells[f.id] ?? null} names={props.open.ctx.personName} />}
                </For>
              </button>
            </li>
          )}
        </For>
        <Show when={!props.readOnly}>
          <li>
            <button type="button" class="dt-gallery-new" onClick={() => props.onOpenRow(db.addRow(props.ws.userId, props.viewId))}>
              <Icon name="plus" size={16} /> New
            </button>
          </li>
        </Show>
      </ul>
      <Show when={rows().length > shown()}>
        <button type="button" class="dt-new-card" onClick={() => setShown((n) => n + CARDS_PER_PAGE)}>
          Show {Math.min(CARDS_PER_PAGE, rows().length - shown())} more of {rows().length - shown()}
        </button>
      </Show>
    </div>
  );
}
