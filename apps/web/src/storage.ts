import { invoke } from "@tauri-apps/api/core";
import { IdbDocStore, type DocStore } from "@doctree/sync";

/** True inside the Tauri desktop / mobile shell. */
export const inTauri = typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;

/** Desktop and mobile: SQLite in the Rust shell, bytes sent as raw IPC bodies. */
class TauriDocStore implements DocStore {
  async load(oid: string): Promise<Uint8Array[]> {
    const buf = new Uint8Array(await invoke<ArrayBuffer>("doc_load", { oid }));
    const view = new DataView(buf.buffer, buf.byteOffset, buf.byteLength);
    const out: Uint8Array[] = [];
    for (let at = 0; at + 4 <= buf.length; ) {
      const len = view.getUint32(at, true);
      out.push(buf.slice(at + 4, at + 4 + len));
      at += 4 + len;
    }
    return out;
  }
  async append(oid: string, update: Uint8Array): Promise<void> {
    await invoke("doc_append", update, { headers: { "x-oid": oid } });
  }
  async compact(oid: string, state: Uint8Array): Promise<void> {
    await invoke("doc_compact", state, { headers: { "x-oid": oid } });
  }
  async remove(oid: string): Promise<void> {
    await invoke("doc_remove", { oid });
  }
}

export function createStore(): DocStore {
  return inTauri ? new TauriDocStore() : new IdbDocStore("doctree");
}
