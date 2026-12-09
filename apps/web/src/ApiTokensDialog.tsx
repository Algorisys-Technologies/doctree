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
  Input,
  Label,
  NativeSelect,
} from "@algorisys/zen-ui-solid";
import { ApiError, isAdminRole, type Session } from "./api";

/**
 * API tokens let other apps read and write this workspace through the API
 * (`/api/v1`, described at `/api/v1/openapi.json`). A personal token acts as
 * you; a bot (owners only) is a member of its own, named in what it changes.
 * The secret is shown once.
 */
export function ApiTokensDialog(props: { session: Session; workspaceId: string; open: boolean; onOpenChange(open: boolean): void }) {
  const [tokens, { refetch }] = createResource(
    () => (props.open ? props.workspaceId : null),
    (id) => props.session.apiTokens(id),
  );
  const isOwner = () => isAdminRole(props.session.workspaces.find((w) => w.id === props.workspaceId)?.role);
  const [name, setName] = createSignal("");
  const [kind, setKind] = createSignal<"personal" | "bot">("personal");
  const [access, setAccess] = createSignal<"read" | "write">("write");
  const [secret, setSecret] = createSignal("");
  const [copied, setCopied] = createSignal(false);
  const [error, setError] = createSignal("");
  const [busy, setBusy] = createSignal(false);
  const fail = (err: unknown) => setError(err instanceof ApiError ? err.message : "Could not reach the server.");

  const create = async (e: SubmitEvent) => {
    e.preventDefault();
    setBusy(true);
    setError("");
    setSecret("");
    setCopied(false);
    try {
      const made = await props.session.createApiToken(props.workspaceId, { name: name().trim(), kind: kind(), access: access() });
      setSecret(made.token);
      setName("");
      await refetch();
    } catch (err) {
      fail(err);
    } finally {
      setBusy(false);
    }
  };
  const remove = async (id: string) => {
    setError("");
    try {
      await props.session.deleteApiToken(props.workspaceId, id);
      await refetch();
    } catch (err) {
      fail(err);
    }
  };
  const copy = async () => {
    await navigator.clipboard.writeText(secret()).then(
      () => setCopied(true),
      () => {},
    );
  };
  const when = (iso: string) => new Date(iso).toLocaleDateString();

  return (
    <Dialog
      open={props.open}
      onOpenChange={(open) => {
        if (!open) setSecret("");
        props.onOpenChange(open);
      }}
    >
      <DialogContent>
        <DialogHeader>
          <DialogTitle>API tokens</DialogTitle>
          <DialogDescription>
            Other apps use a token to read and write this workspace. A personal token acts as you. A bot is a member of its own.{" "}
            <a href={`${props.session.server}/api/v1/openapi.json`} target="_blank" rel="noreferrer">
              API description
            </a>
          </DialogDescription>
        </DialogHeader>
        <form class="dt-token-form" onSubmit={create}>
          <div class="dt-field dt-grow">
            <Label for="dt-token-name">Name</Label>
            <Input id="dt-token-name" required maxLength={100} placeholder="What uses it" value={name()} onInput={(e) => setName(e.currentTarget.value)} />
          </div>
          <div class="dt-field">
            <Label for="dt-token-kind">Acts as</Label>
            <NativeSelect id="dt-token-kind" value={kind()} onChange={(e) => setKind(e.currentTarget.value as "personal" | "bot")}>
              <option value="personal">You</option>
              <Show when={isOwner()}>
                <option value="bot">A bot</option>
              </Show>
            </NativeSelect>
          </div>
          <div class="dt-field">
            <Label for="dt-token-access">Access</Label>
            <NativeSelect id="dt-token-access" value={access()} onChange={(e) => setAccess(e.currentTarget.value as "read" | "write")}>
              <option value="write">Read and write</option>
              <option value="read">Read only</option>
            </NativeSelect>
          </div>
          <Button type="submit" loading={busy()}>
            Create
          </Button>
        </form>
        <Show when={secret()}>
          <Alert color="success" variant="soft">
            <AlertDescription>
              Copy the token now. It is not shown again.
              <div class="dt-token-secret">
                <code aria-label="New token">{secret()}</code>
                <Button size="sm" variant="outline" onClick={copy}>
                  {copied() ? "Copied" : "Copy"}
                </Button>
              </div>
            </AlertDescription>
          </Alert>
        </Show>
        <Show when={error()}>
          <Alert color="error" variant="soft">
            <AlertDescription>{error()}</AlertDescription>
          </Alert>
        </Show>
        <Show when={(tokens() ?? []).length > 0} fallback={<p class="dt-muted">No tokens yet.</p>}>
          <ul class="dt-members" aria-label="API tokens">
            <For each={tokens() ?? []}>
              {(t) => (
                <li>
                  <span class="dt-member-name">{t.name}</span>
                  <span class="dt-muted">
                    {t.kind === "bot" ? "Bot" : "You"} · {t.can_write ? "read and write" : "read only"} · made {when(t.created_at)}
                    {t.last_used_at ? ` · used ${when(t.last_used_at)}` : " · never used"}
                  </span>
                  <Show when={t.kind !== "bot" || isOwner()}>
                    <button type="button" class="dt-link dt-role" aria-label={`Delete ${t.name}`} onClick={() => void remove(t.id)}>
                      Delete
                    </button>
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
