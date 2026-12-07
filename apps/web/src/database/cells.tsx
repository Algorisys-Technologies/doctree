import { For, Show, createMemo, createSignal } from "solid-js";
import { Checkbox, Icon, Popover, PopoverContent, PopoverTrigger, type IconName } from "@algorisys/zen-ui-solid";
import type { CellValue, Database, FieldInfo, FieldType, SelectOption } from "@doctree/model";

export const TYPE_LABEL: Record<FieldType, string> = {
  text: "Text",
  number: "Number",
  select: "Select",
  multiSelect: "Multi-select",
  checkbox: "Checkbox",
  date: "Date",
  url: "Link",
  checklist: "Checklist",
  media: "Files & media",
  person: "Person",
  createdBy: "Created by",
  editedBy: "Last edited by",
  relation: "Relation",
  rollup: "Rollup",
  formula: "Formula",
  createdTime: "Created time",
  editedTime: "Last edited",
};

export const TYPE_ICON: Record<FieldType, IconName> = {
  text: "edit",
  number: "percent",
  select: "chevron-down",
  multiSelect: "tag",
  checkbox: "check-circle",
  date: "calendar",
  url: "external-link",
  checklist: "check",
  media: "folder-open",
  person: "users",
  createdBy: "users",
  editedBy: "users",
  relation: "arrow-right",
  rollup: "inbox",
  formula: "cog",
  createdTime: "clock",
  editedTime: "clock",
};

export function OptionChip(props: { option: SelectOption }) {
  return (
    <span class="dt-chip" data-color={props.option.color}>
      {props.option.name || "Untitled"}
    </span>
  );
}

/**
 * Pick one option (select) or several (multi-select), and make new ones by
 * typing a name that does not exist yet.
 */
export function OptionCell(props: {
  db: Database;
  field: FieldInfo;
  value: CellValue;
  readOnly: boolean;
  onChange(value: string | string[] | null): void;
  /** Kept by the grid: the table remounts cells when its data changes. */
  open: boolean;
  onOpenChange(open: boolean): void;
}) {
  const multi = () => props.field.type === "multiSelect";
  const selected = createMemo(() => (Array.isArray(props.value) ? props.value : props.value ? [String(props.value)] : []));
  const chosen = () => selected().flatMap((id) => props.field.options.find((o) => o.id === id) ?? []);
  const open = () => props.open;
  const setOpen = (o: boolean) => props.onOpenChange(o);
  const [query, setQuery] = createSignal("");
  const shown = () => {
    const q = query().trim().toLowerCase();
    return props.field.options.filter((o) => !q || o.name.toLowerCase().includes(q));
  };
  const exact = () => props.field.options.find((o) => o.name.toLowerCase() === query().trim().toLowerCase());

  const toggle = (id: string) => {
    if (multi()) {
      const now = selected();
      props.onChange(now.includes(id) ? now.filter((x) => x !== id) : [...now, id]);
    } else {
      props.onChange(selected()[0] === id ? null : id);
      setOpen(false);
    }
  };
  const create = () => {
    const name = query().trim();
    if (!name) return;
    const existing = exact();
    const id = existing?.id ?? props.db.addOption(props.field.id, name);
    setQuery("");
    if (!selected().includes(id)) toggle(id);
    else if (!multi()) setOpen(false);
  };

  const chips = (
    <span class="dt-chips">
      <For each={chosen()}>{(o) => <OptionChip option={o} />}</For>
    </span>
  );
  return (
    <Show when={!props.readOnly} fallback={chips}>
      <Popover open={open()} onOpenChange={setOpen} placement="bottom-start">
        <PopoverTrigger class="dt-cell-button" aria-label={`${props.field.name}: choose`}>
          {chips}
        </PopoverTrigger>
        <PopoverContent class="dt-option-picker">
          <input
            class="dt-option-search"
            placeholder={props.field.options.length ? "Search or add an option" : "Type to add an option"}
            aria-label="Search or add an option"
            value={query()}
            onInput={(e) => setQuery(e.currentTarget.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter") {
                e.preventDefault();
                const only = shown();
                if (!exact() && only.length === 1 && query().trim()) toggle(only[0]!.id);
                else create();
              }
            }}
          />
          <ul class="dt-option-list" role="listbox" aria-multiselectable={multi()}>
            <For each={shown()}>
              {(o) => (
                <li role="option" aria-selected={selected().includes(o.id)}>
                  <button type="button" class="dt-option-item" onClick={() => toggle(o.id)}>
                    <OptionChip option={o} />
                    <Show when={selected().includes(o.id)}>
                      <Icon name="check" size={14} />
                    </Show>
                  </button>
                </li>
              )}
            </For>
          </ul>
          <Show when={query().trim() && !exact()}>
            <button type="button" class="dt-option-item dt-option-create" onClick={create}>
              <Icon name="plus" size={14} /> Add “{query().trim()}”
            </button>
          </Show>
        </PopoverContent>
      </Popover>
    </Show>
  );
}

export function CheckboxCell(props: { value: CellValue; readOnly: boolean; label: string; onChange(v: boolean): void }) {
  return (
    <Checkbox
      size="sm"
      checked={props.value === true}
      disabled={props.readOnly}
      aria-label={props.label}
      onChange={(v) => props.onChange(v)}
    />
  );
}

export function DateCell(props: { value: CellValue; readOnly: boolean; label: string; onChange(v: string | null): void }) {
  return (
    <Show when={!props.readOnly} fallback={<span>{formatDate(props.value)}</span>}>
      <input
        type="date"
        class="dt-date-input"
        aria-label={props.label}
        value={typeof props.value === "string" ? props.value : ""}
        onChange={(e) => props.onChange(e.currentTarget.value || null)}
      />
    </Show>
  );
}

/** A day (YYYY-MM-DD) or a time (YYYY-MM-DDTHH:MM) for people to read. */
export function formatDate(value: CellValue): string {
  if (typeof value !== "string") return "";
  if (value.length > 10) {
    const t = new Date(value);
    return Number.isNaN(t.getTime()) ? value : t.toLocaleString(undefined, { dateStyle: "medium", timeStyle: "short" });
  }
  const d = new Date(`${value}T00:00:00`);
  return Number.isNaN(d.getTime())
    ? value
    : d.toLocaleDateString(undefined, {
        year: "numeric",
        month: "short",
        day: "numeric",
      });
}

/** Only web links are clickable: never javascript: or the like. */
export function safeHref(value: string): string | undefined {
  try {
    const url = new URL(/^[a-z][a-z0-9+.-]*:/i.test(value) ? value : `https://${value}`);
    return url.protocol === "http:" || url.protocol === "https:" ? url.href : undefined;
  } catch {
    return undefined;
  }
}

export function LinkText(props: { value: string }) {
  const href = () => safeHref(props.value);
  return (
    <Show when={href()} fallback={<span class="dt-cell-fill">{props.value}</span>}>
      <a class="dt-cell-link dt-cell-fill" href={href()} target="_blank" rel="noopener noreferrer" onClick={(e) => e.stopPropagation()}>
        {props.value}
      </a>
    </Show>
  );
}
