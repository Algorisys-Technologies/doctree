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

/**
 * Share one page (and what is under it) with people outside the workspace.
 * They join as guests and see nothing else.
 */
export function PageShareDialog(props: {
  session: Session;
  workspaceId: string;
  pageId: string;
  pageName: string;
  open: boolean;
  onOpenChange(open: boolean): void;
}) {
  const [access, { refetch }] = createResource(
    () => (props.open ? props.pageId : null),
    (page) => props.session.pageAccess(props.workspaceId, page),
  );
  const [email, setEmail] = createSignal("");
  const [canWrite, setCanWrite] = createSignal(false);
  const [busy, setBusy] = createSignal(false);
  const [message, setMessage] = createSignal<{ ok: boolean; text: string } | null>(null);

  const invite = async (e: Event) => {
    e.preventDefault();
    setBusy(true);
    setMessage(null);
    try {
      const to = email().trim();
      await props.session.inviteToPage(props.workspaceId, props.pageId, to, canWrite());
      setMessage({ ok: true, text: `Invitation sent to ${to}.` });
      setEmail("");
      await refetch();
    } catch (err) {
      setMessage({ ok: false, text: err instanceof ApiError ? err.message : "Could not reach the server." });
    } finally {
      setBusy(false);
    }
  };

  const revoke = async (who: { user?: string; email?: string }) => {
    await props.session.revokePageAccess(props.workspaceId, props.pageId, who).catch(() => {});
    await refetch();
  };

  return (
    <Dialog open={props.open} onOpenChange={props.onOpenChange}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>Share “{props.pageName || "Untitled"}”</DialogTitle>
          <DialogDescription>
            Guests see this page and the pages inside it, nothing else. Workspace members already see every page.
          </DialogDescription>
        </DialogHeader>
        <form class="dt-auth-form" onSubmit={invite}>
          <div class="dt-share-form">
            <div class="dt-field dt-grow">
              <Label for="dt-page-share-email">Email address</Label>
              <Input id="dt-page-share-email" type="email" required value={email()} onInput={(e) => setEmail(e.currentTarget.value)} />
            </div>
            <Button type="submit" loading={busy()}>
              Invite
            </Button>
          </div>
          <label class="dt-check">
            <input type="checkbox" checked={canWrite()} onChange={(e) => setCanWrite(e.currentTarget.checked)} />
            Can edit (otherwise view only)
          </label>
        </form>
        <Show when={message()}>
          {(m) => (
            <Alert color={m().ok ? "success" : "error"} variant="soft">
              <AlertDescription>{m().text}</AlertDescription>
            </Alert>
          )}
        </Show>
        <Show when={(access()?.guests.length ?? 0) > 0}>
          <h3 class="dt-subheading">Guests</h3>
          <ul class="dt-members" aria-label="Guests">
            <For each={access()?.guests ?? []}>
              {(g) => (
                <li>
                  <span class="dt-member-name">{g.name || g.email}</span>
                  <span class="dt-muted">{g.can_write ? "Can edit" : "Can view"}</span>
                  <button type="button" class="dt-link dt-role" onClick={() => revoke({ user: g.user_id })}>
                    Remove
                  </button>
                </li>
              )}
            </For>
          </ul>
        </Show>
        <Show when={(access()?.invites.length ?? 0) > 0}>
          <h3 class="dt-subheading">Invited</h3>
          <ul class="dt-members" aria-label="Page invitations">
            <For each={access()?.invites ?? []}>
              {(inv) => (
                <li>
                  <span class="dt-member-name">{inv.email}</span>
                  <span class="dt-muted">{inv.can_write ? "Can edit" : "Can view"}</span>
                  <button type="button" class="dt-link dt-role" onClick={() => revoke({ email: inv.email })}>
                    Cancel
                  </button>
                </li>
              )}
            </For>
          </ul>
        </Show>
      </DialogContent>
    </Dialog>
  );
}
