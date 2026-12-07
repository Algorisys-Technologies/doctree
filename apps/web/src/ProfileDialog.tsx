import { Show, createSignal } from "solid-js";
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

/** Your name (shown to collaborators) and your password. */
export function ProfileDialog(props: { session: Session; open: boolean; onOpenChange(open: boolean): void; onRenamed(): void }) {
  const [name, setName] = createSignal(props.session.user.name);
  const [current, setCurrent] = createSignal("");
  const [next, setNext] = createSignal("");
  const [message, setMessage] = createSignal<{ ok: boolean; text: string } | null>(null);
  const [busy, setBusy] = createSignal<"name" | "password" | null>(null);
  const [hasPassword, setHasPassword] = createSignal(props.session.hasPassword);

  const run = async (what: "name" | "password", job: () => Promise<string>) => {
    setBusy(what);
    setMessage(null);
    try {
      setMessage({ ok: true, text: await job() });
    } catch (err) {
      setMessage({ ok: false, text: err instanceof ApiError ? err.message : "Could not reach the server." });
    } finally {
      setBusy(null);
    }
  };

  return (
    <Dialog open={props.open} onOpenChange={props.onOpenChange}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>Your profile</DialogTitle>
          <DialogDescription>{props.session.user.email}</DialogDescription>
        </DialogHeader>
        <form
          class="dt-share-form"
          onSubmit={(e) => {
            e.preventDefault();
            void run("name", async () => {
              await props.session.rename(name());
              props.onRenamed();
              return "Your name is saved.";
            });
          }}
        >
          <div class="dt-field dt-grow">
            <Label for="dt-profile-name">Name, as others see it</Label>
            <Input id="dt-profile-name" required maxLength={100} value={name()} onInput={(e) => setName(e.currentTarget.value)} />
          </div>
          <Button type="submit" loading={busy() === "name"}>
            Save
          </Button>
        </form>

        <h3 class="dt-subheading">{hasPassword() ? "Change password" : "Set a password"}</h3>
        <Show when={!hasPassword()}>
          <p class="dt-muted dt-small">You sign in with emailed links. A password lets you sign in without one.</p>
        </Show>
        <form
          class="dt-auth-form"
          onSubmit={(e) => {
            e.preventDefault();
            void run("password", async () => {
              await props.session.changePassword(hasPassword() ? current() : null, next());
              setHasPassword(true);
              setCurrent("");
              setNext("");
              return "Password saved. You were signed out everywhere else.";
            });
          }}
        >
          <Show when={hasPassword()}>
            <div class="dt-field">
              <Label for="dt-profile-current">Current password</Label>
              <Input
                id="dt-profile-current"
                type="password"
                required
                autocomplete="current-password"
                value={current()}
                onInput={(e) => setCurrent(e.currentTarget.value)}
              />
            </div>
          </Show>
          <div class="dt-field">
            <Label for="dt-profile-new">New password</Label>
            <Input
              id="dt-profile-new"
              type="password"
              required
              minLength={8}
              autocomplete="new-password"
              value={next()}
              onInput={(e) => setNext(e.currentTarget.value)}
            />
          </div>
          <Button type="submit" variant="outline" loading={busy() === "password"}>
            Save password
          </Button>
        </form>
        <Show when={message()}>
          {(m) => (
            <Alert color={m().ok ? "success" : "error"} variant="soft">
              <AlertDescription>{m().text}</AlertDescription>
            </Alert>
          )}
        </Show>
      </DialogContent>
    </Dialog>
  );
}
