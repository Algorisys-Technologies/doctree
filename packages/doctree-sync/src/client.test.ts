import { describe, expect, test } from "bun:test";
import { Awareness } from "y-protocols/awareness";
import * as Y from "yjs";
import { SyncClient, type SyncStatus } from "./client";
import { MemoryDirtyStore } from "./dirty";
import { bytesToUuid, decodeFrame, encodeFrame, uuidToBytes, type Frame } from "./proto";

/** An in-memory server that speaks the protocol, standing in for crates/doctree-server. */
class FakeServer {
  /** Swallow frames without closing sockets, like a network that died quietly. */
  blackhole = false;
  docs = new Map<string, Y.Doc>();
  sockets = new Set<FakeSocket>();
  online = true;
  seq = 0;
  validToken = "good";
  /** Frame types received, in order. */
  received: string[] = [];

  doc(oid: string) {
    let d = this.docs.get(oid);
    if (!d) this.docs.set(oid, (d = new Y.Doc()));
    return d;
  }
  /** Simulate the network dropping every socket. */
  dropAll() {
    for (const s of [...this.sockets]) s.serverClose(1006);
  }
  frame(s: FakeSocket, f: Frame) {
    s.deliver(encodeFrame(f));
  }
  receive(s: FakeSocket, f: Frame) {
    if (!s.authed) {
      if (f.type === "hello" && f.accessToken === this.validToken) {
        s.authed = true;
        this.frame(s, { type: "notice", level: 0, code: "ready", message: "" });
      } else s.serverClose(4401);
      return;
    }
    this.received.push(f.type);
    if (f.type === "syncBatch") {
      for (const r of f.requests) this.receive(s, { type: "syncRequest", ...r });
      return;
    }
    if (!("oid" in f)) return;
    const oid = bytesToUuid(f.oid);
    const doc = this.doc(oid);
    switch (f.type) {
      case "syncRequest":
        s.attached.add(oid);
        this.frame(s, { type: "update", oid: f.oid, kind: f.kind, seq: this.seq, update: Y.encodeStateAsUpdate(doc, f.stateVector) });
        this.frame(s, { type: "syncRequest", oid: f.oid, kind: f.kind, stateVector: Y.encodeStateVector(doc) });
        break;
      case "update":
        Y.applyUpdate(doc, f.update);
        this.seq++;
        this.frame(s, { type: "ack", oid: f.oid, seq: this.seq });
        for (const o of this.sockets) if (o !== s && o.attached.has(oid)) this.frame(o, { ...f, seq: this.seq });
        break;
      case "awareness":
        for (const o of this.sockets) if (o !== s && o.attached.has(oid)) this.frame(o, f);
        break;
      case "detach":
        s.attached.delete(oid);
        break;
    }
  }
}

let server: FakeServer;

class FakeSocket {
  readyState = 0;
  binaryType = "blob";
  authed = false;
  attached = new Set<string>();
  onopen: (() => void) | null = null;
  onmessage: ((e: { data: ArrayBuffer }) => void) | null = null;
  onclose: ((e: { code: number }) => void) | null = null;
  constructor(public url: string) {
    const s = server;
    queueMicrotask(() => {
      if (!s.online) return this.serverClose(1006);
      s.sockets.add(this);
      this.readyState = 1;
      this.onopen?.();
    });
  }
  send(bytes: Uint8Array) {
    if (server.blackhole) return;
    const frame = decodeFrame(bytes);
    if (frame) queueMicrotask(() => this.readyState === 1 && server.receive(this, frame));
  }
  deliver(bytes: Uint8Array) {
    queueMicrotask(() => this.readyState === 1 && this.onmessage?.({ data: bytes.slice().buffer }));
  }
  serverClose(code: number) {
    if (this.readyState === 3) return;
    this.readyState = 3;
    server.sockets.delete(this);
    queueMicrotask(() => this.onclose?.({ code }));
  }
  close() {
    this.serverClose(1000);
  }
}

const tick = () => new Promise((r) => setTimeout(r, 5));
async function until(check: () => boolean, ms = 1000) {
  const end = Date.now() + ms;
  while (!check()) {
    if (Date.now() > end) throw new Error("timed out");
    await tick();
  }
}

function client(token: () => Promise<string | null> = async () => "good", dirty = new MemoryDirtyStore()) {
  const statuses: SyncStatus[] = [];
  const c = new SyncClient({
    url: "ws://test",
    token,
    dirty,
    WebSocket: FakeSocket as unknown as typeof WebSocket,
    minDelay: 1,
    maxDelay: 5,
    ackTimeout: 50,
    onStatus: (s) => statuses.push(s),
  });
  return { c, statuses, dirty };
}

const OID = "0b6f1c9e-3c1d-4a7e-9d2f-5e8b7a6c4d3e";
const text = (d: Y.Doc) => d.getText("t").toString();

describe("SyncClient", () => {
  test("two clients converge and acknowledged docs leave the dirty set", async () => {
    server = new FakeServer();
    server.doc(OID).getText("t").insert(0, "server ");
    const a = client();
    const b = client();
    const da = new Y.Doc();
    const db = new Y.Doc();
    const { synced } = a.c.attach(OID, 3, da);
    b.c.attach(OID, 3, db);
    await synced;
    expect(text(da)).toBe("server ");

    da.getText("t").insert(7, "and a");
    expect(a.dirty.all().has(OID)).toBe(true);
    await until(() => text(db) === "server and a");
    await until(() => !a.dirty.all().has(OID));
    expect(a.c.status).toBe("online");
    a.c.close();
    b.c.close();
  });

  test("a doc detached before its acks arrive still leaves the dirty set", async () => {
    server = new FakeServer();
    const a = client();
    const docs = Array.from({ length: 50 }, (_, i) => {
      const d = new Y.Doc();
      const oid = `0b6f1c9e-3c1d-4a7e-9d2f-${String(i).padStart(12, "0")}`;
      const h = a.c.attach(oid, 5, d);
      return { d, oid, h };
    });
    await Promise.all(docs.map((x) => x.h.synced));
    // Write and close at once, as an import does.
    for (const x of docs) {
      x.d.getText("t").insert(0, x.oid);
      x.h.detach();
    }
    expect(a.dirty.all().size).toBe(50);
    await until(() => a.dirty.all().size === 0);
    for (const x of docs) expect(text(server.doc(x.oid))).toBe(x.oid);
    a.c.close();
  });

  test("a doc opened again while acks for its earlier copy are due keeps the connection", async () => {
    server = new FakeServer();
    const a = client();
    const first = new Y.Doc();
    const h = a.c.attach(OID, 5, first);
    await h.synced;
    first.getText("t").insert(0, "x");
    h.detach();
    const again = new Y.Doc();
    Y.applyUpdate(again, Y.encodeStateAsUpdate(first));
    await a.c.attach(OID, 5, again).synced;
    await until(() => !a.dirty.all().has(OID));
    // Longer than ackTimeout (50 ms): nothing is waiting, so nothing is dropped.
    await new Promise((r) => setTimeout(r, 150));
    expect(a.statuses.filter((s) => s === "connecting").length).toBe(0);
    expect(a.c.status).toBe("online");
    a.c.close();
  });

  test("edits made offline reach the server after reconnecting", async () => {
    server = new FakeServer();
    const a = client();
    const da = new Y.Doc();
    await a.c.attach(OID, 3, da).synced;

    server.online = false;
    server.dropAll();
    await until(() => a.c.status === "connecting");
    da.getText("t").insert(0, "offline edit");
    await tick();
    expect(text(server.doc(OID))).toBe("");
    expect(a.dirty.all().get(OID)).toBe(3);

    server.online = true;
    a.c.reconnectNow();
    await until(() => text(server.doc(OID)) === "offline edit");
    await until(() => !a.dirty.all().has(OID));
    a.c.close();
  });

  test("a connection that stops acknowledging is replaced, and the edit still lands", async () => {
    server = new FakeServer();
    const a = client();
    const da = new Y.Doc();
    await a.c.attach(OID, 3, da).synced;
    const first = [...server.sockets][0];

    server.blackhole = true; // the socket stays "open" but nothing gets through
    da.getText("t").insert(0, "sent into the void");
    await tick();
    server.blackhole = false;
    await until(() => text(server.doc(OID)) === "sent into the void");
    expect(server.sockets.has(first!)).toBe(false);
    await a.c.whenAcked(OID);
    a.c.close();
  });

  test("a doc attached after an earlier session syncs its leftover edits", async () => {
    server = new FakeServer();
    const dirty = new MemoryDirtyStore();
    // An earlier session edited the doc offline and quit: its update is only local.
    const local = new Y.Doc();
    local.getText("t").insert(0, "from last time");
    dirty.add(OID, 3);

    const a = client(async () => "good", dirty);
    expect([...a.c.pendingDocs().keys()]).toEqual([OID]);
    a.c.attach(OID, 3, local);
    await a.c.whenAcked(OID);
    expect(text(server.doc(OID))).toBe("from last time");
    expect(a.c.pendingDocs().size).toBe(0);
    a.c.close();
  });

  test("presence is relayed, and dropped when the connection goes", async () => {
    server = new FakeServer();
    const a = client();
    const b = client();
    const [da, db] = [new Y.Doc(), new Y.Doc()];
    const [wa, wb] = [new Awareness(da), new Awareness(db)];
    await a.c.attach(OID, 3, da, wa).synced;
    await b.c.attach(OID, 3, db, wb).synced;
    wa.setLocalStateField("user", { name: "Ann" });
    await until(() => (wb.getStates().get(wa.clientID) as { user?: { name: string } } | undefined)?.user?.name === "Ann");

    server.online = false;
    server.dropAll();
    await until(() => !wb.getStates().has(wa.clientID));
    a.c.close();
    b.c.close();
  });

  test("a refused token is refreshed once; no token means sign in again", async () => {
    server = new FakeServer();
    let calls = 0;
    const a = client(async () => (++calls === 1 ? "stale" : "good"));
    await until(() => a.c.status === "online");
    expect(calls).toBe(2);
    a.c.close();

    const b = client(async () => null);
    await until(() => b.c.status === "unauthorized");
    b.c.close();

    // A failed refresh (no network) is not a sign-out: it retries.
    let tries = 0;
    const c = client(async () => {
      if (++tries < 3) throw new Error("offline");
      return "good";
    });
    await until(() => c.c.status === "online");
    expect(c.statuses).not.toContain("unauthorized");
    c.c.close();
  });

  test("docs attached together sync in one batch, edits made at once included", async () => {
    server = new FakeServer();
    for (let i = 0; i < 3; i++) server.doc(`00000000-0000-4000-8000-00000000000${i}`).getMap("m").set("from", "server");
    const { c } = client();
    await until(() => c.status === "online");
    const docs = [0, 1, 2].map(() => new Y.Doc());
    const handles = docs.map((d, i) => c.attach(`00000000-0000-4000-8000-00000000000${i}`, 5, d));
    docs[0]!.getMap("m").set("local", "edit"); // before the batch goes out
    await Promise.all(handles.map((h) => h.synced));
    await until(() => server.doc("00000000-0000-4000-8000-000000000000").getMap("m").get("local") === "edit");
    expect(server.received.filter((t) => t === "syncBatch").length).toBe(1);
    expect(server.received.filter((t) => t === "syncRequest").length).toBe(3); // the batch's, unpacked
    expect(docs.map((d) => d.getMap("m").get("from"))).toEqual(["server", "server", "server"]);
    c.close();
  });

  test("changed frames reach onChanged, with the page or null", async () => {
    server = new FakeServer();
    const seen: Array<{ oid: string | null; topic: number }> = [];
    const c = new SyncClient({
      url: "ws://test",
      token: async () => "good",
      WebSocket: FakeSocket as unknown as typeof WebSocket,
      onChanged: (change) => seen.push(change),
    });
    await until(() => c.status === "online");
    const socket = [...server.sockets][0]!;
    server.frame(socket, { type: "changed", oid: uuidToBytes(OID), topic: 1 });
    server.frame(socket, { type: "changed", oid: new Uint8Array(0), topic: 2 });
    await until(() => seen.length === 2);
    expect(seen).toEqual([
      { oid: OID, topic: 1 },
      { oid: null, topic: 2 },
    ]);
    c.close();
  });
});
