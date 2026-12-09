import { For, Match, Show, Switch, createMemo, createResource, createSignal, onCleanup } from "solid-js";
import { Icon, Sheet, SheetContent, SheetTitle } from "@algorisys/zen-ui-solid";
import { BlockEditor } from "@doctree/block-editor-solid";
import { yjsAdapter } from "@doctree/block-editor-core/yjs";
import { isComputed, isPersonLike, rowBodyId, type CellValue, type FieldInfo } from "@doctree/model";
import { contentOf, type Workspace } from "../workspace";
import { ChecklistCell } from "./checklist";
import { MediaCell } from "./media";
import { PersonCell } from "./people";
import { ComputedText, RelationCell } from "./relation";
import { CheckboxCell, DateCell, LinkText, OptionCell, TYPE_ICON, formatDate } from "./cells";
import type { OpenDatabase } from "./useDatabase";
import { DateReminder } from "../reminders/Reminders";

/**
 * A row opened as a page, beside the grid: its title, every field as a
 * property, and a body of blocks (a document doc whose id comes from the row's).
 */
export function RowSheet(props: {
  ws: Workspace;
  open: OpenDatabase;
  viewId: string;
  rowId: string | null;
  readOnly: boolean;
  onClose(): void;
}) {
  return (
    <Sheet open={props.rowId !== null} onOpenChange={(o) => !o && props.onClose()}>
      <SheetContent side="right" class="dt-row-sheet">
        <Show when={props.rowId} keyed>
          {(rowId) => <RowPage ws={props.ws} open={props.open} viewId={props.viewId} rowId={rowId} readOnly={props.readOnly} />}
        </Show>
      </SheetContent>
    </Sheet>
  );
}

function RowPage(props: { ws: Workspace; open: OpenDatabase; viewId: string; rowId: string; readOnly: boolean }) {
  const db = props.open.db;
  const fields = createMemo(() => (props.open.version(), db.fieldOrder(props.viewId).map((id) => db.field(id)!)));
  const primary = () => fields().find((f) => f.primary);
  const value = (f: FieldInfo): CellValue => (
    props.open.version(),
    props.open.db.cell(f, props.rowId!, props.open.row(props.rowId!), props.open.ctx)
  );
  const set = (f: FieldInfo, v: CellValue) => props.open.row(props.rowId)?.set(f.id, v, props.ws.userId);
  const [picker, setPicker] = createSignal<string | null>(null);
  const [bodyId] = createResource(() => rowBodyId(props.rowId));

  return (
    <div class="dt-row-page">
      <SheetTitle class="dt-sr-only">Row</SheetTitle>
      <input
        class="dt-title dt-row-title"
        aria-label="Row title"
        placeholder="Untitled"
        readOnly={props.readOnly}
        value={(primary() && (value(primary()!) as string)) ?? ""}
        onInput={(e) => primary() && set(primary()!, e.currentTarget.value)}
      />
      <dl class="dt-props">
        <For each={fields().filter((f) => !f.primary)}>
          {(f) => (
            <>
              <dt>
                <Icon name={TYPE_ICON[f.type]} size={13} /> {f.name || "Untitled"}
              </dt>
              <dd>
                <Switch>
                  <Match when={f.type === "checkbox"}>
                    <CheckboxCell value={value(f)} readOnly={props.readOnly} label={f.name} onChange={(v) => set(f, v)} />
                  </Match>
                  <Match when={f.type === "date"}>
                    <span class="dt-date-with-bell">
                      <DateCell value={value(f)} readOnly={props.readOnly} label={f.name} onChange={(v) => set(f, v)} />
                      <DateReminder ws={props.ws} databaseId={props.open.id} rowId={props.rowId} fieldId={f.id} fieldName={f.name} />
                    </span>
                  </Match>
                  <Match when={f.type === "select" || f.type === "multiSelect"}>
                    <OptionCell
                      db={db}
                      field={f}
                      value={value(f)}
                      readOnly={props.readOnly}
                      onChange={(v) => set(f, v)}
                      open={picker() === f.id}
                      onOpenChange={(o) => setPicker(o ? f.id : null)}
                    />
                  </Match>
                  <Match when={f.type === "checklist"}>
                    <ChecklistCell
                      field={f}
                      value={value(f)}
                      readOnly={props.readOnly}
                      onChange={(v) => set(f, v)}
                      isOpen={picker() === f.id}
                      onOpenChange={(o) => setPicker(o ? f.id : null)}
                    />
                  </Match>
                  <Match when={f.type === "media"}>
                    <MediaCell
                      files={props.ws.files}
                      field={f}
                      value={value(f)}
                      readOnly={props.readOnly}
                      onChange={(v) => set(f, v)}
                      isOpen={picker() === f.id}
                      onOpenChange={(o) => setPicker(o ? f.id : null)}
                    />
                  </Match>
                  <Match when={isPersonLike(f.type)}>
                    <PersonCell
                      people={props.ws.people()}
                      field={f}
                      value={value(f)}
                      readOnly={props.readOnly}
                      onChange={(v) => set(f, v)}
                      isOpen={picker() === f.id}
                      onOpenChange={(o) => setPicker(o ? f.id : null)}
                    />
                  </Match>
                  <Match when={f.type === "relation"}>
                    <RelationCell
                      open={props.open}
                      field={f}
                      rowId={props.rowId!}
                      value={value(f)}
                      readOnly={props.readOnly}
                      onChange={(v) => set(f, v)}
                      isOpen={picker() === f.id}
                      onOpenChange={(o) => setPicker(o ? f.id : null)}
                    />
                  </Match>
                  <Match when={f.type === "rollup" || f.type === "formula"}>
                    <ComputedText field={f} value={value(f)} />
                  </Match>
                  <Match when={isComputed(f.type)}>
                    <span class="dt-muted">{formatDate(value(f))}</span>
                  </Match>
                  <Match when={props.readOnly && f.type === "url"}>
                    <LinkText value={String(value(f) ?? "")} />
                  </Match>
                  <Match when={true}>
                    <input
                      class="dt-prop-input"
                      aria-label={f.name || "Untitled"}
                      type={f.type === "number" ? "number" : "text"}
                      readOnly={props.readOnly}
                      placeholder="Empty"
                      value={value(f) === null ? "" : String(value(f))}
                      onChange={(e) => {
                        const raw = e.currentTarget.value;
                        set(f, f.type === "number" ? (raw === "" || !Number.isFinite(Number(raw)) ? null : Number(raw)) : raw);
                      }}
                    />
                  </Match>
                </Switch>
              </dd>
            </>
          )}
        </For>
      </dl>
      <Show when={bodyId()} keyed>
        {(id) => <RowBody ws={props.ws} bodyId={id} readOnly={props.readOnly} />}
      </Show>
    </div>
  );
}

function RowBody(props: { ws: Workspace; bodyId: string; readOnly: boolean }) {
  const page = props.ws.openPage(props.bodyId);
  onCleanup(() => void page.destroy());
  const [loaded] = createResource(() => page.ready.then(() => true));
  return (
    <Show when={loaded()}>
      <BlockEditor
        class="dt-editor dt-row-body"
        adapter={yjsAdapter({ fragment: contentOf(page.doc), awareness: page.awareness })}
        files={props.ws.files}
        editable={!props.readOnly}
      />
    </Show>
  );
}
