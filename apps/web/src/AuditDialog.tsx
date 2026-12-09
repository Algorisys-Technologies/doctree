import { For, Show, createResource, createSignal } from "solid-js";
import {
  Alert,
  AlertDescription,
  Button,
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
  Label,
  NativeSelect,
} from "@algorisys/zen-ui-solid";
import { ApiError } from "./api";
import { actorName, auditFilters, describeAudit, type AuditEvent } from "./audit";
import type { Workspace } from "./workspace";

/**
 * The workspace's audit log (owners only): who invited, shared, published,
 * made tokens, changed privacy, deleted for good, backed up. Newest first,
 * 50 at a time.
 */
export function AuditDialog(props: { ws: Workspace; open: boolean; onOpenChange(open: boolean): void }) {
  const [filter, setFilter] = createSignal("");
  const [older, setOlder] = createSignal<AuditEvent[]>([]);
  const [next, setNext] = createSignal<number | null>(null);
  const [error, setError] = createSignal("");
  const [busy, setBusy] = createSignal(false);
  const fail = (err: unknown) => setError(err instanceof ApiError ? err.message : "Could not reach the server.");

  const [first] = createResource(
    () => (props.open && props.ws.session ? { action: filter() } : null),
    async ({ action }) => {
      setError("");
      setOlder([]);
      try {
        const page = await props.ws.session!.auditLog(props.ws.id, { action });
        setNext(page.next_before);
        return page.events;
      } catch (err) {
        fail(err);
        return [];
      }
    },
  );
  const more = async () => {
    const before = next();
    if (before === null || !props.ws.session) return;
    setBusy(true);
    try {
      const page = await props.ws.session.auditLog(props.ws.id, { action: filter(), before });
      setOlder([...older(), ...page.events]);
      setNext(page.next_before);
    } catch (err) {
      fail(err);
    } finally {
      setBusy(false);
    }
  };
  const events = () => [...(first() ?? []), ...older()];
  const pageName = (id: string) => props.ws.folder.meta(id)?.name || undefined;
  const when = (iso: string) => new Date(iso).toLocaleString(undefined, { dateStyle: "medium", timeStyle: "short" });

  return (
    <Dialog open={props.open} onOpenChange={props.onOpenChange}>
      <DialogContent class="dt-audit">
        <DialogHeader>
          <DialogTitle>Audit log</DialogTitle>
          <DialogDescription>
            Who invited, shared, published, made API tokens and backups in this workspace. Edits to pages are in each page's
            version history.
          </DialogDescription>
        </DialogHeader>
        <div class="dt-field">
          <Label for="dt-audit-filter">Show</Label>
          <NativeSelect id="dt-audit-filter" value={filter()} onChange={(e) => setFilter(e.currentTarget.value)}>
            <For each={auditFilters}>{([value, label]) => <option value={value}>{label}</option>}</For>
          </NativeSelect>
        </div>
        <Show when={error()}>
          <Alert color="error" variant="soft">
            <AlertDescription>{error()}</AlertDescription>
          </Alert>
        </Show>
        <Show when={!first.loading} fallback={<p class="dt-muted">Loading…</p>}>
          <Show when={events().length} fallback={<p class="dt-muted">Nothing yet.</p>}>
            <ol class="dt-audit-list" aria-label="Audit log">
              <For each={events()}>
                {(e) => (
                  <li>
                    <time datetime={e.at}>{when(e.at)}</time>
                    <span>
                      <strong title={e.actor?.email}>{actorName(e)}</strong> {describeAudit(e, pageName)}
                    </span>
                  </li>
                )}
              </For>
            </ol>
          </Show>
          <Show when={next() !== null}>
            <Button variant="outline" size="sm" disabled={busy()} onClick={() => void more()}>
              {busy() ? "Loading…" : "Older"}
            </Button>
          </Show>
        </Show>
      </DialogContent>
    </Dialog>
  );
}
