import { For, Show, createMemo, createSignal } from "solid-js";
import { Icon } from "@algorisys/zen-ui-solid";
import { cellText } from "@doctree/model";
import type { Workspace } from "../workspace";
import { CardValue, isEmpty } from "./Board";
import { viewRows } from "./Grid";
import type { OpenDatabase } from "./useDatabase";

const ROWS_PER_PAGE = 100;

/** Rows one per line: the title, then the view's other fields, compactly. */
export function List(props: { ws: Workspace; open: OpenDatabase; viewId: string; readOnly: boolean; onOpenRow(rowId: string): void }) {
  const db = props.open.db;
  const version = props.open.version;
  const fields = createMemo(() => (version(), db.visibleFields(props.viewId)));
  const primary = createMemo(() => fields().find((f) => f.primary)!);
  const rows = createMemo(() => (version(), viewRows(props.open, props.viewId, fields())));
  const others = () => fields().filter((f) => !f.primary);
  const [shown, setShown] = createSignal(ROWS_PER_PAGE);

  return (
    <div class="dt-list-view">
      <ul class="dt-list" aria-label="List">
        <For each={rows().slice(0, shown())}>
          {(r) => {
            const icon = () => (version(), props.open.row(r.id)?.meta.get("icon") as string | undefined);
            return (
              <li>
                <button type="button" class="dt-list-row" onClick={() => props.onOpenRow(r.id)}>
                  <span class="dt-list-title">
                    <Show when={icon()} fallback={<Icon name="file" size={14} />}>
                      {(i) => <span aria-hidden="true">{i()}</span>}
                    </Show>
                    {cellText(primary(), r.cells[primary().id] ?? null) || "Untitled"}
                  </span>
                  <span class="dt-list-values">
                    <For each={others().filter((f) => !isEmpty(r.cells[f.id] ?? null))}>
                      {(f) => <CardValue field={f} value={r.cells[f.id] ?? null} names={props.open.ctx.personName} />}
                    </For>
                  </span>
                </button>
              </li>
            );
          }}
        </For>
      </ul>
      <Show when={rows().length > shown()}>
        <button type="button" class="dt-new-card" onClick={() => setShown((n) => n + ROWS_PER_PAGE)}>
          Show {Math.min(ROWS_PER_PAGE, rows().length - shown())} more of {rows().length - shown()}
        </button>
      </Show>
      <Show when={!props.readOnly}>
        <button type="button" class="dt-new-card" onClick={() => props.onOpenRow(db.addRow(props.ws.userId, props.viewId))}>
          <Icon name="plus" size={14} /> New
        </button>
      </Show>
    </div>
  );
}
