import { CollabKind, Database, Folder, Pages, rowBodyId, uuidv5, type PrivacyChange, type Section } from "@doctree/model";
import { ChangedTopic, LocalDirtyStore, SyncClient, TabChannel, electLeader, openDoc, type DocStore, type SyncStatus } from "@doctree/sync";
import { COMMENTS_CHANGED } from "./comments/live";
import { createSignal, type Accessor } from "solid-js";
import { Awareness } from "y-protocols/awareness";
import * as Y from "yjs";
import type { FileHandler } from "@doctree/block-editor-core";
import { colorFor, type ScopeInfo, type Session, type SharedPage } from "./api";
import { fileHandler, startUploads, type RemoteFiles } from "./files";
import { fillWelcome } from "./seed";

export interface PageHandle {
  doc: Y.Doc;
  /** Present when other people can be editing the page with us. */
  awareness?: Awareness;
  /** Resolves when the page can be shown: local copy loaded, and server copy if we had none. */
  ready: Promise<void>;
  destroy(): Promise<void>;
}

export interface Workspace {
  id: string;
  name: string;
  /** The page tree: the workspace's folder, and (members with an account) their private folder. */
  folder: Pages;
  userId: string;
  /** "local" for the device-only workspace. */
  status: Accessor<SyncStatus | "local">;
  /** Guests see only pages shared with them and cannot change the page tree. */
  role: "owner" | "admin" | "member" | "guest" | "local";
  /** Whether we may edit this page's content (reactive). */
  canEdit(pageId: string): boolean;
  /** Whether we may comment on this page (reactive). */
  canComment(pageId: string): boolean;
  /** Fetch the restricted pages we may open again (after changing a list). */
  refreshSections?(): Promise<void>;
  session?: Session;
  /** Open a page's document. The caller destroys it when done. */
  openPage(pageId: string): PageHandle;
  /**
   * Open any other doc of this workspace (a database, a row), synced like a page.
   * `ready` waits for the server's copy when this device has none, unless
   * `fresh` says the doc was just made here (a new id: there is no copy to wait for).
   */
  openCollab(oid: string, kind: CollabKind, opts?: { fresh?: boolean }): PageHandle;
  /** Whether the server refused us this doc (reactive). */
  closed(oid: string): boolean;
  /** Delete a page and its subtree for good, documents (and database rows) included. */
  deleteForever(pageId: string): Promise<void>;
  /** Delete docs for good, here and on the server: e.g. the rows deleted from a database. */
  deleteDocs(oids: string[]): Promise<void>;
  /** Uploads and stored images for the editor. */
  files: FileHandler;
  /** Whether writing with AI is offered: the workspace or the server has it, and we are not a guest. */
  ai: Accessor<boolean>;
  /** Ask the server again (after the AI settings changed). */
  refreshAi?(): void;
  /** The people of the workspace, for person fields (yourself at least). */
  people: Accessor<Person[]>;
  /** Re-announce our name and colour to people on the pages we have open. */
  refreshPresence?(): void;
  close(): Promise<void>;
}

export interface Person {
  id: string;
  name: string;
  email?: string;
  /** A bot: named where it acted, never offered in pickers. */
  bot?: boolean;
}

/** A person's name, or "Someone" for people we cannot see (a guest does not get the member list). */
export const personName = (people: Person[], id: string) => people.find((p) => p.id === id)?.name ?? "Someone";

/** The fragment a page's blocks live in. */
export const contentOf = (doc: Y.Doc) => doc.getXmlFragment("content");

async function addWelcomePage(folder: Folder, under: string, userId: string, fill: (id: string) => Promise<void>) {
  const welcome = folder.addPage(under, { name: "Welcome to Doctree", kind: "document", icon: "👋" }, userId);
  await fill(welcome);
}

const LOCAL_KEY = "doctree.local-workspace";

/** The device-only workspace: no account, nothing leaves this device. */
export async function openLocalWorkspace(store: DocStore): Promise<Workspace> {
  let ids = JSON.parse(localStorage.getItem(LOCAL_KEY) ?? "null") as { workspaceId: string; userId: string } | null;
  if (!ids) {
    ids = { workspaceId: crypto.randomUUID(), userId: crypto.randomUUID() };
    localStorage.setItem(LOCAL_KEY, JSON.stringify(ids));
  }
  const { workspaceId, userId } = ids;
  const persisted = openDoc(store, workspaceId);
  await persisted.ready;
  const folder = new Folder(persisted.doc, workspaceId);
  // Other tabs of this workspace see every change at once.
  const tabs = TabChannel.broadcast(`doctree.tabs.${workspaceId}`);
  const unshareFolder = tabs?.attach(workspaceId, persisted.doc);

  if (folder.pages.size === 0) {
    const general = folder.addPage(workspaceId, { name: "General", kind: "space" }, userId);
    folder.addPage(workspaceId, { name: "Private", kind: "space" }, userId);
    await addWelcomePage(folder, general, userId, async (id) => {
      const page = openDoc(store, id);
      await page.ready;
      fillWelcome(contentOf(page.doc));
      await page.destroy();
    });
  }

  const openLocal = (oid: string): PageHandle => {
    const p = openDoc(store, oid);
    let unshare: (() => void) | undefined;
    const ready = p.ready.then(() => {
      unshare = tabs?.attach(oid, p.doc);
    });
    return {
      doc: p.doc,
      ready,
      async destroy() {
        await ready.catch(() => {});
        unshare?.();
        await p.destroy();
      },
    };
  };

  // On this device only, so the "Private" space in its one folder is private already.
  const pages = new Pages(folder);
  return {
    id: workspaceId,
    name: "On this device",
    folder: pages,
    userId,
    status: () => "local",
    role: "local",
    canEdit: () => true,
    canComment: () => true,
    people: () => [{ id: userId, name: "You" }],
    ai: () => false,
    files: fileHandler(workspaceId),
    openPage: (pageId) => openLocal(pageId),
    openCollab: (oid) => openLocal(oid),
    closed: () => false,
    async deleteForever(pageId) {
      const ids = await removePages(pages, pageId, openLocal);
      await Promise.all(ids.map((id) => store.remove(id)));
    },
    async deleteDocs(oids) {
      await Promise.all(oids.map((id) => store.remove(id)));
    },
    async close() {
      unshareFolder?.();
      tabs?.close();
      await persisted.destroy();
    },
  };
}

const timeout = (ms: number) => new Promise<void>((r) => setTimeout(r, ms));

/**
 * Remove pages from the folder for good, and list every doc that goes with
 * them: the pages' own docs, and the rows (and row bodies) of any database among them.
 */
async function removePages(folder: Pages, pageId: string, open: (oid: string, kind: CollabKind) => PageHandle): Promise<string[]> {
  const pages = folder.subtree(pageId);
  const rows: string[] = [];
  for (const id of pages) {
    if (folder.meta(id)?.kind !== "database") continue;
    const h = open(id, CollabKind.Database);
    await h.ready;
    const ids = new Database(h.doc).rowIds();
    rows.push(...ids, ...(await Promise.all(ids.map(rowBodyId))));
    await h.destroy();
  }
  folder.removeForever(pageId);
  return [...pages, ...rows];
}

/** What the leader tab tells the others. */
type AppMessage =
  | { status: SyncStatus }
  | { askStatus: true }
  /** The leader has had its first exchange with the server for `oid`. */
  | { synced: string }
  /** Pages deleted for good in another tab. */
  | { deleted: string[] }
  /** Guests: the pages shared with us changed. */
  | { treeChanged: true }
  /** The server said comments or the inbox changed (see `announce`). */
  | { changed: { oid: string | null; topic: number } }
  /** The server will not let us read this doc (someone's private page, or a block made on one). */
  | { closed: string };

interface OpenEntry {
  doc: Y.Doc;
  kind: number;
  awareness?: Awareness;
  persisted?: ReturnType<typeof openDoc>;
  /** Loaded from this device. */
  loaded: Promise<void>;
  isLoaded: boolean;
  /** A close is waiting for the server's acknowledgement. */
  closeWaiting?: boolean;
  /** Users in this tab: the page view, background jobs. */
  refs: number;
  /** Of those, page views: our cursor shows while there is one. */
  visible: number;
  /** Other tabs this (leader) tab syncs the doc for. */
  peers: Set<string>;
  unshare?: () => void;
  detachSync?: () => void;
  /** The first exchange with the server (this tab's own, or the leader's). */
  synced: Promise<void>;
  markSynced(): void;
}

/**
 * A workspace on the server. Everything is still saved on this device first,
 * so it opens and edits offline.
 *
 * Tabs of one workspace share the work: one tab (the leader, chosen with Web
 * Locks) holds the only connection to the server; the others relay their
 * docs to it over a BroadcastChannel. When the leader tab closes, another
 * takes over.
 */
export async function openCloudWorkspace(store: DocStore, session: Session, workspaceId: string): Promise<Workspace> {
  const [status, setStatus] = createSignal<SyncStatus>("connecting");
  const [closedDocs, setClosedDocs] = createSignal<ReadonlySet<string>>(new Set());
  const markClosed = (oid: string, closed: boolean) => {
    if (closedDocs().has(oid) === closed) return;
    const next = new Set(closedDocs());
    if (closed) next.add(oid);
    else next.delete(oid);
    setClosedDocs(next);
  };
  const role = session.workspaces.find((w) => w.id === workspaceId)?.role ?? "member";
  const isGuest = role === "guest";
  const tabs = TabChannel.broadcast(`doctree.tabs.${workspaceId}`);
  const docs = new Map<string, OpenEntry>();
  let sync: SyncClient | null = null;
  let dirty: LocalDirtyStore | null = null;
  let closed = false;

  const user = session.user;
  // The member list, cached for offline use. Guests may not read it: they know only themselves.
  const peopleKey = `doctree.people.${workspaceId}`;
  const self = (): Person => ({ id: user.id, name: user.name || user.email, email: user.email });
  const cachedPeople = (): Person[] => {
    try {
      const list = JSON.parse(localStorage.getItem(peopleKey) ?? "[]") as Person[];
      return Array.isArray(list) ? list : [];
    } catch {
      return [];
    }
  };
  const withSelf = (list: Person[]) => [self(), ...list.filter((p) => p.id !== user.id)];
  const [people, setPeople] = createSignal<Person[]>(withSelf(cachedPeople()));
  const [ai, setAi] = createSignal(false);
  const refreshAi = () => {
    if (role === "guest") return;
    session.aiSettings(workspaceId).then(
      (s) => setAi(s.enabled),
      () => {}, // offline: keep what we knew
    );
  };
  refreshAi();
  const refreshPeople = async () => {
    if (role === "guest") return;
    try {
      const list = (await session.members(workspaceId)).map((m) => ({ id: m.user_id, name: m.name || m.email, email: m.email, bot: m.bot || undefined }));
      localStorage.setItem(peopleKey, JSON.stringify(list));
      setPeople(withSelf(list));
    } catch {
      /* offline: keep the cached list */
    }
  };
  const me = () => ({ name: session.user.name || session.user.email, color: colorFor(user.id) });

  // Server-side deletions wait here until they go through (we may be offline).
  const deletesKey = `doctree.deletes.${workspaceId}`;
  const pendingDeletes = (): string[] => JSON.parse(localStorage.getItem(deletesKey) ?? "[]") as string[];
  const queueDeletes = (ids: string[]) => localStorage.setItem(deletesKey, JSON.stringify([...new Set([...pendingDeletes(), ...ids])]));
  let deleting = false;
  async function flushDeletes() {
    const ids = pendingDeletes();
    if (deleting || ids.length === 0) return;
    deleting = true;
    try {
      await session.deleteDocs(workspaceId, ids);
      const left = pendingDeletes().filter((id) => !ids.includes(id));
      localStorage.setItem(deletesKey, JSON.stringify(left));
    } catch {
      /* offline or signed out: retried on the next reconnect */
    } finally {
      deleting = false;
    }
  }

  // Pages made private (or shared again) wait here until the server knows, in order.
  const privacyKey = `doctree.privacy.${workspaceId}`;
  const pendingPrivacy = (): PrivacyChange[] => JSON.parse(localStorage.getItem(privacyKey) ?? "[]") as PrivacyChange[];
  const queuePrivacy = (change: PrivacyChange) => {
    localStorage.setItem(privacyKey, JSON.stringify([...pendingPrivacy(), change]));
    void flushPrivacy();
  };
  let sendingPrivacy = false;
  async function flushPrivacy() {
    if (sendingPrivacy) return;
    sendingPrivacy = true;
    try {
      for (;;) {
        const [next] = pendingPrivacy();
        if (!next) break;
        await session.setPrivacy(workspaceId, next.docs, next.private);
        localStorage.setItem(privacyKey, JSON.stringify(pendingPrivacy().slice(1)));
      }
    } catch {
      /* offline: retried on the next reconnect */
    } finally {
      sendingPrivacy = false;
    }
  }

  const tell = (msg: AppMessage, to?: string) => tabs?.app(msg, to);
  /**
   * Comments and the inbox live outside the docs; the server pushes a note
   * when they change, and the views that show them fetch again. `oid` null
   * for comments means "every page" (after a reconnect).
   */
  const announce = (c: { oid: string | null; topic: number }) => {
    if (c.topic === ChangedTopic.Comments) {
      window.dispatchEvent(new CustomEvent(COMMENTS_CHANGED, { detail: { workspace: workspaceId, oid: c.oid } }));
    } else if (c.topic === ChangedTopic.Inbox) window.dispatchEvent(new Event("dt-inbox-changed"));
  };

  // The page tree (set up below; declared here because leadership can start at once).
  let folderEntry: OpenEntry | null = null;
  let folder!: Folder;
  let mine: Folder | undefined;
  const [writable, setWritable] = createSignal(new Map<string, boolean>());
  const sharedKey = `doctree.shared.${workspaceId}`;
  let refreshShared: () => Promise<void> = async () => {};

  /** Attach an open doc to the server connection (leader only, once it is loaded). */
  function connect(oid: string, e: OpenEntry) {
    if (!sync || e.detachSync || !e.isLoaded) return;
    const a = sync.attach(oid, e.kind, e.doc, e.awareness);
    e.detachSync = a.detach;
    void a.synced.then(() => {
      e.markSynced();
      tell({ synced: oid });
    });
  }

  /**
   * Docs the server refused that are in the tree again (a list changed, or a
   * page was opened to everyone): sync them again.
   */
  function reopenKnown(known: (oid: string) => boolean) {
    for (const oid of closedDocs()) {
      if (!known(oid)) continue;
      markClosed(oid, false);
      const e = docs.get(oid);
      if (!e || !sync) continue;
      e.detachSync?.();
      e.detachSync = undefined;
      connect(oid, e);
    }
  }

  // Copies being closed: a new copy of the same doc loads after they are saved.
  const closing = new Map<string, Promise<void>>();

  /** Open a doc in this tab, or take another reference to it. */
  function acquire(oid: string, kind: number): OpenEntry {
    const existing = docs.get(oid);
    if (existing) {
      existing.refs++; // also cancels a close that is still waiting
      return existing;
    }
    const doc = new Y.Doc({ guid: oid });
    const awareness = kind === CollabKind.Document ? new Awareness(doc) : undefined;
    awareness?.setLocalState(null); // no cursor until a page view shows it
    let markSynced!: () => void;
    const synced = new Promise<void>((r) => (markSynced = r));
    const e: OpenEntry = {
      doc,
      kind,
      awareness,
      loaded: Promise.resolve(),
      isLoaded: false,
      refs: 1,
      visible: 0,
      peers: new Set(),
      synced,
      markSynced,
    };
    const previous = closing.get(oid);
    e.loaded = (async () => {
      await previous;
      e.persisted = openDoc(store, oid, { doc });
      await e.persisted.ready;
      e.isLoaded = true;
      if (docs.get(oid) !== e) return;
      e.unshare = tabs?.attach(oid, doc, awareness);
      connect(oid, e);
    })();
    docs.set(oid, e);
    return e;
  }

  /** Drop a reference; the doc closes once nobody (here or in a follower tab) needs it. */
  function release(oid: string, e: OpenEntry) {
    if (e.refs > 0) e.refs--;
    if (e.refs > 0 || e.peers.size > 0 || oid === workspaceId || e.closeWaiting) return;
    e.closeWaiting = true;
    void (async () => {
      // Let the server have everything first; someone may want the doc again meanwhile.
      if (sync) await Promise.race([sync.whenAcked(oid), timeout(10_000)]);
      await e.loaded.catch(() => {});
      e.closeWaiting = false;
      if (docs.get(oid) !== e || e.refs > 0 || e.peers.size > 0) return;
      docs.delete(oid);
      const done = teardown(e);
      closing.set(oid, done);
      await done;
      if (closing.get(oid) === done) closing.delete(oid);
    })();
  }

  async function teardown(e: OpenEntry) {
    e.awareness?.destroy(); // tells the others we left
    e.unshare?.();
    e.detachSync?.();
    await e.persisted?.destroy();
  }

  // setLocalStateField does nothing on a null state, so build the state ourselves.
  const showCursor = (e: OpenEntry) => e.awareness?.setLocalState({ ...(e.awareness.getLocalState() ?? {}), user: me() });

  // ---- leadership -------------------------------------------------------
  function lead() {
    if (closed) return;
    dirty = new LocalDirtyStore(`doctree.dirty.${workspaceId}`);
    sync = new SyncClient({
      url: session.syncUrl(workspaceId),
      token: () => session.accessToken(),
      dirty,
      onStatus(s) {
        setStatus(s);
        tell({ status: s });
        if (s === "online") {
          // Pushes were missed while offline: fetch comments and the inbox again.
          announce({ oid: null, topic: ChangedTopic.Comments });
          announce({ oid: null, topic: ChangedTopic.Inbox });
          flushPending();
          void flushDeletes();
          void flushPrivacy();
          void refreshPeople();
          // Guests' shared pages, members' restricted pages: either may have changed.
          void refreshShared();
          tell({ treeChanged: true });
        }
      },
      onChanged(change) {
        announce(change);
        tell({ changed: change });
      },
      onAccessChanged(change) {
        markClosed(change.oid, !change.canRead);
        if (!change.canRead) tell({ closed: change.oid });
      },
      onNotice(n) {
        if (n.code === "tree_changed") {
          void refreshShared();
          tell({ treeChanged: true });
        } else if (n.level !== 0) console.warn(`sync: ${n.code}: ${n.message}`);
      },
    });
    for (const [oid, e] of docs) connect(oid, e);
    tabs?.hello(); // followers: tell me what you have open
    void addWelcome();
  }

  // Edits made offline (now or in an earlier session) to pages nobody has open.
  function flushPending() {
    if (!sync) return;
    for (const [oid, kind] of sync.pendingDocs()) {
      if (docs.has(oid)) continue;
      // Its own kind: a row first sent from here must not reach the server as a document.
      const e = acquire(oid, kind as CollabKind);
      void e.loaded.then(() => release(oid, e));
    }
  }

  tabs?.setEvents({
    onPeerOpen(oid, tab) {
      if (!sync) return;
      if (oid !== workspaceId) {
        const entry = acquire(oid, CollabKind.Document);
        entry.refs--; // held for the peer, not for this tab
        entry.peers.add(tab);
      }
      void docs.get(oid)?.synced.then(() => tell({ synced: oid }, tab));
    },
    onPeerClose(oid, tab) {
      const e = docs.get(oid);
      if (!e?.peers.delete(tab)) return;
      e.refs++;
      release(oid, e);
    },
    onPeerGone(tab) {
      for (const [oid, e] of docs) {
        if (!e.peers.delete(tab)) continue;
        e.refs++;
        release(oid, e);
      }
    },
    onApp(data, from) {
      const m = data as AppMessage;
      if ("status" in m && !sync) {
        // The leader came back online: catch up as it does (see onStatus).
        if (m.status === "online" && status() !== "online") {
          announce({ oid: null, topic: ChangedTopic.Comments });
          announce({ oid: null, topic: ChangedTopic.Inbox });
        }
        setStatus(m.status);
      }
      else if ("askStatus" in m && sync) tell({ status: sync.status }, from);
      else if ("synced" in m) docs.get(m.synced)?.markSynced();
      else if ("deleted" in m) for (const id of m.deleted) dirty?.delete(id);
      else if ("treeChanged" in m) void refreshShared();
      else if ("changed" in m) announce(m.changed);
      else if ("closed" in m) markClosed(m.closed, true);
    },
  });

  const leadership = electLeader(`doctree.sync.${workspaceId}`, lead);
  // Files: uploaded now, or queued on this device and sent when it is back online.
  const remoteFiles: RemoteFiles = {
    upload: (file, name, id) => session.uploadFile(workspaceId, file, name, id),
    download: (id) => session.downloadFile(workspaceId, id),
  };
  const stopUploads = startUploads(workspaceId, remoteFiles);
  const onOnline = () => sync?.reconnectNow();
  const onOffline = () => sync?.dropConnection();
  window.addEventListener("online", onOnline);
  window.addEventListener("offline", onOffline);

  // ---- the folder -------------------------------------------------------
  // Members sync the workspace's folder doc. Guests never get it: they see a
  // local tree of the pages shared with them, rebuilt from the server.
  if (isGuest) {
    folder = new Folder(new Y.Doc({ guid: workspaceId }), workspaceId);
    const apply = (roots: SharedPage[]) => {
      const rights = new Map<string, boolean>();
      const SHARED = `${workspaceId}:shared`;
      folder.doc.transact(() => {
        folder.pages.clear();
        folder.children.clear();
        const add = (id: string, name: string, kind: string, icon: string, under: SharedPage[]) => {
          const props = new Y.Map<unknown>();
          props.set("name", name);
          props.set("kind", kind);
          props.set("icon", icon);
          folder.pages.set(id, props);
          folder.children.set(id, Y.Array.from(under.map((c) => c.id)));
          for (const c of under) {
            rights.set(c.id, c.can_write);
            add(c.id, c.name, c.kind, c.icon, c.children);
          }
        };
        add(SHARED, "Shared with you", "space", "", roots);
        folder.children.set(workspaceId, Y.Array.from([SHARED]));
      });
      setWritable(rights);
      reopenKnown((oid) => folder.pages.has(oid));
    };
    refreshShared = async () => {
      try {
        const roots = await session.sharedPages(workspaceId);
        localStorage.setItem(sharedKey, JSON.stringify(roots));
        apply(roots);
      } catch {
        /* offline: the saved tree stays */
      }
    };
    const saved = localStorage.getItem(sharedKey);
    if (saved) {
      apply(JSON.parse(saved) as SharedPage[]);
      void refreshShared();
    } else await refreshShared();
  } else {
    folderEntry = acquire(workspaceId, CollabKind.Folder);
    await folderEntry.loaded;
    folder = new Folder(folderEntry.doc, workspaceId);
    // My private folder: a doc only I may open, with an id made from mine.
    const privateId = await uuidv5(`private:${user.id}`, workspaceId);
    const privateEntry = acquire(privateId, CollabKind.Folder);
    await privateEntry.loaded;
    mine = new Folder(privateEntry.doc, privateId);
  }
  // A restricted page moves by its place, which the server keeps.
  const moveSection = (pageId: string, parentId: string) => {
    void session
      .movePage(workspaceId, pageId, parentId === workspaceId ? null : parentId)
      .then(() => refreshShared())
      .catch((e: unknown) => console.warn("move", e));
  };
  const pages = new Pages(folder, mine, queuePrivacy, moveSection);
  // Restricted pages we may open: each a folder doc of its own, mounted in the tree.
  const [sectionsSeen, setSectionsSeen] = createSignal(0);
  if (!isGuest) {
    const sectionsKey = `doctree.sections.${workspaceId}`;
    const open = new Map<string, { entry: OpenEntry; folder: Folder }>();
    let latest = 0;
    const apply = async (list: ScopeInfo[]) => {
      const run = ++latest;
      const keep = new Set(list.map((s) => s.folder_id));
      for (const [id, o] of open) {
        if (keep.has(id)) continue;
        open.delete(id);
        release(id, o.entry);
      }
      for (const s of list) {
        if (open.has(s.folder_id)) continue;
        const entry = acquire(s.folder_id, CollabKind.Folder);
        open.set(s.folder_id, { entry, folder: new Folder(entry.doc, s.folder_id) });
      }
      await Promise.all(list.map((s) => open.get(s.folder_id)?.entry.loaded));
      if (run !== latest) return; // a newer list came meanwhile
      const sections: Section[] = list.flatMap((s) => {
        const o = open.get(s.folder_id);
        return o
          ? [{ pageId: s.page_id, folder: o.folder, parentFolder: s.parent_folder, parentId: s.parent_id, position: s.position, access: s.access }]
          : [];
      });
      pages.setSections(sections);
      setSectionsSeen((n) => n + 1);
      reopenKnown((oid) => !!pages.meta(oid));
    };
    refreshShared = async () => {
      try {
        const list = await session.scopes(workspaceId);
        localStorage.setItem(sectionsKey, JSON.stringify(list));
        await apply(list);
      } catch {
        /* offline: the saved list stays */
      }
    };
    const saved = localStorage.getItem(sectionsKey);
    if (saved) {
      await apply(JSON.parse(saved) as ScopeInfo[]);
      void refreshShared();
    } else await refreshShared();
  }
  if (!(await leadership.leadsNow)) tell({ askStatus: true });
  // First time on this device: there is nothing to show until the server (or the leader) answers.
  if (folderEntry && folder.pages.size === 0) await folderEntry.synced;

  // A brand-new account: put the welcome page in its first space (the leader does it).
  async function addWelcome() {
    const welcomeKey = `doctree.welcome.${workspaceId}`;
    const entry = docs.get(workspaceId);
    if (!localStorage.getItem(welcomeKey) || !entry || entry !== folderEntry) return;
    localStorage.removeItem(welcomeKey);
    await entry.loaded;
    if (folder.pages.size === 0) await entry.synced;
    const first = folder.tree()[0];
    if (!first || first.children.length > 0) return;
    await addWelcomePage(folder, first.id, user.id, async (id) => {
      const e = acquire(id, CollabKind.Document);
      await e.loaded;
      fillWelcome(contentOf(e.doc));
      release(id, e);
    });
  }
  if (sync) void addWelcome();

  // Workspaces made before private folders had a shared "Private" space, which
  // every member could see. Once per workspace: drop it if empty, else say what it is.
  function migratePrivateSpace() {
    if (isGuest || folder.pages.size === 0) return;
    const settings = folder.doc.getMap("settings");
    if (settings.get("privateSpaceMigrated")) return;
    folder.doc.transact(() => {
      for (const space of folder.tree()) {
        if (space.kind !== "space" || space.name !== "Private") continue;
        if (space.children.length === 0) folder.removeForever(space.id);
        else folder.rename(space.id, "Shared (was Private)");
      }
      settings.set("privateSpaceMigrated", true);
    });
  }
  migratePrivateSpace();
  if (folderEntry && folder.pages.size === 0) void folderEntry.synced.then(migratePrivateSpace);

  const ws: Workspace = {
    people,
    id: workspaceId,
    name: session.workspaces.find((w) => w.id === workspaceId)?.name ?? "Workspace",
    folder: pages,
    userId: user.id,
    status,
    closed: (oid) => closedDocs().has(oid),
    role,
    canEdit: (pageId) => {
      if (closedDocs().has(pageId)) return false;
      if (isGuest) return writable().get(pageId) === true;
      sectionsSeen();
      return pages.access(pageId) === "edit";
    },
    canComment: (pageId) => {
      if (isGuest) return true;
      sectionsSeen();
      return pages.access(pageId) !== "view";
    },
    refreshSections: () => refreshShared(),
    session,
    openPage(pageId) {
      const e = acquire(pageId, CollabKind.Document);
      e.visible++;
      showCursor(e);
      let done = false;
      const ready = (async () => {
        await e.loaded;
        if (contentOf(e.doc).length === 0) {
          // Opening an empty editor would add an empty block to the shared doc.
          await Promise.race([e.synced, timeout(status() === "online" ? 5000 : 1500)]);
        }
      })();
      return {
        doc: e.doc,
        awareness: e.awareness,
        ready,
        async destroy() {
          if (done) return;
          done = true;
          e.visible--;
          if (e.visible === 0) e.awareness?.setLocalState(null);
          release(pageId, e);
          await ready.catch(() => {});
        },
      };
    },
    openCollab(oid, kind, opts) {
      const e = acquire(oid, kind);
      let done = false;
      const ready = (async () => {
        await e.loaded;
        // Nothing on this device yet: wait for the server rather than show an empty doc.
        if (!opts?.fresh && Y.encodeStateVector(e.doc).length <= 1) {
          await Promise.race([e.synced, timeout(status() === "online" ? 5000 : 1500)]);
        }
      })();
      return {
        doc: e.doc,
        ready,
        async destroy() {
          if (done) return;
          done = true;
          release(oid, e);
          await ready.catch(() => {});
        },
      };
    },
    ai,
    refreshAi,
    files: fileHandler(workspaceId, remoteFiles),
    refreshPresence() {
      for (const e of docs.values()) if (e.visible > 0) showCursor(e);
    },
    async deleteForever(pageId) {
      await ws.deleteDocs(await removePages(pages, pageId, (oid, kind) => ws.openCollab(oid, kind)));
    },
    async deleteDocs(ids) {
      await Promise.all(ids.map((id) => store.remove(id)));
      for (const id of ids) dirty?.delete(id); // nothing left to send
      tell({ deleted: ids });
      // Guests may not delete on the server; what they removed is no longer reachable anyway.
      if (isGuest) return;
      queueDeletes(ids);
      void flushDeletes();
    },
    async close() {
      closed = true;
      window.removeEventListener("online", onOnline);
      window.removeEventListener("offline", onOffline);
      stopUploads();
      // Give pending edits a moment to reach the server, then hand over.
      await Promise.all(
        [...docs.entries()].map(async ([oid, e]) => {
          if (sync) await Promise.race([sync.whenAcked(oid), timeout(3000)]);
          await e.loaded.catch(() => {});
          await teardown(e);
        }),
      );
      docs.clear();
      sync?.close();
      tabs?.close();
      leadership.release();
    },
  };
  return ws;
}
