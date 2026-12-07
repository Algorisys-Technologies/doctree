import { For, Show, createSignal } from "solid-js";
import { Icon, NativeSelect, Popover, PopoverContent, PopoverTrigger } from "@algorisys/zen-ui-solid";
import {
  FIELD_TYPES,
  FORMULA_FUNCTIONS,
  OPTION_COLORS,
  ROLLUP_CALCS,
  formulaError,
  isComputed,
  type Database,
  type FieldInfo,
  type FieldType,
  type OptionColor,
  type RollupCalc,
} from "@doctree/model";
import type { Workspace } from "../workspace";
import { OptionChip, TYPE_ICON, TYPE_LABEL } from "./cells";
import type { OpenDatabase } from "./useDatabase";

/**
 * A column header: the field's name, and a menu to rename it, change its type,
 * edit its choices, sort or filter by it, hide it or delete it.
 */
export function FieldMenu(props: {
  ws: Workspace;
  /** The database this field belongs to, open with the ones it links to. */
  source: OpenDatabase;
  databaseId: string;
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
          <FieldConfig ws={props.ws} source={props.source} databaseId={props.databaseId} field={f()} />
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

const CALC_LABEL: Record<RollupCalc, string> = {
  show: "Show values",
  count: "Count linked rows",
  countValues: "Count values",
  sum: "Sum",
  average: "Average",
  min: "Smallest",
  max: "Largest",
};

const [formulaDrafts, setFormulaDrafts] = createSignal<Record<string, string>>({});

/** Settings for relations (which database), rollups (what to sum up) and formulas (the expression). */
function FieldConfig(props: { ws: Workspace; source: OpenDatabase; databaseId: string; field: FieldInfo }) {
  const db = () => props.source.db;
  const folder = props.ws.folder;
  const databases = () =>
    [...folder.pages.keys()]
      .filter((id) => folder.meta(id)?.kind === "database" && !folder.isTrashed(id))
      .map((id) => ({ id, name: (id === props.databaseId ? "This database" : folder.meta(id)?.name) || "Untitled" }));
  const relations = () => (
    props.source.version(),
    db()
      .fieldOrder(db().viewIds()[0] ?? "")
      .map((id) => db().field(id)!)
      .filter((x) => x?.type === "relation")
  );
  const rollup = () => props.field.rollup;
  const relationField = () => (rollup()?.relationField ? db().field(rollup()!.relationField!) : undefined);
  const targetFields = () => {
    props.source.version();
    const target = relationField()?.relation?.databaseId;
    const other = target ? props.source.other(target) : undefined;
    if (!other) return [];
    return [...other.db.fields.keys()].map((id) => other.db.field(id)!).filter((x) => x.id !== props.field.id);
  };
  // Kept outside the component: the table redraws headers when its data changes.
  const draft = () => formulaDrafts()[props.field.id] ?? null;
  const setDraft = (v: string | null) =>
    setFormulaDrafts((d) => {
      const { [props.field.id]: _, ...rest } = d;
      return v === null ? rest : { ...rest, [props.field.id]: v };
    });
  const expression = () => draft() ?? props.field.formula ?? "";
  const error = () => (expression().trim() ? formulaError(expression()) : null);

  return (
    <>
      <Show when={props.field.type === "relation"}>
        <label class="dt-menu-row">
          <span>Links to</span>
          <NativeSelect
            aria-label="Linked database"
            value={props.field.relation?.databaseId ?? ""}
            onChange={(e) => e.currentTarget.value && db().setRelation(props.field.id, e.currentTarget.value)}
          >
            <option value="">Choose a database…</option>
            <For each={databases()}>{(d) => <option value={d.id}>{d.name}</option>}</For>
          </NativeSelect>
        </label>
      </Show>
      <Show when={props.field.type === "rollup"}>
        <Show
          when={relations().length}
          fallback={<p class="dt-muted dt-small dt-menu-note">Add a relation field first: a rollup sums up the rows it links to.</p>}
        >
          <label class="dt-menu-row">
            <span>Relation</span>
            <NativeSelect
              aria-label="Rollup relation"
              value={rollup()?.relationField ?? ""}
              onChange={(e) =>
                db().setRollup(props.field.id, { relationField: e.currentTarget.value || undefined, targetField: undefined })
              }
            >
              <option value="">Choose…</option>
              <For each={relations()}>{(r) => <option value={r.id}>{r.name || "Untitled"}</option>}</For>
            </NativeSelect>
          </label>
          <label class="dt-menu-row">
            <span>Calculate</span>
            <NativeSelect
              aria-label="Rollup calculation"
              value={rollup()?.calc ?? "show"}
              onChange={(e) => db().setRollup(props.field.id, { calc: e.currentTarget.value as RollupCalc })}
            >
              <For each={ROLLUP_CALCS}>{(c) => <option value={c}>{CALC_LABEL[c]}</option>}</For>
            </NativeSelect>
          </label>
          <Show when={rollup()?.calc !== "count"}>
            <label class="dt-menu-row">
              <span>Of</span>
              <NativeSelect
                aria-label="Rollup field"
                value={rollup()?.targetField ?? ""}
                disabled={!targetFields().length}
                onChange={(e) => db().setRollup(props.field.id, { targetField: e.currentTarget.value || undefined })}
              >
                <option value="">Choose a field…</option>
                <For each={targetFields()}>{(t) => <option value={t.id}>{t.name || "Untitled"}</option>}</For>
              </NativeSelect>
            </label>
          </Show>
        </Show>
      </Show>
      <Show when={props.field.type === "formula"}>
        <label class="dt-menu-col">
          <span>Formula</span>
          <textarea
            class="dt-formula-input"
            aria-label="Formula"
            aria-invalid={error() ? "true" : undefined}
            aria-describedby={`formula-help-${props.field.id}`}
            rows={3}
            spellcheck={false}
            placeholder='prop("Price") * prop("Qty")'
            value={expression()}
            onInput={(e) => setDraft(e.currentTarget.value)}
            onBlur={() => {
              if (draft() !== null && !error()) db().setFormula(props.field.id, draft()!);
              setDraft(null);
            }}
            onKeyDown={(e) => {
              if (e.key === "Enter" && !e.shiftKey) {
                e.preventDefault();
                e.currentTarget.blur();
              }
            }}
          />
        </label>
        <p
          id={`formula-help-${props.field.id}`}
          class={error() ? "dt-small dt-menu-note dt-danger" : "dt-small dt-menu-note dt-muted"}
          role={error() ? "alert" : undefined}
        >
          {error() ?? `Fields: prop("Name"). Functions: ${FORMULA_FUNCTIONS.filter((x) => x !== "prop").join(", ")}.`}
        </p>
      </Show>
    </>
  );
}
