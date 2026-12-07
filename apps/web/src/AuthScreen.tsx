import { Show, createSignal } from "solid-js";
import {
  Alert,
  AlertDescription,
  Button,
  Card,
  CardContent,
  CardDescription,
  CardHeader,
  CardTitle,
  Input,
  Label,
  Tabs,
  TabsList,
  TabsTrigger,
} from "@algorisys/zen-ui-solid";
import { ApiError, Session, defaultServer } from "./api";

/** Sign in, create an account, or keep working on this device only. */
export function AuthScreen(props: { onSession(s: Session): void; onLocal(): void; reason?: string }) {
  const [mode, setMode] = createSignal<"signin" | "signup">("signin");
  // Sign in by an emailed link instead of a password.
  const [byLink, setByLink] = createSignal(false);
  const [linkSentTo, setLinkSentTo] = createSignal("");
  const [server, setServer] = createSignal(Session.restore()?.server ?? defaultServer());
  const [email, setEmail] = createSignal("");
  const [password, setPassword] = createSignal("");
  const [name, setName] = createSignal("");
  const [error, setError] = createSignal(props.reason ?? "");
  const [busy, setBusy] = createSignal(false);
  const [showServer, setShowServer] = createSignal(server() !== location.origin);

  const submit = async (e: SubmitEvent) => {
    e.preventDefault();
    setBusy(true);
    setError("");
    try {
      const base = server().replace(/\/+$/, "");
      if (byLink()) {
        await Session.requestMagicLink(base, email());
        setLinkSentTo(email().trim());
        return;
      }
      const session =
        mode() === "signin" ? await Session.signIn(base, email(), password()) : await Session.signUp(base, email(), password(), name());
      props.onSession(session);
    } catch (err) {
      setError(err instanceof ApiError ? err.message : `Could not reach the server at ${server()}.`);
    } finally {
      setBusy(false);
    }
  };

  return (
    <div class="dt-auth">
      <Card class="dt-auth-card" variant="outlined" padding="lg">
        <CardHeader>
          <CardTitle>Doctree</CardTitle>
          <CardDescription>Your pages, synced across your devices and shared with your team.</CardDescription>
        </CardHeader>
        <CardContent>
          <Show when={linkSentTo()}>
            <Alert color="success" variant="soft">
              <AlertDescription>
                We sent a sign-in link to {linkSentTo()}. It works once, for 15 minutes. You can close this tab.
              </AlertDescription>
            </Alert>
          </Show>
          <Tabs
            value={mode()}
            onChange={(v) => {
              setMode(v as "signin" | "signup");
              setByLink(false);
            }}
          >
            <TabsList variant="pills">
              <TabsTrigger value="signin">Sign in</TabsTrigger>
              <TabsTrigger value="signup">Create account</TabsTrigger>
            </TabsList>
          </Tabs>
          <form class="dt-auth-form" onSubmit={submit}>
            <Show when={mode() === "signup"}>
              <div class="dt-field">
                <Label for="dt-name">Name</Label>
                <Input id="dt-name" autocomplete="name" value={name()} onInput={(e) => setName(e.currentTarget.value)} />
              </div>
            </Show>
            <div class="dt-field">
              <Label for="dt-email">Email</Label>
              <Input id="dt-email" type="email" required autocomplete="email" value={email()} onInput={(e) => setEmail(e.currentTarget.value)} />
            </div>
            <Show when={!byLink()}>
            <div class="dt-field">
              <Label for="dt-password">Password</Label>
              <Input
                id="dt-password"
                type="password"
                required
                minLength={mode() === "signup" ? 8 : undefined}
                autocomplete={mode() === "signup" ? "new-password" : "current-password"}
                value={password()}
                onInput={(e) => setPassword(e.currentTarget.value)}
              />
            </div>
            </Show>
            <Show when={mode() === "signin"}>
              <button type="button" class="dt-link" onClick={() => setByLink(!byLink())}>
                {byLink() ? "Use a password instead" : "Forgot your password? Email me a sign-in link"}
              </button>
            </Show>
            <Show
              when={showServer()}
              fallback={
                <button type="button" class="dt-link" onClick={() => setShowServer(true)}>
                  Use another server
                </button>
              }
            >
              <div class="dt-field">
                <Label for="dt-server">Server</Label>
                <Input id="dt-server" type="url" required value={server()} onInput={(e) => setServer(e.currentTarget.value)} />
              </div>
            </Show>
            <Show when={error()}>
              <Alert color="error" variant="soft">
                <AlertDescription>{error()}</AlertDescription>
              </Alert>
            </Show>
            <Button type="submit" loading={busy()}>
              {byLink() ? "Email me a link" : mode() === "signin" ? "Sign in" : "Create account"}
            </Button>
          </form>
          <button type="button" class="dt-link dt-auth-local" onClick={props.onLocal}>
            Use Doctree on this device only, without an account
          </button>
        </CardContent>
      </Card>
    </div>
  );
}
