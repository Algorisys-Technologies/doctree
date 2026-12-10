import { Match, Show, Switch, createResource, createSignal, onCleanup } from "solid-js";
import { Button, SidebarProvider, Toaster } from "@algorisys/zen-ui-solid";
import { ApiError, Session, defaultServer } from "./api";
import { AppStatusBar } from "./AppStatusBar";
import { AuthScreen } from "./AuthScreen";
import { PageView } from "./PageView";
import { DatabasePage } from "./database/DatabasePage";
import { linkedWorkspace, route, withoutWorkspace } from "./route";
import { Sidebar } from "./Sidebar";
import { MobileBar } from "./MobileBar";
import { AiPanel } from "./ai/assist";
import { AskPanel, canAsk, useAskShortcut } from "./ai/AskPanel";
import { InboxPanel } from "./comments/Inbox";
import { QuickFind, findOpen, openQuickFind, setFindOpen, useQuickFindShortcut } from "./QuickFind";
import { createStore } from "./storage";
import { TrashView } from "./TrashView";
import { useFolderVersion } from "./reactive";
import { openCloudWorkspace, openLocalWorkspace, type Workspace } from "./workspace";

type Mode =
  | { kind: "auth"; reason?: string }
  | { kind: "local" }
  | { kind: "cloud"; session: Session }
  | { kind: "link"; link: { kind: "link" | "invite"; token: string } };

const MODE_KEY = "doctree.mode";

function initialMode(): Mode {
  const link = takeEmailLink();
  if (link) return { kind: "link", link };
  const session = Session.restore();
  if (session) return { kind: "cloud", session };
  if (localStorage.getItem(MODE_KEY) === "local") return { kind: "local" };
  return { kind: "auth" };
}

const store = createStore();

/** A link from an email (`#/auth/link/<token>` or `#/invite/<token>`), taken out of the address bar. */
function takeEmailLink(): { kind: "link" | "invite"; token: string } | null {
  const m = /^#\/(auth\/link|invite)\/([0-9a-f]{64})$/.exec(location.hash);
  if (!m) return null;
  // Keep the token out of history, bookmarks and screenshots.
  history.replaceState(null, "", location.pathname + location.search);
  return { kind: m[1] === "invite" ? "invite" : "link", token: m[2]! };
}

/** Follow an email link: it signs in (as its address) and replaces any session we had. */
async function followEmailLink(link: { kind: "link" | "invite"; token: string }): Promise<Session> {
  const previous = Session.restore();
  const server = previous?.server ?? defaultServer();
  const session = link.kind === "invite" ? await Session.acceptInvite(server, link.token) : await Session.followLink(server, link.token);
  if (previous && previous.user.id !== session.user.id) await previous.signOut().catch(() => {});
  return session;
}

async function open(mode: Mode): Promise<Workspace | null> {
  if (mode.kind === "local") return openLocalWorkspace(store);
  if (mode.kind !== "cloud") return null;
  const { session } = mode;
  try {
    await session.refreshMe();
  } catch (err) {
    if (err instanceof ApiError && err.status === 401) throw err;
    // Offline: carry on with the workspaces we saw last time.
  }
  // A link into another workspace (from an email) opens that one.
  const linked = linkedWorkspace();
  if (linked) {
    if (session.workspaces.some((w) => w.id === linked)) session.select(linked);
    location.replace(withoutWorkspace());
  }
  const ws = session.current;
  if (!ws) throw new Error("This account has no workspace yet. Connect to the server once to download it.");
  return openCloudWorkspace(store, session, ws.id);
}

export function App() {
  const [mode, setMode] = createSignal<Mode>(initialMode());
  const [ws] = createResource(mode, async (m) => {
    if (m.kind === "link") {
      try {
        const session = await followEmailLink(m.link);
        // Session.signOut on the previous account cleared storage; save this one.
        await session.refreshMe();
        switchTo({ kind: "cloud", session });
        // A shared page's link opens that page.
        if (session.openPage) location.hash = `#/p/${session.openPage}`;
      } catch (err) {
        switchTo({ kind: "auth", reason: err instanceof ApiError ? err.message : "Could not reach the server to follow the link." });
      }
      return null;
    }
    try {
      return await open(m);
    } catch (err) {
      if (err instanceof ApiError && err.status === 401) {
        setMode({ kind: "auth", reason: "Your session ended. Sign in again." });
        return null;
      }
      throw err;
    }
  });
  let current: Workspace | null = null;
  const closeCurrent = () => {
    void current?.close();
    current = null;
  };
  onCleanup(closeCurrent);

  const switchTo = (next: Mode) => {
    closeCurrent();
    if (next.kind === "local") localStorage.setItem(MODE_KEY, "local");
    else localStorage.removeItem(MODE_KEY);
    location.hash = "";
    setMode(next);
  };

  // An email link pasted into (or opened in) a tab that is already running.
  const onHash = () => {
    const link = takeEmailLink();
    if (link) return switchTo({ kind: "link", link });
    const linked = linkedWorkspace();
    if (!linked) return;
    const session = current?.session;
    if (session && linked !== current!.id && session.workspaces.some((w) => w.id === linked)) {
      // Open that workspace, keeping the link: `open` follows it.
      closeCurrent();
      setMode({ kind: "cloud", session });
    } else location.replace(withoutWorkspace());
  };
  window.addEventListener("hashchange", onHash);
  onCleanup(() => window.removeEventListener("hashchange", onHash));

  useQuickFindShortcut(openQuickFind);
  useAskShortcut(() => (ws.state === "ready" ? (ws() ?? undefined) : undefined));

  const signOut = async (session: Session) => {
    await session.signOut();
    switchTo({ kind: "auth" });
  };

  return (
    <>
      <Toaster />
      <Switch>
        <Match when={mode().kind === "auth"}>
          <AuthScreen
            reason={(mode() as { reason?: string }).reason}
            onSession={(session) => switchTo({ kind: "cloud", session })}
            onLocal={() => switchTo({ kind: "local" })}
          />
        </Match>
        <Match when={ws.error as unknown}>
          <div class="dt-empty">
            <p>Could not open the workspace: {String((ws.error as Error)?.message ?? ws.error)}</p>
            <Button variant="outline" onClick={() => switchTo(mode())}>
              Try again
            </Button>
          </div>
        </Match>
        <Match when={ws()?.status() === "forbidden" && ws()} keyed>
          {(w) => (
            // Taken out of the workspace (or left it on another device): its
            // pages stay stored on this device, but are not shown any more.
            <div class="dt-empty dt-no-access">
              <h2>You are no longer in {w.name}</h2>
              <p>Someone took you out of this workspace, or you left it. To come back, ask its owner or an admin to invite you again.</p>
              <div class="dt-no-access-actions">
                <Button
                  onClick={async () => {
                    const session = w.session;
                    if (!session) return;
                    await session.refreshMe().catch(() => {});
                    const next = session.workspaces.find((o) => o.id !== w.id);
                    if (next) {
                      session.select(next.id);
                      switchTo({ kind: "cloud", session });
                    } else void signOut(session);
                  }}
                >
                  Open another workspace
                </Button>
                <Button variant="outline" onClick={() => w.session && void signOut(w.session)}>
                  Sign out
                </Button>
              </div>
            </div>
          )}
        </Match>
        <Match when={ws()} keyed>
          {(w) => {
            current = w;
            return (
              <SidebarProvider overlay={{ below: 720 }}>
                <div class="dt-frame">
                  <div class="dt-shell">
                    <Sidebar
                      ws={w}
                      onSignIn={() => switchTo({ kind: "auth" })}
                      onSignOut={() => w.session && void signOut(w.session)}
                      onSwitch={(id) => {
                        if (!w.session) return;
                        w.session.select(id);
                        switchTo({ kind: "cloud", session: w.session });
                      }}
                    />
                    <main class="dt-main">
                      <MobileBar ws={w} onFind={openQuickFind} />
                      <QuickFind ws={w} open={findOpen()} onOpenChange={setFindOpen} />
                      <AiPanel />
                      <Show when={canAsk(w)}>
                        <AskPanel ws={w} />
                      </Show>
                      <Show when={w.session}>
                        <InboxPanel ws={w} />
                      </Show>
                      <Show when={w.status() === "unauthorized"}>
                        <div class="dt-banner">
                          Your session ended, so changes are saved on this device only.
                          <Button size="sm" variant="outline" onClick={() => switchTo({ kind: "auth", reason: "Sign in again to sync." })}>
                            Sign in
                          </Button>
                        </div>
                      </Show>
                      <Switch fallback={<p class="dt-empty">Pick a page in the sidebar, or add one with +.</p>}>
                        <Match
                          when={(() => {
                            const r = route();
                            return r.name === "page" ? r.id : null;
                          })()}
                          keyed
                        >
                          {(id) => <PageRoute ws={w} id={id} />}
                        </Match>
                        <Match when={route().name === "trash"}>
                          <TrashView ws={w} />
                        </Match>
                      </Switch>
                    </main>
                  </div>
                  <AppStatusBar />
                </div>
              </SidebarProvider>
            );
          }}
        </Match>
        <Match when={true}>
          <p class="dt-empty">
            {mode().kind === "link" ? "Signing you in…" : mode().kind === "cloud" ? "Opening your workspace…" : "Opening…"}
          </p>
        </Match>
      </Switch>
    </>
  );
}

/**
 * A page, once it is in the tree and the server lets us open it: its doc is
 * not opened (or synced) before, and a page we lost is closed, not left empty.
 */
function PageRoute(props: { ws: Workspace; id: string }) {
  const version = useFolderVersion(props.ws.folder);
  const kind = () => (version(), props.ws.folder.meta(props.id)?.kind);
  const open = () => kind() !== undefined && !props.ws.closed(props.id);
  return (
    <Show
      when={open()}
      fallback={
        <p class="dt-empty">{props.ws.role === "guest" ? "This page is not shared with you." : "This page does not exist, or you cannot open it."}</p>
      }
    >
      <Show when={kind() === "database"} fallback={<PageView ws={props.ws} pageId={props.id} />}>
        <DatabasePage ws={props.ws} pageId={props.id} />
      </Show>
    </Show>
  );
}
