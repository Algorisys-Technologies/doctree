import { For, Show, createSignal } from "solid-js";
import {
  Alert,
  AlertDescription,
  Button,
  Checkbox,
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@algorisys/zen-ui-solid";
import { ApiError, type Restored, type Session } from "./api";
import { restoredSummary } from "./backup";

/**
 * After a restore: what came back, and the people who were in the workspace.
 * Nobody is made a member by a restore; members are invited again (they
 * agree by accepting), guests by sharing pages with them again.
 */
export function RestoredDialog(props: { session: Session; restored: Restored | null; onClose(): void }) {
  const members = () => props.restored?.former_members.filter((p) => p.role === "member") ?? [];
  const guests = () => props.restored?.former_members.filter((p) => p.role === "guest") ?? [];
  const [skip, setSkip] = createSignal<string[]>([]);
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal("");
  const chosen = () => members().filter((p) => !skip().includes(p.email));
  const toggle = (email: string, on: boolean) => setSkip((s) => (on ? s.filter((e) => e !== email) : [...s, email]));

  const invite = async () => {
    const r = props.restored;
    if (!r) return;
    setBusy(true);
    setError("");
    const failed: string[] = [];
    for (const p of chosen()) {
      try {
        await props.session.invite(r.workspace_id, p.email);
      } catch (e) {
        failed.push(`${p.email} (${e instanceof ApiError ? e.message : "could not reach the server"})`);
      }
    }
    setBusy(false);
    if (failed.length) setError(`Not invited: ${failed.join(", ")}.`);
    else props.onClose();
  };

  return (
    <Dialog open={props.restored !== null} onOpenChange={(open) => !open && props.onClose()}>
      <DialogContent class="dt-restored">
        <DialogHeader>
          <DialogTitle>Restored {props.restored?.name}</DialogTitle>
          <DialogDescription>{props.restored ? restoredSummary(props.restored) : ""}</DialogDescription>
        </DialogHeader>
        <Show when={members().length}>
          <p>
            These people were members. A restore adds nobody: invite them again, and they join when they accept. Their
            comments come back without their name.
          </p>
          <ul class="dt-restored-list" aria-label="Former members">
            <For each={members()}>
              {(p) => (
                <li>
                  <Checkbox
                    size="sm"
                    checked={!skip().includes(p.email)}
                    onChange={(on: boolean) => toggle(p.email, on)}
                    label={p.name && p.name !== p.email ? `${p.name} (${p.email})` : p.email}
                  />
                </li>
              )}
            </For>
          </ul>
        </Show>
        <Show when={guests().length}>
          <p class="dt-muted dt-small">
            Guests: share pages with {guests().map((g) => g.email).join(", ")} again to give them back their pages.
          </p>
        </Show>
        <Show when={error()}>
          <Alert color="error" variant="soft">
            <AlertDescription>{error()}</AlertDescription>
          </Alert>
        </Show>
        <DialogFooter>
          <Button variant="outline" onClick={() => props.onClose()}>
            {members().length ? "Not now" : "Done"}
          </Button>
          <Show when={members().length}>
            <Button disabled={busy() || !chosen().length} onClick={() => void invite()}>
              {busy() ? "Inviting…" : `Invite ${chosen().length === 1 ? "1 person" : `${chosen().length} people`}`}
            </Button>
          </Show>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
