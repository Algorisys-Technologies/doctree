import { invoke } from "@tauri-apps/api/core";
import { IdbDocStore, type DocStore, type StoredUpdate } from "@doctree/sync";

/** True inside the Tauri desktop / mobile shell. */
export const inTauri = typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;

/** Desktop and mobile: SQLite in the Rust shell, bytes sent as raw IPC bodies. */
class TauriDocStore implements DocStore {
  /** Rows come framed as `[i64 LE key][u32 LE length][bytes]...`. */
  async load(oid: string): Promise<StoredUpdate[]> {
    const buf = new Uint8Array(await invoke<ArrayBuffer>("doc_load", { oid }));
    const view = new DataView(buf.buffer, buf.byteOffset, buf.byteLength);
    const out: StoredUpdate[] = [];
    for (let at = 0; at + 12 <= buf.length; ) {
      const key = Number(view.getBigInt64(at, true));
      const len = view.getUint32(at + 8, true);
      out.push({ key, data: buf.slice(at + 12, at + 12 + len) });
      at += 12 + len;
    }
    return out;
  }
  async append(oid: string, update: Uint8Array): Promise<number> {
    return invoke<number>("doc_append", update, { headers: { "x-oid": oid } });
  }
  async compact(oid: string, state: Uint8Array, replaces: number[]): Promise<number> {
    return invoke<number>("doc_compact", state, { headers: { "x-oid": oid, "x-replaces": replaces.join(",") } });
  }
  async remove(oid: string): Promise<void> {
    await invoke("doc_remove", { oid });
  }
}

export function createStore(): DocStore {
  return inTauri ? new TauriDocStore() : new IdbDocStore("doctree");
}
