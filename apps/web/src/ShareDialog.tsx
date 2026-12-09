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
import { ApiError, isAdminRole, type Member, type Session } from "./api";

const ROLE_NAMES: Record<string, string> = { owner: "Owner", admin: "Admin", member: "Member", guest: "Guest" };

/**
 * Workspace members and invitations. Owners and admins invite anyone by
 * email; the owner makes members admins (they manage people, groups and
 * permissions too).
 */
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
  const myRole = () => props.session.workspaces.find((w) => w.id === props.workspaceId)?.role;
  const isOwner = () => myRole() === "owner";
  const isAdmin = () => isAdminRole(myRole());
  const changeRole = async (m: Member, role: "admin" | "member") => {
    setError("");
    try {
      await props.session.setRole(props.workspaceId, m.user_id, role);
    } catch (err) {
      setError(err instanceof ApiError ? err.message : "Could not reach the server.");
    }
    await refetch();
  };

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
        <Show when={isAdmin()}>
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
                <Show
                  when={isOwner() && (m.role === "member" || m.role === "admin")}
                  fallback={<span class="dt-role">{ROLE_NAMES[m.role] ?? m.role}</span>}
                >
                  <NativeSelect
                    class="dt-role"
                    aria-label={`Role of ${m.name || m.email}`}
                    value={m.role}
                    onChange={(e) => void changeRole(m, e.currentTarget.value as "admin" | "member")}
                  >
                    <option value="member">Member</option>
                    <option value="admin">Admin</option>
                  </NativeSelect>
                </Show>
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
                  <Show when={isAdmin()}>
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
