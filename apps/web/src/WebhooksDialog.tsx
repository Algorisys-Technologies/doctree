import { For, Show, createResource, createSignal } from "solid-js";
import {
  Alert,
  AlertDescription,
  Button,
  Checkbox,
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
  Input,
  Label,
  Switch,
} from "@algorisys/zen-ui-solid";
import { ApiError, type Session } from "./api";
import { describeEvents, webhookGroups, type Delivery } from "./webhooks";

/**
 * A workspace's webhooks (owners only): add one with the events it takes,
 * see its secret once, turn it off or on, send a test, see its deliveries.
 */
export function WebhooksDialog(props: { session: Session; workspaceId: string; open: boolean; onOpenChange(open: boolean): void }) {
  const [hooks, { refetch }] = createResource(
    () => (props.open ? props.workspaceId : null),
    (id) => props.session.webhooks(id),
  );
  const [url, setUrl] = createSignal("");
  const [groups, setGroups] = createSignal<string[]>([]);
  const [secret, setSecret] = createSignal("");
  const [error, setError] = createSignal("");
  const [busy, setBusy] = createSignal(false);
  const [open, setOpen] = createSignal<string | null>(null);
  const [deliveries, setDeliveries] = createSignal<Delivery[]>([]);
  const fail = (err: unknown) => setError(err instanceof ApiError ? err.message : "Could not reach the server.");
  const act = async (fn: () => Promise<unknown>) => {
    setError("");
    try {
      await fn();
      await refetch();
    } catch (err) {
      fail(err);
    }
  };

  const add = async (e: SubmitEvent) => {
    e.preventDefault();
    setBusy(true);
    setSecret("");
    await act(async () => {
      const made = await props.session.createWebhook(props.workspaceId, { url: url().trim(), events: groups() });
      setSecret(made.secret);
      setUrl("");
      setGroups([]);
    });
    setBusy(false);
  };
  const showDeliveries = async (id: string) => {
    if (open() === id) return setOpen(null);
    setOpen(id);
    setDeliveries([]);
    try {
      setDeliveries(await props.session.webhookDeliveries(props.workspaceId, id));
    } catch (err) {
      fail(err);
    }
  };
  const test = async (id: string) => {
    await act(() => props.session.testWebhook(props.workspaceId, id));
    setOpen(id);
    // The worker sends it in a moment.
    setTimeout(() => void props.session.webhookDeliveries(props.workspaceId, id).then(setDeliveries, fail), 1500);
  };
  const when = (iso: string) => new Date(iso).toLocaleString(undefined, { dateStyle: "medium", timeStyle: "medium" });
  const toggle = (group: string, on: boolean) => setGroups(on ? [...groups(), group] : groups().filter((g) => g !== group));

  return (
    <Dialog
      open={props.open}
      onOpenChange={(o) => {
        if (!o) setSecret("");
        props.onOpenChange(o);
      }}
    >
      <DialogContent class="dt-webhooks">
        <DialogHeader>
          <DialogTitle>Webhooks</DialogTitle>
          <DialogDescription>
            Doctree sends this workspace's events to these URLs as signed JSON. Edits to private pages are not sent.{" "}
            <a href={`${props.session.server}/api/v1/openapi.json`} target="_blank" rel="noreferrer">
              API description
            </a>
          </DialogDescription>
        </DialogHeader>
        <form class="dt-webhook-form" onSubmit={add}>
          <div class="dt-field">
            <Label for="dt-webhook-url">URL</Label>
            <Input
              id="dt-webhook-url"
              type="url"
              required
              placeholder="https://example.com/doctree-events"
              value={url()}
              onInput={(e) => setUrl(e.currentTarget.value)}
            />
          </div>
          <fieldset class="dt-webhook-groups">
            <legend>Events (none ticked: every event)</legend>
            <For each={webhookGroups}>
              {([group, label]) => (
                <Checkbox size="sm" checked={groups().includes(group)} onChange={(on) => toggle(group, on)} label={label} />
              )}
            </For>
          </fieldset>
          <Button type="submit" disabled={busy()}>
            Add webhook
          </Button>
        </form>
        <Show when={secret()}>
          <Alert color="success" variant="soft">
            <AlertDescription>
              Its signing secret, shown this once: <code class="dt-secret">{secret()}</code>. Each request has a{" "}
              <code>Doctree-Signature: t=…,v1=…</code> header: the HMAC-SHA256 of <code>t.body</code> with this secret.
            </AlertDescription>
          </Alert>
        </Show>
        <Show when={error()}>
          <Alert color="error" variant="soft">
            <AlertDescription>{error()}</AlertDescription>
          </Alert>
        </Show>
        <Show when={hooks()?.length} fallback={<p class="dt-muted">No webhooks yet.</p>}>
          <ul class="dt-webhook-list" aria-label="Webhooks">
            <For each={hooks()}>
              {(h) => (
                <li>
                  <div class="dt-webhook-head">
                    <div class="dt-webhook-what">
                      <span class="dt-webhook-url">{h.url}</span>
                      <span class="dt-muted">
                        {describeEvents(h.events)}
                        <Show when={h.failures}> · {h.failures} failed in a row</Show>
                      </span>
                    </div>
                    <Switch
                      size="sm"
                      checked={h.active}
                      aria-label={`Send to ${h.url}`}
                      onChange={(on) => void act(() => props.session.updateWebhook(props.workspaceId, h.id, { active: on }))}
                    />
                  </div>
                  <div class="dt-webhook-actions">
                    <Button size="sm" variant="outline" onClick={() => void test(h.id)}>
                      Send a test
                    </Button>
                    <Button size="sm" variant="ghost" onClick={() => void showDeliveries(h.id)}>
                      {open() === h.id ? "Hide deliveries" : "Deliveries"}
                    </Button>
                    <Button size="sm" variant="ghost" onClick={() => void act(() => props.session.deleteWebhook(props.workspaceId, h.id))}>
                      Delete
                    </Button>
                  </div>
                  <Show when={open() === h.id}>
                    <Show when={deliveries().length} fallback={<p class="dt-muted">Nothing sent yet.</p>}>
                      <ol class="dt-deliveries" aria-label="Deliveries">
                        <For each={deliveries()}>
                          {(d) => (
                            <li data-state={d.state}>
                              <time datetime={d.created_at}>{when(d.created_at)}</time>
                              <span>{d.event}</span>
                              <span class="dt-delivery-state">
                                {d.state}
                                {d.status ? ` (${d.status})` : ""}
                                {d.error && d.state !== "delivered" ? `: ${d.error}` : ""}
                              </span>
                            </li>
                          )}
                        </For>
                      </ol>
                    </Show>
                  </Show>
                </li>
              )}
            </For>
          </ul>
        </Show>
      </DialogContent>
    </Dialog>
  );
}
