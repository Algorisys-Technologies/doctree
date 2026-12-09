import { Show, createMemo, createSignal } from "solid-js";
import {
  Button,
  ColumnMapper,
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
  autoMap,
  toast,
  type ColumnMapping,
  type MapperField,
  type MappingValidation,
} from "@algorisys/zen-ui-solid";
import { NEW_FIELD, isComputed } from "@doctree/model";
import type { Workspace } from "../workspace";
import { importIntoDatabase } from "./csv";
import type { OpenDatabase } from "./useDatabase";

/** Mapper ids of "make a new field from this column". */
const NEW_PREFIX = "new:";

/**
 * Import a CSV file into a database: each column onto a field (matched by name
 * to start with), or into a new field, or left out, with a preview of the rows.
 */
export function CsvImportDialog(props: {
  ws: Workspace;
  open: OpenDatabase;
  /** The parsed file, header first; null when closed. */
  file: { name: string; table: string[][] } | null;
  onClose(): void;
}) {
  const db = props.open.db;
  const headers = () => props.file?.table[0] ?? [];
  // The fields a column can go to, and where each column goes to start with.
  const setup = createMemo(() => {
    props.open.version();
    const existing = db.fieldOrder(db.viewIds()[0] ?? "").flatMap((id): MapperField[] => {
      const f = db.field(id);
      if (!f || isComputed(f.type) || f.type === "media") return [];
      return [{ id: f.id, label: f.name || "Untitled", type: f.type === "number" ? "number" : f.type === "date" ? "date" : "text" }];
    });
    const start: ColumnMapping = autoMap(headers(), existing);
    // Nothing named like the title field: the first column is the title, as in most files.
    const primary = db.primaryField();
    const first = headers()[0];
    if (primary && first?.trim() && !start[first] && !Object.values(start).includes(primary.id)) start[first] = primary.id;
    // Columns that match no field may become new ones.
    const fresh = [...new Set(headers().filter((h) => h.trim() && !start[h]))].map(
      (h): MapperField => ({ id: NEW_PREFIX + h, label: `New field: ${h.trim()}` }),
    );
    for (const f of fresh) start[f.id.slice(NEW_PREFIX.length)] = f.id;
    return { fields: [...existing, ...fresh], start };
  });
  const fields = () => setup().fields;
  const initial = () => setup().start;
  const [mapping, setMapping] = createSignal<ColumnMapping | null>(null);
  const [check, setCheck] = createSignal<MappingValidation | null>(null);
  const [busy, setBusy] = createSignal(false);
  const current = () => mapping() ?? initial();
  const rowCount = () => Math.max(0, (props.file?.table.length ?? 1) - 1);
  const mapped = () => Object.values(current()).filter(Boolean).length;

  const close = () => {
    setMapping(null);
    setCheck(null);
    props.onClose();
  };

  const run = async () => {
    const file = props.file;
    if (!file) return;
    const m = current();
    const columns = headers().map((h) => {
      const to = m[h];
      return !to ? null : to.startsWith(NEW_PREFIX) ? NEW_FIELD : to;
    });
    setBusy(true);
    try {
      const result = await importIntoDatabase(props.ws, props.open, file.table, columns);
      const parts = [result.rows.length === 1 ? "Imported 1 row." : `Imported ${result.rows.length} rows.`];
      if (result.created.length) parts.push(result.created.length === 1 ? "Added 1 field." : `Added ${result.created.length} fields.`);
      if (result.skipped.length) parts.push(`Left out ${result.skipped.join(", ")}: the app works those out.`);
      toast.success(parts.join(" "));
      close();
    } catch (e) {
      toast.error(`Could not import ${file.name}: ${(e as Error).message}`);
    } finally {
      setBusy(false);
    }
  };

  return (
    <Dialog open={props.file !== null} onOpenChange={(o) => !o && !busy() && close()}>
      <DialogContent class="dt-csv-import">
        <DialogHeader>
          <DialogTitle>Import {props.file?.name}</DialogTitle>
          <DialogDescription>
            Choose the field for each column. Numbers and dates that do not read are kept as text, and names of people or linked rows
            that match nobody are left out.
          </DialogDescription>
        </DialogHeader>
        <Show when={props.file} keyed>
          {(file) => (
            <ColumnMapper
              rows={file.table}
              fields={fields()}
              defaultMapping={initial()}
              onChange={(m, v) => {
                setMapping(m);
                setCheck(v);
              }}
            />
          )}
        </Show>
        <DialogFooter>
          <Show when={(check()?.duplicates.length ?? 0) > 0}>
            <span class="dt-muted dt-small">Two columns go to one field. Choose another field for one of them.</span>
          </Show>
          <Button variant="ghost" onClick={close} disabled={busy()}>
            Cancel
          </Button>
          <Button onClick={() => void run()} disabled={busy() || mapped() === 0 || (check()?.duplicates.length ?? 0) > 0}>
            {busy() ? "Importing…" : rowCount() === 1 ? "Import 1 row" : `Import ${rowCount()} rows`}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
