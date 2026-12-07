import { For, Show, createSignal } from "solid-js";
import { Icon, NativeSelect, Popover, PopoverContent, PopoverTrigger } from "@algorisys/zen-ui-solid";
import { FIELD_TYPES, OPTION_COLORS, isComputed, type Database, type FieldInfo, type FieldType, type OptionColor } from "@doctree/model";
import { OptionChip, TYPE_ICON, TYPE_LABEL } from "./cells";

/**
 * A column header: the field's name, and a menu to rename it, change its type,
 * edit its choices, sort or filter by it, hide it or delete it.
 */
export function FieldMenu(props: {
  db: Database;
  viewId: string;
  field: FieldInfo;
  readOnly: boolean;
  onFilter(fieldId: string): void;
  /** Kept by the grid: the table remounts headers when its data changes. */
  open: boolean;
  onOpenChange(open: boolean): void;
}) {
  const open = () => props.open;
  const setOpen = (o: boolean) => props.onOpenChange(o);
  const db = () => props.db;
  const f = () => props.field;
  const sortBy = (desc: boolean) => {
    const rest = db()
      .sorts(props.viewId)
      .filter((s) => s.fieldId !== f().id);
    db().setSorts(props.viewId, [{ fieldId: f().id, desc }, ...rest]);
    setOpen(false);
  };
  const label = (
    <span class="dt-field-head">
      <Icon name={TYPE_ICON[f().type]} size={13} />
      <span class="dt-field-name">{f().name || "Untitled"}</span>
    </span>
  );
  return (
    <Show when={!props.readOnly} fallback={label}>
      <Popover open={open()} onOpenChange={setOpen} placement="bottom-start">
        <PopoverTrigger class="dt-field-trigger" aria-label={`Field ${f().name || "Untitled"}: options`}>
          {label}
        </PopoverTrigger>
        <PopoverContent class="dt-field-menu">
          <input
            class="dt-field-rename"
            aria-label="Field name"
            value={f().name}
            onChange={(e) => db().renameField(f().id, e.currentTarget.value.trim() || f().name)}
            onKeyDown={(e) => e.key === "Enter" && e.currentTarget.blur()}
          />
          <Show when={!f().primary}>
            <label class="dt-menu-row">
              <span>Type</span>
              <NativeSelect
                aria-label="Field type"
                value={f().type}
                onChange={(e) => db().setFieldType(f().id, e.currentTarget.value as FieldType)}
              >
                <For each={props.field.primary ? FIELD_TYPES.filter((t) => !isComputed(t)) : FIELD_TYPES}>
                  {(t) => <option value={t}>{TYPE_LABEL[t]}</option>}
                </For>
              </NativeSelect>
            </label>
          </Show>
          <Show when={f().type === "select" || f().type === "multiSelect"}>
            <OptionsEditor db={db()} field={f()} />
          </Show>
          <div class="dt-menu-sep" />
          <button type="button" class="dt-menu-item" onClick={() => sortBy(false)}>
            <Icon name="sort-asc" size={14} /> Sort ascending
          </button>
          <button type="button" class="dt-menu-item" onClick={() => sortBy(true)}>
            <Icon name="sort-desc" size={14} /> Sort descending
          </button>
          <button
            type="button"
            class="dt-menu-item"
            onClick={() => {
              setOpen(false);
              props.onFilter(f().id);
            }}
          >
            <Icon name="filter" size={14} /> Filter
          </button>
          <Show when={!f().primary}>
            <button
              type="button"
              class="dt-menu-item"
              onClick={() => {
                db().setHidden(props.viewId, f().id, true);
                setOpen(false);
              }}
            >
              <Icon name="eye" size={14} /> Hide in this view
            </button>
            <button
              type="button"
              class="dt-menu-item dt-danger"
              onClick={() => {
                setOpen(false);
                db().deleteField(f().id);
              }}
            >
              <Icon name="trash" size={14} /> Delete field
            </button>
          </Show>
        </PopoverContent>
      </Popover>
    </Show>
  );
}

function OptionsEditor(props: { db: Database; field: FieldInfo }) {
  const [name, setName] = createSignal("");
  const add = () => {
    const n = name().trim();
    if (!n) return;
    props.db.addOption(props.field.id, n);
    setName("");
  };
  return (
    <div class="dt-options">
      <span class="dt-menu-label">Options</span>
      <ul>
        <For each={props.field.options}>
          {(o) => (
            <li class="dt-option-row">
              <OptionChip option={o} />
              <input
                class="dt-option-name"
                aria-label={`Rename option ${o.name}`}
                value={o.name}
                onChange={(e) =>
                  props.db.updateOption(props.field.id, o.id, {
                    name: e.currentTarget.value,
                  })
                }
              />
              <select
                class="dt-option-color"
                aria-label={`Colour of ${o.name}`}
                value={o.color}
                onChange={(e) =>
                  props.db.updateOption(props.field.id, o.id, {
                    color: e.currentTarget.value as OptionColor,
                  })
                }
              >
                <For each={OPTION_COLORS}>{(c) => <option value={c}>{c}</option>}</For>
              </select>
              <button
                type="button"
                class="dt-icon-btn"
                aria-label={`Delete option ${o.name}`}
                onClick={() => props.db.deleteOption(props.field.id, o.id)}
              >
                <Icon name="x" size={12} />
              </button>
            </li>
          )}
        </For>
      </ul>
      <input
        class="dt-field-rename"
        placeholder="Add an option"
        aria-label="Add an option"
        value={name()}
        onInput={(e) => setName(e.currentTarget.value)}
        onKeyDown={(e) => {
          if (e.key === "Enter") {
            e.preventDefault();
            add();
          }
        }}
      />
    </div>
  );
}
