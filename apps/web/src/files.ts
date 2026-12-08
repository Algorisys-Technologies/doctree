import type { FileHandler } from "@doctree/block-editor-core";

/**
 * Files in documents are saved as `doctree-file:<workspace>/<id>` and kept in
 * IndexedDB once seen, so pictures show offline. Device-only workspaces keep
 * them nowhere else; cloud workspaces upload them to the server.
 *
 * The app picks each file's id itself, so a file goes into the page at once,
 * from this device's copy. When the upload cannot happen now (offline, or the
 * server is down), it waits in a queue, also in IndexedDB, and goes when the
 * device is back online; retrying is safe because the server answers an id it
 * has already with the stored file.
 */
export const FILE_SCHEME = "doctree-file:";

const DB = "doctree-files";
const STORE = "files";
/** Uploads waiting for a connection, by `src`. */
const PENDING = "pending";

let opened: Promise<IDBDatabase> | null = null;
function db(): Promise<IDBDatabase> {
  opened ??= new Promise((resolve, reject) => {
    const req = indexedDB.open(DB, 2);
    req.onupgradeneeded = () => {
      const d = req.result;
      if (!d.objectStoreNames.contains(STORE)) d.createObjectStore(STORE);
      if (!d.objectStoreNames.contains(PENDING)) d.createObjectStore(PENDING);
    };
    req.onsuccess = () => resolve(req.result);
    req.onerror = () => reject(req.error);
  });
  return opened;
}

async function cached(src: string): Promise<Blob | undefined> {
  const d = await db();
  return new Promise((resolve, reject) => {
    const req = d.transaction(STORE).objectStore(STORE).get(src);
    req.onsuccess = () => resolve(req.result as Blob | undefined);
    req.onerror = () => reject(req.error);
  });
}

async function write(store: string, run: (s: IDBObjectStore) => void): Promise<void> {
  const d = await db();
  await new Promise<void>((resolve, reject) => {
    const tx = d.transaction(store, "readwrite");
    run(tx.objectStore(store));
    tx.oncomplete = () => resolve();
    tx.onerror = () => reject(tx.error);
  });
}

const keep = (src: string, blob: Blob) => write(STORE, (s) => s.put(blob, src));
const forget = (src: string) => write(STORE, (s) => s.delete(src));

/** An upload that waits for a connection. The bytes are the kept copy of `src`. */
interface PendingUpload {
  src: string;
  workspaceId: string;
  id: string;
  /** For file blocks; absent for pictures. */
  name?: string;
}

const queueUpload = (p: PendingUpload) => write(PENDING, (s) => s.put(p, p.src));
const unqueue = (src: string) => write(PENDING, (s) => s.delete(src));

/** Uploads of this workspace waiting for a connection. */
export async function pendingUploads(workspaceId: string): Promise<PendingUpload[]> {
  const d = await db();
  const all = await new Promise<PendingUpload[]>((resolve, reject) => {
    const req = d.transaction(PENDING).objectStore(PENDING).getAll();
    req.onsuccess = () => resolve(req.result as PendingUpload[]);
    req.onerror = () => reject(req.error);
  });
  return all.filter((p) => p.workspaceId === workspaceId);
}

/**
 * Whether a failed upload may work later: no connection, the server down or
 * busy, the session to renew. A refusal (too large, not allowed, out of
 * space) will not change by waiting.
 */
export function worthRetrying(error: unknown): boolean {
  if (typeof navigator !== "undefined" && navigator.onLine === false) return true;
  if (error instanceof TypeError) return true; // fetch: the network failed
  const status = (error as { status?: unknown })?.status;
  return typeof status === "number" && (status >= 500 || status === 401 || status === 408 || status === 429);
}

export interface RemoteFiles {
  /** Upload `file` under the id given; `name` for files that are not pictures. */
  upload(file: Blob, name: string | undefined, id: string): Promise<unknown>;
  download(id: string): Promise<Blob>;
}

/**
 * Send this workspace's waiting uploads. Stops at the first one that still
 * cannot go; drops those the server refuses for good. One tab at a time.
 * Returns how many are left.
 */
export async function flushUploads(workspaceId: string, remote: RemoteFiles): Promise<number> {
  const run = async () => {
    const waiting = await pendingUploads(workspaceId);
    for (const [i, p] of waiting.entries()) {
      const blob = await cached(p.src);
      if (blob) {
        try {
          await remote.upload(blob, p.name, p.id);
        } catch (e) {
          if (worthRetrying(e)) return waiting.length - i;
          console.warn(`doctree: gave up uploading ${p.name ?? p.src}`, e);
        }
      }
      await unqueue(p.src);
    }
    return 0;
  };
  const locks = typeof navigator !== "undefined" ? navigator.locks : undefined;
  if (!locks) return run();
  return locks.request(`doctree.uploads.${workspaceId}`, { ifAvailable: true }, (lock) => (lock ? run() : -1));
}

/**
 * Keep sending this workspace's waiting uploads: now, whenever the device
 * comes online, and every minute while some wait. Returns a stop function.
 */
export function startUploads(workspaceId: string, remote: RemoteFiles): () => void {
  let stopped = false;
  let running = false;
  const go = async () => {
    if (stopped || running) return;
    running = true;
    try {
      await flushUploads(workspaceId, remote);
    } catch (e) {
      console.warn("doctree: sending waiting uploads", e);
    } finally {
      running = false;
    }
  };
  void go();
  const timer = setInterval(go, 60_000);
  window.addEventListener("online", go);
  wake.set(workspaceId, go);
  return () => {
    stopped = true;
    clearInterval(timer);
    window.removeEventListener("online", go);
    wake.delete(workspaceId);
  };
}

/** Per workspace, how to send waiting uploads right away (a new one just queued). */
const wake = new Map<string, () => void>();

/** One object URL per file for the life of the tab. */
const urls = new Map<string, Promise<string>>();

/**
 * @param workspaceId files are addressed within this workspace
 * @param remote upload and download for cloud workspaces; absent for device-only ones
 */
export function fileHandler(workspaceId: string, remote?: RemoteFiles): FileHandler {
  const prefix = `${FILE_SCHEME}${workspaceId}/`;
  /**
   * Keep a file on this device and, for cloud workspaces, upload it, now or
   * (offline) later. Fails only when the server refuses the file.
   */
  const store = async (file: File, name?: string) => {
    const id = crypto.randomUUID();
    const src = prefix + id;
    await keep(src, file);
    if (remote) {
      try {
        await remote.upload(file, name, id);
      } catch (e) {
        if (!worthRetrying(e)) {
          await forget(src);
          throw e;
        }
        await queueUpload({ src, workspaceId, id, name });
        setTimeout(() => wake.get(workspaceId)?.(), 5_000);
      }
    }
    urls.set(src, Promise.resolve(URL.createObjectURL(file)));
    return { src };
  };
  return {
    accept: "image/png,image/jpeg,image/gif,image/webp,image/avif",
    upload: (file) => store(file),
    uploadFile: (file) => store(file, file.name),
    resolve(src) {
      if (!src.startsWith(FILE_SCHEME)) return src;
      let url = urls.get(src);
      if (!url) {
        url = (async () => {
          let blob = await cached(src);
          if (!blob) {
            // A file of this workspace that this device has not seen yet.
            if (!remote || !src.startsWith(prefix)) throw new Error("file not available");
            blob = await remote.download(src.slice(prefix.length));
            await keep(src, blob);
          }
          return URL.createObjectURL(blob);
        })();
        // A failed fetch (offline) may succeed later: do not remember it.
        url.catch(() => urls.delete(src));
        urls.set(src, url);
      }
      return url;
    },
  };
}
