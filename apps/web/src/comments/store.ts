import { createSignal, onCleanup, type Accessor } from "solid-js";
import { onCommentsChanged } from "./live";
import { toast } from "@algorisys/zen-ui-solid";
import type { PageComments, ThreadInfo } from "../api";
import type { Workspace } from "../workspace";
import type { Anchor } from "./anchors";

/** How often an open page checks for new comments. */
/** A fallback: changes are pushed over the socket (see live.ts). */
const POLL_MS = 60_000;

/** A new thread being written: where it goes, and the text it is about. */
export interface Draft {
  anchor: Anchor;
  quote: string;
}

export interface CommentStore {
  data: Accessor<PageComments>;
  loaded: Accessor<boolean>;
  /** The side panel. */
  open: Accessor<boolean>;
  setOpen(open: boolean): void;
  active: Accessor<string | null>;
  setActive(id: string | null): void;
  draft: Accessor<Draft | null>;
  setDraft(d: Draft | null): void;
  /** Reload now (also done every few seconds while the page is shown). */
  reload(): Promise<void>;
  start(body: string, mentions: string[]): Promise<boolean>;
  reply(thread: string, body: string, mentions: string[]): Promise<boolean>;
  resolve(thread: string, resolved: boolean): Promise<void>;
  edit(thread: string, comment: string, body: string, mentions: string[]): Promise<boolean>;
  remove(thread: string, comment: string): Promise<void>;
  /** A person's name, from the workspace's people or the threads' own list. */
  nameOf(id: string | null): string;
}

export const threadAnchor = (t: ThreadInfo): Anchor => ({ start: t.anchorStart, end: t.anchorEnd });

/** The comments of one page, kept fresh while it is shown. Needs a cloud workspace. */
export function createCommentStore(ws: Workspace, pageId: string, onChange: () => void): CommentStore {
  const session = ws.session!;
  const [data, setData] = createSignal<PageComments>({ threads: [], people: {} });
  const [loaded, setLoaded] = createSignal(false);
  const [open, setOpen] = createSignal(false);
  const [active, setActiveRaw] = createSignal<string | null>(null);
  const [draft, setDraft] = createSignal<Draft | null>(null);

  let latest = 0;
  const reload = async () => {
    const ticket = ++latest;
    try {
      const next = await session.comments(ws.id, pageId);
      if (ticket !== latest) return;
      setData(next);
      setLoaded(true);
      onChange();
    } catch {
      /* offline, or the page is not on the server yet: keep what we have */
    }
  };
  void reload();
  const timer = setInterval(() => document.visibilityState === "visible" && void reload(), POLL_MS);
  const onVisible = () => document.visibilityState === "visible" && void reload();
  document.addEventListener("visibilitychange", onVisible);
  // The server pushes a note when this page's comments change.
  const stopLive = onCommentsChanged(ws.id, pageId, () => void reload());
  onCleanup(() => {
    clearInterval(timer);
    stopLive();
    document.removeEventListener("visibilitychange", onVisible);
  });

  const attempt = async (what: string, run: () => Promise<unknown>): Promise<boolean> => {
    try {
      await run();
      await reload();
      return true;
    } catch (e) {
      toast.error(`Could not ${what}: ${(e as Error).message}`);
      return false;
    }
  };

  const setActive = (id: string | null) => {
    setActiveRaw(id);
    // Reading a thread reads its inbox entries.
    if (id) void session.markRead(ws.id, { thread: id }).then(() => window.dispatchEvent(new Event("dt-inbox-changed")), () => {});
    onChange();
  };

  return {
    data,
    loaded,
    open,
    setOpen,
    active,
    setActive,
    draft,
    setDraft(d) {
      setDraft(d);
      onChange();
    },
    reload,
    async start(body, mentions) {
      const d = draft();
      if (!d) return false;
      let id = "";
      const ok = await attempt("add the comment", async () => {
        id = (await session.startThread(ws.id, pageId, { anchorStart: d.anchor.start, anchorEnd: d.anchor.end, quote: d.quote, body, mentions })).thread;
      });
      if (ok) {
        setDraft(null);
        setActive(id);
      }
      return ok;
    },
    reply: (thread, body, mentions) => attempt("reply", () => session.reply(ws.id, thread, body, mentions)),
    async resolve(thread, resolved) {
      await attempt(resolved ? "resolve the thread" : "reopen the thread", () => session.resolveThread(ws.id, thread, resolved));
    },
    edit: (thread, comment, body, mentions) => attempt("save the comment", () => session.editComment(ws.id, thread, comment, body, mentions)),
    async remove(thread, comment) {
      await attempt("delete the comment", () => session.deleteComment(ws.id, thread, comment));
    },
    nameOf(id) {
      if (!id) return "Someone";
      if (id === ws.userId) return "You";
      return ws.people().find((p) => p.id === id)?.name ?? data().people[id] ?? "Someone";
    },
  };
}
