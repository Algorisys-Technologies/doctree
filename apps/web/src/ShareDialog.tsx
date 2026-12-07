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
} from "@algorisys/zen-ui-solid";
import { ApiError, type Session } from "./api";

/** Workspace members, and (for owners) adding people who have an account. */
export function ShareDialog(props: { session: Session; workspaceId: string; open: boolean; onOpenChange(open: boolean): void }) {
  const [members, { refetch }] = createResource(
    () => (props.open ? props.workspaceId : null),
    (id) => props.session.members(id),
  );
  const [email, setEmail] = createSignal("");
  const [error, setError] = createSignal("");
  const [busy, setBusy] = createSignal(false);
  const isOwner = () => props.session.workspaces.find((w) => w.id === props.workspaceId)?.role === "owner";

  const add = async (e: SubmitEvent) => {
    e.preventDefault();
    setBusy(true);
    setError("");
    try {
      await props.session.addMember(props.workspaceId, email().trim());
      setEmail("");
      await refetch();
    } catch (err) {
      setError(err instanceof ApiError ? err.message : "Could not reach the server.");
    } finally {
      setBusy(false);
    }
  };

  return (
    <Dialog open={props.open} onOpenChange={props.onOpenChange}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>Share this workspace</DialogTitle>
          <DialogDescription>Members see every page and edit together in real time.</DialogDescription>
        </DialogHeader>
        <Show when={isOwner()}>
          <form class="dt-share-form" onSubmit={add}>
            <div class="dt-field dt-grow">
              <Label for="dt-share-email">Email of someone with a Doctree account</Label>
              <Input id="dt-share-email" type="email" required value={email()} onInput={(e) => setEmail(e.currentTarget.value)} />
            </div>
            <Button type="submit" loading={busy()}>
              Add
            </Button>
          </form>
        </Show>
        <Show when={error()}>
          <Alert color="error" variant="soft">
            <AlertDescription>{error()}</AlertDescription>
          </Alert>
        </Show>
        <ul class="dt-members" aria-label="Members">
          <For each={members() ?? []}>
            {(m) => (
              <li>
                <span class="dt-member-name">{m.name || m.email}</span>
                <span class="dt-muted">{m.email}</span>
                <span class="dt-role">{m.role}</span>
              </li>
            )}
          </For>
        </ul>
      </DialogContent>
    </Dialog>
  );
}
