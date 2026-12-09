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

/** Workspace members and invitations. Owners invite anyone by email. */
export function ShareDialog(props: { session: Session; workspaceId: string; open: boolean; onOpenChange(open: boolean): void }) {
  const [members, { refetch }] = createResource(
    () => (props.open ? props.workspaceId : null),
    (id) => props.session.members(id),
  );
  const [invites, { refetch: refetchInvites }] = createResource(
    () => (props.open ? props.workspaceId : null),
    (id) => props.session.invites(id),
  );
  const [email, setEmail] = createSignal("");
  const [sent, setSent] = createSignal("");
  const [error, setError] = createSignal("");
  const [busy, setBusy] = createSignal(false);
  const isOwner = () => props.session.workspaces.find((w) => w.id === props.workspaceId)?.role === "owner";

  const add = async (e: SubmitEvent) => {
    e.preventDefault();
    setBusy(true);
    setError("");
    try {
      await props.session.invite(props.workspaceId, email().trim());
      setSent(email().trim());
      setEmail("");
      await Promise.all([refetch(), refetchInvites()]);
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
          <DialogDescription>Members see every page and edit together in real time. Invite anyone by email.</DialogDescription>
        </DialogHeader>
        <Show when={isOwner()}>
          <form class="dt-share-form" onSubmit={add}>
            <div class="dt-field dt-grow">
              <Label for="dt-share-email">Email address</Label>
              <Input id="dt-share-email" type="email" required value={email()} onInput={(e) => setEmail(e.currentTarget.value)} />
            </div>
            <Button type="submit" loading={busy()}>
              Invite
            </Button>
          </form>
        </Show>
        <Show when={sent() && !error()}>
          <Alert color="success" variant="soft">
            <AlertDescription>Invitation sent to {sent()}.</AlertDescription>
          </Alert>
        </Show>
        <Show when={error()}>
          <Alert color="error" variant="soft">
            <AlertDescription>{error()}</AlertDescription>
          </Alert>
        </Show>
        <ul class="dt-members" aria-label="Members">
          <For each={(members() ?? []).filter((m) => !m.bot)}>
            {(m) => (
              <li>
                <span class="dt-member-name">{m.name || m.email}</span>
                <span class="dt-muted">{m.email}</span>
                <span class="dt-role">{m.role}</span>
              </li>
            )}
          </For>
        </ul>
        <Show when={(invites() ?? []).length > 0}>
          <h3 class="dt-subheading">Invited</h3>
          <ul class="dt-members" aria-label="Invitations">
            <For each={invites() ?? []}>
              {(inv) => (
                <li>
                  <span class="dt-member-name">{inv.email}</span>
                  <span class="dt-muted">until {new Date(inv.expires_at).toLocaleDateString()}</span>
                  <Show when={isOwner()}>
                    <button
                      type="button"
                      class="dt-link dt-role"
                      onClick={async () => {
                        await props.session.revokeInvite(props.workspaceId, inv.email).catch(() => {});
                        await refetchInvites();
                      }}
                    >
                      Cancel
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
