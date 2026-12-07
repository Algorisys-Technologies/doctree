import { CollabKind, Folder } from "@doctree/model";
import { LocalDirtyStore, SyncClient, openDoc, type DocStore, type SyncStatus } from "@doctree/sync";
import { createSignal, type Accessor } from "solid-js";
import { Awareness } from "y-protocols/awareness";
import * as Y from "yjs";
import type { FileHandler } from "@doctree/block-editor-core";
import { colorFor, type Session } from "./api";
import { fileHandler } from "./files";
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
  folder: Folder;
  userId: string;
  /** "local" for the device-only workspace. */
  status: Accessor<SyncStatus | "local">;
  session?: Session;
  /** Open a page's document. The caller destroys it when done. */
  openPage(pageId: string): PageHandle;
  /** Delete a page and its subtree for good, documents included. */
  deleteForever(pageId: string): Promise<void>;
  /** Uploads and stored images for the editor. */
  files: FileHandler;
  /** Re-announce our name and colour to people on the pages we have open. */
  refreshPresence?(): void;
  close(): Promise<void>;
}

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

  return {
    id: workspaceId,
    name: "On this device",
    folder,
    userId,
    status: () => "local",
    files: fileHandler(workspaceId),
    openPage(pageId) {
      const p = openDoc(store, pageId);
      return { doc: p.doc, ready: p.ready, destroy: p.destroy };
    },
    async deleteForever(pageId) {
      const ids = folder.removeForever(pageId);
      await Promise.all(ids.map((id) => store.remove(id)));
    },
    close: () => persisted.destroy(),
  };
}

const timeout = (ms: number) => new Promise<void>((r) => setTimeout(r, ms));

/**
 * A workspace on the server. Everything is still saved on this device first,
 * so it opens and edits offline; the sync client carries changes both ways.
 */
export async function openCloudWorkspace(store: DocStore, session: Session, workspaceId: string): Promise<Workspace> {
  const [status, setStatus] = createSignal<SyncStatus>("connecting");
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

  let ready = false; // flushPending needs the helpers below
  const flushPendingLater = () => ready && flushPending();
  const dirty = new LocalDirtyStore(`doctree.dirty.${workspaceId}`);
  const sync = new SyncClient({
    url: session.syncUrl(workspaceId),
    token: () => session.accessToken(),
    dirty,
    onStatus(s) {
      setStatus(s);
      // Pages edited offline and closed since: send their edits now.
      if (s === "online") {
        flushPendingLater();
        void flushDeletes();
      }
    },
    onNotice: (n) => console.warn(`sync: ${n.code}: ${n.message}`),
  });
  const onOnline = () => sync.reconnectNow();
  const onOffline = () => sync.dropConnection();
  window.addEventListener("online", onOnline);
  window.addEventListener("offline", onOffline);

  const folderDoc = openDoc(store, workspaceId);
  await folderDoc.ready;
  const folder = new Folder(folderDoc.doc, workspaceId);
  const attached = sync.attach(workspaceId, CollabKind.Folder, folderDoc.doc);
  // First time on this device: there is nothing to show until the server answers.
  if (folder.pages.size === 0) await attached.synced;

  const user = session.user;
  const me = () => ({ name: session.user.name || session.user.email, color: colorFor(user.id) });
  const presences = new Set<Awareness>();

  // Docs synced in the background (offline edits from an earlier session, the
  // welcome page). Opening one for real first closes the background copy:
  // each entry stops it and resolves once it is saved and closed.
  const background = new Map<string, () => Promise<void>>();

  /** Open a doc, keep it synced, and wait for the server if we had nothing locally. */
  const openSynced = (oid: string, withAwareness = false): PageHandle => {
    const doc = new Y.Doc({ guid: oid });
    const aw = withAwareness ? new Awareness(doc) : undefined;
    aw?.setLocalStateField("user", me());
    if (aw) presences.add(aw);
    let persisted: ReturnType<typeof openDoc> | null = null;
    let detach = () => {};
    let destroyed = false;
    const ready = (async () => {
      await background.get(oid)?.();
      if (destroyed) return;
      persisted = openDoc(store, oid, { doc });
      await persisted.ready;
      if (destroyed) return;
      const a = sync.attach(oid, CollabKind.Document, doc, aw);
      detach = a.detach;
      if (contentOf(doc).length === 0) {
        // Opening an empty editor would add an empty block to the shared doc.
        await Promise.race([a.synced, timeout(sync.status === "online" ? 5000 : 1500)]);
      }
    })();
    return {
      doc,
      awareness: aw,
      ready,
      async destroy() {
        destroyed = true;
        if (aw) presences.delete(aw);
        aw?.destroy(); // tells the others we left
        detach();
        await ready.catch(() => {});
        if (persisted) await persisted.destroy();
        else doc.destroy();
      },
    };
  };

  /** Sync a doc without showing it, until the server has all of it. */
  const syncInBackground = (oid: string, edit?: (doc: Y.Doc) => void) => {
    const page = openSynced(oid);
    let stop!: () => void;
    const stopped = new Promise<void>((r) => (stop = r));
    const done = page.ready
      .then(() => {
        edit?.(page.doc);
        return Promise.race([sync.whenAcked(oid), stopped]);
      })
      .then(() => page.destroy());
    const takeOver = async () => {
      stop();
      await done;
    };
    background.set(oid, takeOver);
    void done.finally(() => {
      if (background.get(oid) === takeOver) background.delete(oid);
    });
  };

  // A brand-new account: put the welcome page in its first space.
  const welcomeKey = `doctree.welcome.${workspaceId}`;
  if (localStorage.getItem(welcomeKey)) {
    localStorage.removeItem(welcomeKey);
    const first = folder.tree()[0];
    if (first && first.children.length === 0) {
      await addWelcomePage(folder, first.id, user.id, async (id) => {
        syncInBackground(id, (doc) => fillWelcome(contentOf(doc)));
      });
    }
  }

  // Edits made offline (in this session or an earlier one) to pages not open now.
  function flushPending() {
    for (const [oid] of sync.pendingDocs()) {
      if (oid !== workspaceId && !sync.isAttached(oid) && !background.has(oid)) syncInBackground(oid);
    }
  }
  ready = true;
  flushPending();

  return {
    id: workspaceId,
    name: session.workspaces.find((w) => w.id === workspaceId)?.name ?? "Workspace",
    folder,
    userId: user.id,
    status,
    session,
    openPage: (pageId) => openSynced(pageId, true),
    files: fileHandler(workspaceId, {
      upload: (file) => session.uploadFile(workspaceId, file),
      download: (id) => session.downloadFile(workspaceId, id),
    }),
    refreshPresence() {
      for (const aw of presences) aw.setLocalStateField("user", me());
    },
    async deleteForever(pageId) {
      const ids = folder.removeForever(pageId);
      await Promise.all(ids.map((id) => store.remove(id)));
      for (const id of ids) dirty.delete(id); // nothing left to send
      queueDeletes(ids);
      void flushDeletes();
    },
    async close() {
      window.removeEventListener("online", onOnline);
      window.removeEventListener("offline", onOffline);
      await Promise.all([...background.values()].map((stop) => stop()));
      attached.detach();
      sync.close();
      await folderDoc.destroy();
    },
  };
}
