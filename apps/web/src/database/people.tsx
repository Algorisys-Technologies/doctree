import { For, Show, createSignal } from "solid-js";
import { Icon, Popover, PopoverContent, PopoverTrigger } from "@algorisys/zen-ui-solid";
import type { CellValue, FieldInfo } from "@doctree/model";
import { personName, type Person } from "../workspace";

/** A person: their initial in a circle, and their name. */
export function PersonChip(props: { people: Person[]; id: string }) {
  const name = () => personName(props.people, props.id);
  return (
    <span class="dt-person">
      <span class="dt-avatar" aria-hidden="true">
        {name().trim().charAt(0).toUpperCase() || "?"}
      </span>
      {name()}
    </span>
  );
}

/** People in a cell; for person fields, a picker to change them. */
export function PersonCell(props: {
  people: Person[];
  field: FieldInfo;
  value: CellValue;
  readOnly: boolean;
  onChange(value: string[] | null): void;
  /** Kept by the grid: the table remounts cells when its data changes. */
  isOpen: boolean;
  onOpenChange(open: boolean): void;
}) {
  const chosen = () => (Array.isArray(props.value) ? props.value : []);
  const [query, setQuery] = createSignal("");
  const shown = () => {
    const q = query().trim().toLowerCase();
    return props.people.filter((p) => !p.bot).filter((p) => !q || p.name.toLowerCase().includes(q) || p.email?.toLowerCase().includes(q));
  };
  const toggle = (id: string) => {
    const now = chosen();
    const next = now.includes(id) ? now.filter((x) => x !== id) : [...now, id];
    props.onChange(next.length ? next : null);
  };
  const chips = () => (
    <span class="dt-chips">
      <For each={chosen()}>{(id) => <PersonChip people={props.people} id={id} />}</For>
    </span>
  );
  return (
    <Show when={!props.readOnly && props.field.type === "person"} fallback={chips()}>
      <Popover open={props.isOpen} onOpenChange={props.onOpenChange} placement="bottom-start">
        <PopoverTrigger class="dt-cell-button" aria-label={`${props.field.name}: choose people`}>
          {chips()}
        </PopoverTrigger>
        <PopoverContent class="dt-option-picker">
          <input
            class="dt-option-search"
            placeholder="Search people"
            aria-label="Search people"
            value={query()}
            onInput={(e) => setQuery(e.currentTarget.value)}
          />
          <ul class="dt-option-list" role="listbox" aria-multiselectable="true">
            <For each={shown()} fallback={<li class="dt-muted dt-small">Nobody matches.</li>}>
              {(p) => (
                <li role="option" aria-selected={chosen().includes(p.id)}>
                  <button type="button" class="dt-option-item" onClick={() => toggle(p.id)}>
                    <PersonChip people={props.people} id={p.id} />
                    <Show when={chosen().includes(p.id)}>
                      <Icon name="check" size={14} />
                    </Show>
                  </button>
                </li>
              )}
            </For>
          </ul>
        </PopoverContent>
      </Popover>
    </Show>
  );
}
