import { For, Show, createResource, createSignal, onCleanup, type Accessor } from "solid-js";
import { Button, Sheet, SheetContent, SheetTitle, toast } from "@algorisys/zen-ui-solid";
import type { InboxEntry } from "../api";
import { go } from "../route";
import type { Workspace } from "../workspace";
import { ago } from "./CommentsPanel";

/** How often the sidebar checks for new inbox entries. */
/** A fallback: the server pushes a note when the inbox changes. */
const POLL_MS = 120_000;

const [inboxOpen, setInboxOpen] = createSignal(false);
export { inboxOpen, setInboxOpen };

/** Tell every inbox view to look again (after reading a thread, say). */
export const inboxChanged = () => window.dispatchEvent(new Event("dt-inbox-changed"));

/** The number of unread inbox entries, kept fresh. Cloud workspaces only. */
export function useUnread(ws: Workspace): Accessor<number> {
  const [unread, setUnread] = createSignal(0);
  if (!ws.session) return unread;
  const check = async () => {
    try {
      setUnread((await ws.session!.inbox(ws.id, true)).unread);
    } catch {
      /* offline: keep the last count */
    }
  };
  void check();
  const timer = setInterval(() => document.visibilityState === "visible" && void check(), POLL_MS);
  const onChange = () => void check();
  window.addEventListener("dt-inbox-changed", onChange);
  window.addEventListener("focus", onChange);
  onCleanup(() => {
    clearInterval(timer);
    window.removeEventListener("dt-inbox-changed", onChange);
    window.removeEventListener("focus", onChange);
  });
  return unread;
}

/** Mentions of you, replies in threads you take part in, and your reminders. */
export function InboxPanel(props: { ws: Workspace }) {
  const session = props.ws.session!;
  const [list, { refetch, mutate }] = createResource(inboxOpen, async (open) => (open ? (await session.inbox(props.ws.id)).notifications : []));
  const onChange = () => inboxOpen() && void refetch();
  window.addEventListener("dt-inbox-changed", onChange);
  onCleanup(() => window.removeEventListener("dt-inbox-changed", onChange));

  const pageName = (oid: string) => {
    const m = props.ws.folder.meta(oid);
    return m ? `${m.icon ? `${m.icon} ` : ""}${m.name || "Untitled"}` : "A page";
  };

  const markRead = async (which: { ids?: number[] }) => {
    try {
      await session.markRead(props.ws.id, which);
      mutate((l) => l?.map((n) => (!which.ids || which.ids.includes(n.id) ? { ...n, read: true } : n)));
      inboxChanged();
    } catch (e) {
      toast.error(`Could not mark it read: ${(e as Error).message}`);
    }
  };

  const openEntry = (n: InboxEntry) => {
    if (!props.ws.folder.meta(n.oid)) {
      toast("That page is not in your sidebar (it may be a database row, or in the trash).");
      return;
    }
    if (!n.read) void markRead({ ids: [n.id] });
    setInboxOpen(false);
    go({ name: "page", id: n.oid, thread: n.threadId ?? undefined, row: n.rowId ?? undefined });
  };

  const unread = () => (list() ?? []).some((n) => !n.read);

  return (
    <Sheet open={inboxOpen()} onOpenChange={setInboxOpen}>
      <SheetContent side="right" class="dt-inbox">
        <header class="dt-ask-head">
          <SheetTitle>Inbox</SheetTitle>
          <Show when={unread()}>
            <Button size="sm" variant="ghost" onClick={() => void markRead({})}>
              Mark all read
            </Button>
          </Show>
        </header>
        <div class="dt-inbox-list">
          <Show when={!list.loading || list()} fallback={<p class="dt-muted dt-small">Loading…</p>}>
            <Show
              when={list()?.length}
              fallback={
                <p class="dt-muted dt-small">
                  {list.error ? "Could not load the inbox." : "Nothing here yet. Mentions, replies in your threads and your reminders show up here."}
                </p>
              }
            >
              <For each={list()}>
                {(n) => (
                  <button type="button" class="dt-inbox-item" classList={{ "dt-unread": !n.read }} onClick={() => openEntry(n)}>
                    <span class="dt-inbox-line">
                      <Show
                        when={n.kind !== "reminder"}
                        fallback={
                          <>
                            Reminder: <strong>{pageName(n.oid)}</strong>
                            {n.rowId ? " (a row)" : ""}
                          </>
                        }
                      >
                        <strong>{n.actorName ?? "Someone"}</strong> {n.kind === "mention" ? "mentioned you" : "replied"} in{" "}
                        <strong>{pageName(n.oid)}</strong>
                      </Show>
                    </span>
                    <Show when={n.quote}>
                      <span class="dt-inbox-quote">{n.quote}</span>
                    </Show>
                    <span class="dt-inbox-body">{n.body}</span>
                    <span class="dt-muted dt-small">{ago(n.createdAt)}</span>
                  </button>
                )}
              </For>
            </Show>
          </Show>
        </div>
      </SheetContent>
    </Sheet>
  );
}
