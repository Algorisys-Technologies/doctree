import { For, Show, createMemo, createSignal } from "solid-js";
import { Icon, Popover, PopoverContent, PopoverTrigger } from "@algorisys/zen-ui-solid";
import { cellText, type CellValue, type FieldInfo } from "@doctree/model";
import type { OpenDatabase } from "./useDatabase";

/** The title of a row in a database that is open, for showing links to it. */
export function rowTitle(db: OpenDatabase, rowId: string): string {
  const primary = db.db.primaryField();
  if (!primary) return "Untitled";
  return cellText(primary, db.db.cell(primary, rowId, db.row(rowId))) || "Untitled";
}

/** Links from one row to rows of another database (or of its own): chips, and a picker to change them. */
export function RelationCell(props: {
  open: OpenDatabase;
  field: FieldInfo;
  /** The row this cell belongs to (it cannot link to itself). */
  rowId: string;
  value: CellValue;
  readOnly: boolean;
  onChange(value: string[] | null): void;
  /** Kept by the grid: the table remounts cells when its data changes. */
  isOpen: boolean;
  onOpenChange(open: boolean): void;
}) {
  const target = () => {
    const id = props.field.relation?.databaseId;
    return id ? props.open.other(id) : undefined;
  };
  const linked = () => (Array.isArray(props.value) ? props.value : []);
  const [query, setQuery] = createSignal("");
  const candidates = createMemo(() => {
    props.open.version();
    const t = target();
    if (!t) return [];
    const q = query().trim().toLowerCase();
    return t.db
      .rowIds()
      .filter((id) => id !== props.rowId)
      .map((id) => ({ id, title: rowTitle(t, id) }))
      .filter((r) => !q || r.title.toLowerCase().includes(q))
      .slice(0, 50);
  });
  const toggle = (id: string) => {
    const now = linked();
    const next = now.includes(id) ? now.filter((x) => x !== id) : [...now, id];
    props.onChange(next.length ? next : null);
  };

  const chips = () => {
    props.open.version();
    const t = target();
    return (
      <span class="dt-chips">
        <Show
          when={t}
          fallback={
            <Show when={linked().length}>
              <span class="dt-muted">{linked().length} linked</span>
            </Show>
          }
        >
          {(db) => (
            <For each={linked().filter((id) => db().db.rowIds().includes(id))}>
              {(id) => <span class="dt-link-chip">{rowTitle(db(), id)}</span>}
            </For>
          )}
        </Show>
      </span>
    );
  };

  return (
    <Show when={!props.readOnly && props.field.relation} fallback={chips()}>
      <Popover open={props.isOpen} onOpenChange={props.onOpenChange} placement="bottom-start">
        <PopoverTrigger class="dt-cell-button" aria-label={`${props.field.name}: choose linked rows`}>
          {chips()}
        </PopoverTrigger>
        <PopoverContent class="dt-option-picker">
          <Show when={target()} fallback={<p class="dt-muted dt-small">The linked database is not available.</p>}>
            <input
              class="dt-option-search"
              placeholder="Search rows"
              aria-label="Search rows"
              value={query()}
              onInput={(e) => setQuery(e.currentTarget.value)}
            />
            <ul class="dt-option-list" role="listbox" aria-multiselectable="true">
              <For each={candidates()} fallback={<li class="dt-muted dt-small">No rows.</li>}>
                {(r) => (
                  <li role="option" aria-selected={linked().includes(r.id)}>
                    <button type="button" class="dt-option-item" onClick={() => toggle(r.id)}>
                      <span class="dt-link-chip">{r.title}</span>
                      <Show when={linked().includes(r.id)}>
                        <Icon name="check" size={14} />
                      </Show>
                    </button>
                  </li>
                )}
              </For>
            </ul>
          </Show>
        </PopoverContent>
      </Popover>
    </Show>
  );
}

/** A rollup's or formula's value, for reading. */
export function ComputedText(props: { field: FieldInfo; value: CellValue }) {
  return (
    <span class={typeof props.value === "number" ? "dt-num dt-cell-fill" : "dt-cell-text dt-cell-fill"}>
      {typeof props.value === "number"
        ? props.value.toLocaleString(undefined, { maximumFractionDigits: 6 })
        : cellText(props.field, props.value)}
    </span>
  );
}
