import "fake-indexeddb/auto";
import { describe, expect, test } from "bun:test";
import { ApiError } from "./api";
import { fileHandler, flushUploads, pendingUploads, worthRetrying, type RemoteFiles } from "./files";

/** A server that can be up or down, and refuses what `refuse` says. */
function server(refuse?: (name?: string) => ApiError | null) {
  const stored = new Map<string, Blob>();
  let up = true;
  const remote: RemoteFiles = {
    async upload(file, name, id) {
      if (!up) throw new TypeError("Failed to fetch");
      const no = refuse?.(name);
      if (no) throw no;
      stored.set(id, file);
      return id;
    },
    async download(id) {
      const b = stored.get(id);
      if (!b) throw new ApiError(404, "file_not_found", "No such file.");
      return b;
    },
  };
  return { remote, stored, down: () => (up = false), back: () => (up = true) };
}

const file = (name: string, text = "hello") => new File([text], name, { type: "text/plain" });

describe("uploads", () => {
  test("what is worth trying again", () => {
    expect(worthRetrying(new TypeError("Failed to fetch"))).toBe(true);
    expect(worthRetrying(new ApiError(503, "unavailable", ""))).toBe(true);
    expect(worthRetrying(new ApiError(401, "unauthorized", ""))).toBe(true);
    expect(worthRetrying(new ApiError(413, "too_large", ""))).toBe(false);
    expect(worthRetrying(new ApiError(403, "forbidden", ""))).toBe(false);
  });

  test("online, a file is uploaded under the id in its src", async () => {
    const s = server();
    const { src } = await fileHandler("ws-a", s.remote).uploadFile!(file("a.txt"));
    expect(src.startsWith("doctree-file:ws-a/")).toBe(true);
    expect(s.stored.has(src.split("/").pop()!)).toBe(true);
    expect(await pendingUploads("ws-a")).toEqual([]);
  });

  test("offline, the file goes in at once and uploads later", async () => {
    const s = server();
    s.down();
    const handler = fileHandler("ws-b", s.remote);
    const { src } = await handler.uploadFile!(file("notes.txt", "later"));
    const id = src.split("/").pop()!;
    expect(s.stored.size).toBe(0);
    expect((await pendingUploads("ws-b")).map((p) => [p.id, p.name])).toEqual([[id, "notes.txt"]]);
    // Still down: it waits.
    expect(await flushUploads("ws-b", s.remote)).toBe(1);
    s.back();
    expect(await flushUploads("ws-b", s.remote)).toBe(0);
    expect(await s.stored.get(id)!.text()).toBe("later");
    expect(await pendingUploads("ws-b")).toEqual([]);
  });

  test("a refusal is reported, not queued; one met later drops the upload", async () => {
    const tooBig = new ApiError(413, "too_large", "Files can be at most 1 MB.");
    const s = server((name) => (name === "big.bin" ? tooBig : null));
    const handler = fileHandler("ws-c", s.remote);
    await expect(handler.uploadFile!(file("big.bin"))).rejects.toBe(tooBig);
    expect(await pendingUploads("ws-c")).toEqual([]);
    // Queued while offline, refused once back: dropped, and the rest still go.
    s.down();
    await handler.uploadFile!(file("big.bin"));
    await handler.uploadFile!(file("ok.txt"));
    s.back();
    expect(await flushUploads("ws-c", s.remote)).toBe(0);
    expect([...s.stored.values()].length).toBe(1);
    expect(await pendingUploads("ws-c")).toEqual([]);
  });
});
