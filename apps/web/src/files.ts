import type { FileHandler } from "@doctree/block-editor-core";

/**
 * Files in documents are saved as `doctree-file:<workspace>/<id>` and kept in
 * IndexedDB once seen, so pictures show offline. Device-only workspaces keep
 * them nowhere else; cloud workspaces upload them to the server.
 */
export const FILE_SCHEME = "doctree-file:";

const DB = "doctree-files";
const STORE = "files";

let opened: Promise<IDBDatabase> | null = null;
function db(): Promise<IDBDatabase> {
  opened ??= new Promise((resolve, reject) => {
    const req = indexedDB.open(DB, 1);
    req.onupgradeneeded = () => req.result.createObjectStore(STORE);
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

async function keep(src: string, blob: Blob): Promise<void> {
  const d = await db();
  await new Promise<void>((resolve, reject) => {
    const tx = d.transaction(STORE, "readwrite");
    tx.objectStore(STORE).put(blob, src);
    tx.oncomplete = () => resolve();
    tx.onerror = () => reject(tx.error);
  });
}

/** One object URL per file for the life of the tab. */
const urls = new Map<string, Promise<string>>();

/**
 * @param workspaceId files are addressed within this workspace
 * @param remote upload and download for cloud workspaces; absent for device-only ones
 */
export function fileHandler(
  workspaceId: string,
  remote?: { upload(file: File, name?: string): Promise<string>; download(id: string): Promise<Blob> },
): FileHandler {
  const prefix = `${FILE_SCHEME}${workspaceId}/`;
  /** Store a file (uploading it, for cloud workspaces) and keep it on this device. */
  const store = async (file: File, name?: string) => {
    const id = remote ? await remote.upload(file, name) : crypto.randomUUID();
    const src = prefix + id;
    await keep(src, file);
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
