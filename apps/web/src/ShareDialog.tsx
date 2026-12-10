import { For, Show, createResource, createSignal } from "solid-js";
import {
  Alert,
  AlertDialog,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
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
 * permissions too). Owners remove anyone, admins remove members and guests,
 * and anyone but the owner can leave.
 */
export function ShareDialog(props: {
  session: Session;
  workspaceId: string;
  open: boolean;
  onOpenChange(open: boolean): void;
  /** We left the workspace. */
  onLeft(): void;
  /** We handed the workspace over: we are an admin now. */
  onOwnerChanged(): void;
}) {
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
  const me = () => props.session.user.id;
  const mayRemove = (m: Member) =>
    m.role !== "owner" && (m.user_id === me() || isOwner() || (isAdmin() && (m.role === "member" || m.role === "guest")));
  const [removing, setRemoving] = createSignal<Member | null>(null);
  const [removeBusy, setRemoveBusy] = createSignal(false);
  const remove = async () => {
    const m = removing();
    if (!m) return;
    setRemoveBusy(true);
    setError("");
    try {
      await props.session.removeMember(props.workspaceId, m.user_id);
      setRemoving(null);
      if (m.user_id === me()) {
        props.onOpenChange(false);
        props.onLeft();
        return;
      }
      await refetch();
    } catch (err) {
      setRemoving(null);
      setError(err instanceof ApiError ? err.message : "Could not reach the server.");
    } finally {
      setRemoveBusy(false);
    }
  };
  const [handing, setHanding] = createSignal<Member | null>(null);
  const handOver = async () => {
    const m = handing();
    if (!m) return;
    setRemoveBusy(true);
    setError("");
    try {
      await props.session.transferOwner(props.workspaceId, m.user_id);
      setHanding(null);
      props.onOpenChange(false);
      props.onOwnerChanged();
    } catch (err) {
      setHanding(null);
      setError(err instanceof ApiError ? err.message : "Could not reach the server.");
    } finally {
      setRemoveBusy(false);
    }
  };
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
                    onChange={(e) => {
                      const role = e.currentTarget.value;
                      if (role === "owner") {
                        // Nothing changes until it is confirmed.
                        e.currentTarget.value = m.role;
                        setHanding(m);
                      } else void changeRole(m, role as "admin" | "member");
                    }}
                  >
                    <option value="member">Member</option>
                    <option value="admin">Admin</option>
                    <option value="owner">Owner…</option>
                  </NativeSelect>
                </Show>
                <Show when={mayRemove(m)}>
                  <button type="button" class="dt-link dt-member-remove" onClick={() => setRemoving(m)}>
                    {m.user_id === me() ? "Leave" : "Remove"}
                  </button>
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
      <AlertDialog open={removing() !== null} onOpenChange={(open) => !open && setRemoving(null)}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>
              {removing()?.user_id === me() ? "Leave this workspace?" : `Remove ${removing()?.name || removing()?.email}?`}
            </AlertDialogTitle>
            <AlertDialogDescription>
              {removing()?.user_id === me()
                ? "You will no longer open its pages. To come back, someone has to invite you again. Your private pages here are kept for then."
                : "They will no longer open its pages, and they are taken out of its groups and restricted pages. Their pages and comments stay. You can invite them again later."}
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel as={Button} variant="ghost">
              Cancel
            </AlertDialogCancel>
            <Button color="error" loading={removeBusy()} onClick={() => void remove()}>
              {removing()?.user_id === me() ? "Leave" : "Remove"}
            </Button>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
      <AlertDialog open={handing() !== null} onOpenChange={(open) => !open && setHanding(null)}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>Make {handing()?.name || handing()?.email} the owner?</AlertDialogTitle>
            <AlertDialogDescription>
              A workspace has one owner. They will own it, and you will be an admin: you keep managing people, groups and
              permissions, but only they can change roles or hand it on again.
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel as={Button} variant="ghost">
              Cancel
            </AlertDialogCancel>
            <Button color="error" loading={removeBusy()} onClick={() => void handOver()}>
              Make them the owner
            </Button>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </Dialog>
  );
}
