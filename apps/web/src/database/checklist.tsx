import { For, Show, createSignal } from "solid-js";
import { Checkbox, Icon, Popover, PopoverContent, PopoverTrigger } from "@algorisys/zen-ui-solid";
import { readChecklist, writeChecklist, type CellValue, type ChecklistItem, type FieldInfo } from "@doctree/model";

/** How far a checklist is: a bar and "done/all". */
function Progress(props: { items: ChecklistItem[] }) {
  const done = () => props.items.filter((i) => i.done).length;
  return (
    <Show when={props.items.length}>
      <span class="dt-progress">
        <span
          class="dt-progress-bar"
          role="progressbar"
          aria-valuemin={0}
          aria-valuemax={props.items.length}
          aria-valuenow={done()}
          aria-label="Done"
        >
          <span style={{ width: `${(done() / props.items.length) * 100}%` }} />
        </span>
        <span class="dt-small dt-muted">
          {done()}/{props.items.length}
        </span>
      </span>
    </Show>
  );
}

/** A checklist in a cell: its progress, and a popover to tick, edit, add and remove items. */
export function ChecklistCell(props: {
  field: FieldInfo;
  value: CellValue;
  readOnly: boolean;
  onChange(value: string[] | null): void;
  /** Kept by the grid: the table remounts cells when its data changes. */
  isOpen: boolean;
  onOpenChange(open: boolean): void;
}) {
  const items = () => readChecklist(props.value);
  const save = (next: ChecklistItem[]) => props.onChange(next.length ? writeChecklist(next) : null);
  const update = (i: number, patch: Partial<ChecklistItem>) => save(items().map((x, k) => (k === i ? { ...x, ...patch } : x)));
  const [draft, setDraft] = createSignal("");
  const add = () => {
    const text = draft().trim();
    if (!text) return;
    save([...items(), { text, done: false }]);
    setDraft("");
  };
  return (
    <Show when={!props.readOnly} fallback={<Progress items={items()} />}>
      <Popover open={props.isOpen} onOpenChange={props.onOpenChange} placement="bottom-start">
        <PopoverTrigger class="dt-cell-button" aria-label={`${props.field.name}: edit checklist`}>
          <Progress items={items()} />
        </PopoverTrigger>
        <PopoverContent class="dt-option-picker dt-checklist">
          <ul class="dt-option-list">
            <For each={items()}>
              {(item, i) => (
                <li class="dt-check-item">
                  <Checkbox checked={item.done} aria-label={`Done: ${item.text}`} onChange={(done: boolean) => update(i(), { done })} />
                  <input
                    class="dt-check-text"
                    aria-label="Item"
                    value={item.text}
                    data-done={item.done ? "" : undefined}
                    onChange={(e) => {
                      const text = e.currentTarget.value.trim();
                      if (text) update(i(), { text });
                      else save(items().filter((_, k) => k !== i()));
                    }}
                  />
                  <button
                    type="button"
                    class="dt-icon-btn"
                    aria-label={`Remove ${item.text}`}
                    onClick={() => save(items().filter((_, k) => k !== i()))}
                  >
                    <Icon name="x" size={12} />
                  </button>
                </li>
              )}
            </For>
          </ul>
          <input
            class="dt-option-search"
            placeholder="Add an item"
            aria-label="Add an item"
            value={draft()}
            onInput={(e) => setDraft(e.currentTarget.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter") {
                e.preventDefault();
                add();
              }
            }}
          />
        </PopoverContent>
      </Popover>
    </Show>
  );
}
