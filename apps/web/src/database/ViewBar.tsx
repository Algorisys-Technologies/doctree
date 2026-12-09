import { For, Show, createSignal } from "solid-js";
import {
  DropdownMenu,
  DropdownMenuCheckboxItem,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuTrigger,
  Icon,
  NativeSelect,
  Popover,
  PopoverContent,
  PopoverTrigger,
} from "@algorisys/zen-ui-solid";
import type { Person } from "../workspace";
import { filterOps, isDateLike, isPersonLike, type Database, type FieldInfo, type Filter, type FilterOp } from "@doctree/model";
import { TYPE_ICON } from "./cells";

const OP_LABEL: Record<FilterOp, string> = {
  contains: "contains",
  notContains: "does not contain",
  is: "is",
  isNot: "is not",
  isEmpty: "is empty",
  isNotEmpty: "is not empty",
  gt: "is after / above",
  lt: "is before / below",
  checked: "is checked",
  unchecked: "is not checked",
};

const opLabel = (field: FieldInfo, op: FilterOp) =>
  field.type === "checklist" && (op === "checked" || op === "unchecked")
    ? op === "checked"
      ? "is complete"
      : "is not complete"
    : op === "gt"
      ? isDateLike(field.type)
        ? "is after"
        : ">"
      : op === "lt"
        ? isDateLike(field.type)
          ? "is before"
          : "<"
        : OP_LABEL[op];

const needsValue = (op: FilterOp) => !["isEmpty", "isNotEmpty", "checked", "unchecked"].includes(op);

/** Sorts, filters and visible fields of one view. Everyone sees the same (they are saved in the view). */
export function ViewBar(props: {
  db: Database;
  /** For filters on person fields. */
  people: Person[];
  viewId: string;
  version: number;
  readOnly: boolean;
  /** Index of the filter whose editor should be open (set by "Filter" in a field's menu). */
  editingFilter: number | null;
  onEditingFilter(i: number | null): void;
}) {
  const db = () => props.db;
  const fields = () => (
    props.version,
    db()
      .fieldOrder(props.viewId)
      .map((id) => db().field(id)!)
  );
  const sorts = () => (props.version, db().sorts(props.viewId));
  const groupName = () => {
    props.version;
    const id = db().view(props.viewId)?.groupBy;
    const f = id ? db().field(id) : undefined;
    return f?.type === "select" ? f.name || "Untitled" : "";
  };
  const filters = () => (props.version, db().filters(props.viewId));
  const fieldOf = (id: string) => db().field(id);

  const addFilter = (fieldId: string) => {
    const f = fieldOf(fieldId);
    if (!f) return;
    db().setFilters(props.viewId, [...filters(), { fieldId, op: filterOps(f.type)[0]! }]);
    props.onEditingFilter(filters().length - 1);
  };
  const updateFilter = (i: number, change: Partial<Filter>) => {
    const next = filters().map((f, j) => (j === i ? { ...f, ...change } : f));
    db().setFilters(props.viewId, next);
  };
  const removeFilter = (i: number) => {
    db().setFilters(
      props.viewId,
      filters().filter((_, j) => j !== i),
    );
    props.onEditingFilter(null);
  };

  return (
    <div class="dt-viewbar" role="toolbar" aria-label="View options">
      <For each={sorts()}>
        {(s) => (
          <span class="dt-pill">
            <button
              type="button"
              class="dt-pill-main"
              disabled={props.readOnly}
              title="Change direction"
              onClick={() =>
                db().setSorts(
                  props.viewId,
                  sorts().map((x) => (x.fieldId === s.fieldId ? { ...x, desc: !x.desc } : x)),
                )
              }
            >
              <Icon name={s.desc ? "sort-desc" : "sort-asc"} size={13} />
              {fieldOf(s.fieldId)?.name || "Untitled"}
            </button>
            <Show when={!props.readOnly}>
              <button
                type="button"
                class="dt-pill-x"
                aria-label={`Remove sort by ${fieldOf(s.fieldId)?.name}`}
                onClick={() =>
                  db().setSorts(
                    props.viewId,
                    sorts().filter((x) => x.fieldId !== s.fieldId),
                  )
                }
              >
                <Icon name="x" size={12} />
              </button>
            </Show>
          </span>
        )}
      </For>
      <For each={filters()}>
        {(flt, i) => {
          const field = () => fieldOf(flt.fieldId)!;
          return (
            <Popover
              open={props.editingFilter === i()}
              onOpenChange={(o) => props.onEditingFilter(o ? i() : null)}
              placement="bottom-start"
            >
              <PopoverTrigger class="dt-pill dt-pill-main" disabled={props.readOnly}>
                <Icon name="filter" size={13} />
                {field().name || "Untitled"} {opLabel(field(), flt.op)}
                <Show when={needsValue(flt.op) && flt.value !== undefined && flt.value !== ""}>
                  {" "}
                  <strong>{valueLabel(field(), flt.value)}</strong>
                </Show>
              </PopoverTrigger>
              <PopoverContent class="dt-filter-editor">
                <div class="dt-filter-row">
                  <span class="dt-filter-field">{field().name || "Untitled"}</span>
                  <NativeSelect
                    aria-label="Condition"
                    value={flt.op}
                    onChange={(e) =>
                      updateFilter(i(), {
                        op: e.currentTarget.value as FilterOp,
                      })
                    }
                  >
                    <For each={filterOps(field().type)}>{(op) => <option value={op}>{opLabel(field(), op)}</option>}</For>
                  </NativeSelect>
                </div>
                <Show when={needsValue(flt.op)}>
                  <FilterValue field={field()} filter={flt} people={props.people} onChange={(value) => updateFilter(i(), { value })} />
                </Show>
                <button type="button" class="dt-menu-item dt-danger" onClick={() => removeFilter(i())}>
                  <Icon name="trash" size={14} /> Remove filter
                </button>
              </PopoverContent>
            </Popover>
          );
        }}
      </For>
      <span class="dt-viewbar-spacer" />
      <Show when={!props.readOnly}>
        <DropdownMenu>
          <DropdownMenuTrigger class="dt-bar-btn">
            <Icon name="filter" size={14} /> Filter
          </DropdownMenuTrigger>
          <DropdownMenuContent>
            <DropdownMenuLabel>Filter by</DropdownMenuLabel>
            <For each={fields()}>
              {(f) => (
                <DropdownMenuItem onSelect={() => addFilter(f.id)}>
                  <Icon name={TYPE_ICON[f.type]} size={13} /> {f.name || "Untitled"}
                </DropdownMenuItem>
              )}
            </For>
          </DropdownMenuContent>
        </DropdownMenu>
        <DropdownMenu>
          <DropdownMenuTrigger class="dt-bar-btn">
            <Icon name="sort-asc" size={14} /> Sort
          </DropdownMenuTrigger>
          <DropdownMenuContent>
            <DropdownMenuLabel>Sort by</DropdownMenuLabel>
            <For each={fields().filter((f) => !sorts().some((s) => s.fieldId === f.id))}>
              {(f) => (
                <DropdownMenuItem onSelect={() => db().setSorts(props.viewId, [...sorts(), { fieldId: f.id, desc: false }])}>
                  <Icon name={TYPE_ICON[f.type]} size={13} /> {f.name || "Untitled"}
                </DropdownMenuItem>
              )}
            </For>
          </DropdownMenuContent>
        </DropdownMenu>
        <Show when={(props.version, db().view(props.viewId)?.layout === "grid")}>
          <DropdownMenu>
            <DropdownMenuTrigger class="dt-bar-btn">
              <Icon name="folder" size={14} /> {groupName() ? `Grouped by ${groupName()}` : "Group"}
            </DropdownMenuTrigger>
            <DropdownMenuContent>
              <DropdownMenuLabel>Group by</DropdownMenuLabel>
              <DropdownMenuItem onSelect={() => db().setGroupBy(props.viewId, null)}>None</DropdownMenuItem>
              <For each={fields().filter((f) => f.type === "select")}>
                {(f) => (
                  <DropdownMenuItem onSelect={() => db().setGroupBy(props.viewId, f.id)}>
                    <Icon name={TYPE_ICON[f.type]} size={13} /> {f.name || "Untitled"}
                  </DropdownMenuItem>
                )}
              </For>
            </DropdownMenuContent>
          </DropdownMenu>
        </Show>
        <DropdownMenu>
          <DropdownMenuTrigger class="dt-bar-btn">
            <Icon name="eye" size={14} /> Fields
          </DropdownMenuTrigger>
          <DropdownMenuContent>
            <DropdownMenuLabel>Shown in this view</DropdownMenuLabel>
            <For each={fields()}>
              {(f) => (
                <DropdownMenuCheckboxItem
                  checked={!db().isHidden(props.viewId, f.id)}
                  disabled={f.primary}
                  onChange={(shown: boolean) => db().setHidden(props.viewId, f.id, !shown)}
                >
                  {f.name || "Untitled"}
                </DropdownMenuCheckboxItem>
              )}
            </For>
          </DropdownMenuContent>
        </DropdownMenu>
      </Show>
    </div>
  );
}

function valueLabel(field: FieldInfo, value: Filter["value"]): string {
  if (field.type === "select" || field.type === "multiSelect") return field.options.find((o) => o.id === value)?.name ?? "";
  return String(value);
}

function FilterValue(props: { field: FieldInfo; filter: Filter; people: Person[]; onChange(v: string | number | undefined): void }) {
  const type = () => props.field.type;
  return (
    <Show
      when={!isPersonLike(type())}
      fallback={
        <NativeSelect
          aria-label="Value"
          value={String(props.filter.value ?? "")}
          onChange={(e) => props.onChange(e.currentTarget.value || undefined)}
        >
          <option value="">Choose someone…</option>
          <For each={props.people.filter((p) => !p.bot)}>{(p) => <option value={p.id}>{p.name}</option>}</For>
        </NativeSelect>
      }
    >
      <Show
        when={type() === "select" || type() === "multiSelect"}
        fallback={
          <input
            class="dt-field-rename"
            aria-label="Value"
            type={type() === "number" ? "number" : isDateLike(type()) ? "date" : "text"}
            value={props.filter.value ?? ""}
            autofocus
            onInput={(e) => {
              const raw = e.currentTarget.value;
              props.onChange(type() === "number" ? (raw === "" ? undefined : Number(raw)) : raw);
            }}
          />
        }
      >
        <NativeSelect
          aria-label="Value"
          value={String(props.filter.value ?? "")}
          onChange={(e) => props.onChange(e.currentTarget.value || undefined)}
        >
          <option value="">Choose…</option>
          <For each={props.field.options}>{(o) => <option value={o.id}>{o.name}</option>}</For>
        </NativeSelect>
      </Show>
    </Show>
  );
}
