import { applyAwarenessUpdate, encodeAwarenessUpdate, removeAwarenessStates, type Awareness } from "y-protocols/awareness";
import * as Y from "yjs";
import { MemoryDirtyStore, type DirtyStore } from "./dirty";
import { addsNothing } from "./redundant";
import { bytesToUuid, decodeFrame, encodeFrame, uuidToBytes, type Frame } from "./proto";

/** Transaction origin for changes that came from the server, so they are not sent back. */
export const FROM_SERVER = Symbol("doctree-server");

export type SyncStatus =
  /** Connecting, or waiting to retry. */
  | "connecting"
  | "online"
  /** The server refused our credentials; the app should sign in again. */
  | "unauthorized"
  /** We are not a member of this workspace (any more). */
  | "forbidden"
  | "closed";

export interface SyncClientOptions {
  /** ws(s)://host/api/workspaces/<id>/sync */
  url: string;
  /**
   * A fresh access token, or null when the user must sign in again.
   * Throw (e.g. the network is down) to have the client retry later.
   */
  token(): Promise<string | null>;
  dirty?: DirtyStore;
  onStatus?(status: SyncStatus): void;
  /** Every notice but "ready"; info notices too (e.g. "tree_changed" for guests). */
  onNotice?(notice: { level: number; code: string; message: string }): void;
  /**
   * The server changed what we may do with a doc (guests). When reading is no
   * longer allowed the server has already closed the doc; the client stops
   * syncing it too.
   */
  onAccessChanged?(change: { oid: string; canRead: boolean; canWrite: boolean }): void;
  /**
   * Something kept outside the docs changed (`ChangedTopic`): a page's
   * comments (`oid` is the page), or our inbox (`oid` is null). Fetch it again.
   */
  onChanged?(change: { oid: string | null; topic: number }): void;
  /** For tests. */
  WebSocket?: typeof WebSocket;
  /** Reconnect delay bounds in ms. */
  minDelay?: number;
  maxDelay?: number;
  /**
   * A connection that leaves an update unacknowledged this long (ms) is taken
   * for dead and replaced. Networks often drop without closing the socket.
   */
  ackTimeout?: number;
}

interface Attached {
  oid: string;
  oidBytes: Uint8Array;
  kind: number;
  doc: Y.Doc;
  awareness?: Awareness;
  /** Updates sent and not yet acknowledged. */
  unacked: number;
  /** Its SyncRequest is waiting to go out: edits wait for the exchange, which carries them. */
  queued?: boolean;
  /** The server's last update, until its state vector follows (the sync exchange). */
  reply?: Uint8Array;
  /** Resolves once the first exchange with the server finished. */
  synced: Promise<void>;
  resolveSynced(): void;
  off(): void;
}


/** Most SyncRequests in one SyncBatch frame (the server takes up to 1000). */
const BATCH = 500;
/** How long (ms) a SyncRequest waits for others to go with it. */
const SYNC_WINDOW = 5;

/**
 * Keeps Yjs docs in step with the server over one WebSocket per workspace.
 *
 * Attaching a doc sends its state vector; the server sends back what we miss
 * and its own state vector, and we send what it misses. Afterwards every local
 * change is sent as it happens and every remote one applied. While offline,
 * changes stay in the doc (and in local storage); the exchange on reconnect
 * carries them over. A doc stays in the dirty store until the server has
 * acknowledged everything sent for it.
 */
export class SyncClient {
  private docs = new Map<string, Attached>();
  private socket: WebSocket | null = null;
  private ready = false;
  private closed = false;
  private attempt = 0;
  private retry: ReturnType<typeof setTimeout> | null = null;
  private _status: SyncStatus = "connecting";
  private dirty: DirtyStore;
  private WS: typeof WebSocket;
  private ackWaiters = new Map<string, Array<() => void>>();
  /**
   * Docs detached with updates still unacknowledged, and how many: their acks
   * still clean them. (An import writes thousands of rows and closes them at
   * once; their acks arrive after.)
   */
  private leaving = new Map<string, number>();
  /** Updates sent on this socket and not yet acknowledged, attached or not. */
  private waiting = 0;
  /** Docs whose SyncRequest goes out with the next batch (see `queueSync`). */
  private toSync: Attached[] = [];
  private syncTimer: ReturnType<typeof setTimeout> | null = null;
  private ackTimer: ReturnType<typeof setTimeout> | null = null;

  constructor(private opts: SyncClientOptions) {
    this.dirty = opts.dirty ?? new MemoryDirtyStore();
    this.WS = opts.WebSocket ?? WebSocket;
    void this.connect();
  }

  get status(): SyncStatus {
    return this._status;
  }

  private setStatus(s: SyncStatus) {
    if (s === this._status) return;
    this._status = s;
    this.opts.onStatus?.(s);
  }

  /** Docs with unacknowledged edits, from this session or an earlier one. */
  pendingDocs(): Map<string, number> {
    return this.dirty.all();
  }

  isAttached(oid: string): boolean {
    return this.docs.has(oid);
  }

  /** Resolves once the server has every edit made so far to `oid`. */
  whenAcked(oid: string): Promise<void> {
    if (!this.dirty.has(oid)) return Promise.resolve();
    return new Promise((resolve) => {
      const list = this.ackWaiters.get(oid) ?? [];
      list.push(resolve);
      this.ackWaiters.set(oid, list);
    });
  }

  private clean(oid: string) {
    this.dirty.delete(oid);
    const waiters = this.ackWaiters.get(oid);
    this.ackWaiters.delete(oid);
    waiters?.forEach((w) => w());
  }

  /**
   * Keep `doc` in sync until the returned function is called. `synced`
   * resolves after the first exchange with the server (never while offline).
   */
  attach(oid: string, kind: number, doc: Y.Doc, awareness?: Awareness): { synced: Promise<void>; detach(): void } {
    if (this.docs.has(oid)) throw new Error(`doc ${oid} is already attached`);
    let resolveSynced!: () => void;
    const synced = new Promise<void>((r) => (resolveSynced = r));
    const oidBytes = uuidToBytes(oid);

    const onUpdate = (update: Uint8Array, origin: unknown) => {
      if (origin === FROM_SERVER) return;
      this.dirty.add(oid, kind);
      if (this.ready && !entry.queued) this.sendUpdate(entry, update);
    };
    const onAwareness = (
      { added, updated, removed }: { added: number[]; updated: number[]; removed: number[] },
      origin: unknown,
    ) => {
      if (origin === FROM_SERVER || !this.ready || !awareness) return;
      const changed = [...added, ...updated, ...removed];
      this.send({ type: "awareness", oid: oidBytes, state: encodeAwarenessUpdate(awareness, changed) });
    };
    doc.on("update", onUpdate);
    awareness?.on("update", onAwareness);

    const entry: Attached = {
      oid,
      oidBytes,
      kind,
      doc,
      awareness,
      unacked: 0,
      synced,
      resolveSynced,
      off() {
        doc.off("update", onUpdate);
        awareness?.off("update", onAwareness);
      },
    };
    this.docs.set(oid, entry);
    // Acks still due for an earlier copy count for this one now.
    entry.unacked = this.leaving.get(oid) ?? 0;
    this.leaving.delete(oid);
    if (this.ready) this.queueSync(entry);

    return {
      synced,
      detach: () => {
        if (this.docs.get(oid) !== entry) return;
        entry.off();
        this.docs.delete(oid);
        if (entry.unacked > 0) this.leaving.set(oid, entry.unacked);
        if (this.ready) this.send({ type: "detach", oid: oidBytes });
      },
    };
  }

  /** Stop syncing and close the socket. Attached docs stay usable offline. */
  close() {
    this.closed = true;
    if (this.syncTimer) clearTimeout(this.syncTimer);
    this.syncTimer = null;
    this.toSync = [];
    this.clearAckTimer();
    if (this.retry) clearTimeout(this.retry);
    this.socket?.close(1000);
    this.socket = null;
    this.ready = false;
    for (const d of this.docs.values()) d.off();
    this.docs.clear();
    this.setStatus("closed");
  }

  /**
   * Give up on the current connection now and reconnect (e.g. the browser
   * went offline: the socket may never report it).
   */
  dropConnection() {
    const socket = this.socket;
    if (!socket) return;
    this.socket = null; // its late events are ignored from here on
    this.ready = false;
    this.clearAckTimer();
    try {
      socket.close(4000);
    } catch {
      /* already closing */
    }
    this.dropRemotePresence();
    if (!this.closed) this.scheduleRetry();
  }

  private clearAckTimer() {
    if (this.ackTimer) clearTimeout(this.ackTimer);
    this.ackTimer = null;
  }

  /** Watch for the oldest unacknowledged update; restart on every ack. */
  private armAckTimer() {
    this.clearAckTimer();
    if (this.waiting > 0) this.ackTimer = setTimeout(() => this.dropConnection(), this.opts.ackTimeout ?? 15_000);
  }

  /** Try now instead of waiting for the next retry (e.g. the browser came back online). */
  reconnectNow() {
    if (this.closed || this.socket) return;
    if (this.retry) clearTimeout(this.retry);
    this.retry = null;
    void this.connect();
  }

  private async connect() {
    if (this.closed) return;
    this.setStatus("connecting");
    let token: string | null;
    try {
      token = await this.opts.token();
    } catch {
      if (!this.closed) this.scheduleRetry();
      return;
    }
    if (this.closed) return;
    if (token === null) {
      this.setStatus("unauthorized");
      return;
    }
    let socket: WebSocket;
    try {
      socket = new this.WS(this.opts.url);
    } catch {
      this.scheduleRetry();
      return;
    }
    socket.binaryType = "arraybuffer";
    this.socket = socket;

    socket.onopen = () => this.send({ type: "hello", accessToken: token }, socket);
    socket.onmessage = (e: MessageEvent) => {
      if (this.socket !== socket || !(e.data instanceof ArrayBuffer)) return;
      let frame: Frame | null;
      try {
        frame = decodeFrame(new Uint8Array(e.data));
      } catch {
        return;
      }
      if (frame) this.receive(frame);
    };
    socket.onclose = (e: CloseEvent) => {
      if (this.socket !== socket) return;
      this.socket = null;
      this.ready = false;
      this.clearAckTimer();
      this.dropRemotePresence();
      if (this.closed) return;
      if (e.code === 4403) return this.setStatus("forbidden");
      // 4401: the token was refused. token() refreshes it; one quick retry.
      this.scheduleRetry(e.code === 4401 && this.attempt === 0 ? 0 : undefined);
    };
  }

  private scheduleRetry(delay?: number) {
    this.setStatus("connecting");
    const min = this.opts.minDelay ?? 500;
    const max = this.opts.maxDelay ?? 30_000;
    const backoff = Math.min(max, min * 2 ** this.attempt) * (0.5 + Math.random() / 2);
    this.attempt++;
    this.retry = setTimeout(() => {
      this.retry = null;
      void this.connect();
    }, delay ?? backoff);
  }

  private send(frame: Frame, socket = this.socket) {
    if (socket && socket.readyState === 1) socket.send(encodeFrame(frame));
  }

  /**
   * Ask for `d`'s sync soon. Docs attached within a few milliseconds of each
   * other (a database's rows as they come out of local storage, or every doc
   * after reconnecting) go out together in SyncBatch frames, which the server
   * reads from its database in one go.
   */
  private queueSync(d: Attached) {
    d.queued = true;
    this.toSync.push(d);
    if (this.toSync.length >= BATCH) this.flushSync();
    else if (!this.syncTimer) this.syncTimer = setTimeout(() => this.flushSync(), SYNC_WINDOW);
  }

  private flushSync() {
    if (this.syncTimer) clearTimeout(this.syncTimer);
    this.syncTimer = null;
    const all = this.toSync.filter((d) => this.docs.get(d.oid) === d);
    this.toSync = [];
    for (const d of all) d.queued = false;
    if (!this.ready) return; // sent again when the socket is ready
    if (all.length === 1) return this.sendSyncRequest(all[0]!);
    for (let i = 0; i < all.length; i += BATCH) {
      const part = all.slice(i, i + BATCH);
      this.send({
        type: "syncBatch",
        requests: part.map((d) => ({ oid: d.oidBytes, kind: d.kind, stateVector: Y.encodeStateVector(d.doc) })),
      });
      for (const d of part) this.sendPresence(d);
    }
  }

  private sendSyncRequest(d: Attached) {
    this.send({ type: "syncRequest", oid: d.oidBytes, kind: d.kind, stateVector: Y.encodeStateVector(d.doc) });
    this.sendPresence(d);
  }

  private sendPresence(d: Attached) {
    if (d.awareness?.getLocalState()) {
      this.send({ type: "awareness", oid: d.oidBytes, state: encodeAwarenessUpdate(d.awareness, [d.awareness.clientID]) });
    }
  }

  private sendUpdate(d: Attached, update: Uint8Array) {
    d.unacked++;
    this.waiting++;
    if (!this.ackTimer) this.armAckTimer();
    this.send({ type: "update", oid: d.oidBytes, kind: d.kind, seq: 0, update });
  }

  private receive(frame: Frame) {
    if (frame.type === "notice") {
      if (frame.code === "ready" && !this.ready) {
        this.ready = true;
        this.attempt = 0;
        this.setStatus("online");
        this.toSync = [];
        // Acks for the old socket will never come. Detached docs stay dirty,
        // and the app sends them again (pendingDocs).
        this.leaving.clear();
        this.waiting = 0;
        for (const d of this.docs.values()) {
          d.unacked = 0;
          this.queueSync(d);
        }
        this.armAckTimer();
      } else if (frame.code !== "ready") {
        this.opts.onNotice?.(frame);
      }
      return;
    }
    if (frame.type === "accessChanged") {
      const oid = bytesToUuid(frame.oid);
      const d = this.docs.get(oid);
      if (d && !frame.canRead) {
        d.off();
        this.docs.delete(oid);
        this.clean(oid); // nothing more can be sent for it
      }
      this.opts.onAccessChanged?.({ oid, canRead: frame.canRead, canWrite: frame.canWrite });
      return;
    }
    if (frame.type === "changed") {
      const oid = frame.oid.length === 16 ? bytesToUuid(frame.oid) : null;
      this.opts.onChanged?.({ oid, topic: frame.topic });
      return;
    }
    if (!("oid" in frame)) return;
    const oid = bytesToUuid(frame.oid);
    const d = this.docs.get(oid);
    if (!d) {
      // Detached while the frame was in flight; an ack still counts.
      const left = this.leaving.get(oid);
      if (frame.type === "ack" && left !== undefined) {
        this.waiting = Math.max(0, this.waiting - 1);
        this.armAckTimer();
        if (left > 1) this.leaving.set(oid, left - 1);
        else {
          this.leaving.delete(oid);
          this.clean(oid);
        }
      }
      return;
    }

    switch (frame.type) {
      case "update":
        Y.applyUpdate(d.doc, frame.update, FROM_SERVER);
        d.reply = frame.update;
        d.resolveSynced();
        break;
      case "syncRequest": {
        // The server's state vector: send whatever it is missing.
        const missing = Y.encodeStateAsUpdate(d.doc, frame.stateVector);
        const known = d.reply;
        d.reply = undefined;
        if (!addsNothing(missing, known)) this.sendUpdate(d, missing);
        else if (d.unacked === 0) this.clean(d.oid);
        break;
      }
      case "ack":
        if (d.unacked > 0) this.waiting = Math.max(0, this.waiting - 1);
        d.unacked = Math.max(0, d.unacked - 1);
        if (d.unacked === 0) this.clean(d.oid);
        this.armAckTimer();
        break;
      case "awareness":
        if (d.awareness) applyAwarenessUpdate(d.awareness, frame.state, FROM_SERVER);
        break;
    }
  }

  /** Other people's cursors are stale once we are offline. */
  private dropRemotePresence() {
    for (const d of this.docs.values()) {
      const aw = d.awareness;
      if (!aw) continue;
      const others = [...aw.getStates().keys()].filter((id) => id !== aw.clientID);
      if (others.length) removeAwarenessStates(aw, others, FROM_SERVER);
    }
  }
}
