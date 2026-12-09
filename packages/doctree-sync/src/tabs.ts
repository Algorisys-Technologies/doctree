import { applyAwarenessUpdate, encodeAwarenessUpdate, removeAwarenessStates, type Awareness } from "y-protocols/awareness";
import * as Y from "yjs";

/** Transaction origin for changes relayed from another tab: not saved again, not relayed back. */
export const FROM_TAB = Symbol("doctree-tab");

/** What tabs say to each other. `to` addresses one tab; otherwise everyone listens. */
export type TabMessage =
  /** I have `oid` open; send me what I lack (and your state vector, so I can do the same). */
  | { t: "open"; from: string; oid: string; sv: Uint8Array }
  /** What `to` lacks of `oid`. With `sv`, `to` should answer with what we lack. */
  | { t: "diff"; from: string; to: string; oid: string; update: Uint8Array; sv?: Uint8Array; awareness?: Uint8Array }
  | { t: "update"; from: string; oid: string; update: Uint8Array }
  | { t: "awareness"; from: string; oid: string; update: Uint8Array }
  | { t: "close"; from: string; oid: string }
  /** The tab is going away. */
  | { t: "bye"; from: string }
  /** A new leader: everyone announce your open docs again. */
  | { t: "hello"; from: string }
  /** Anything app-level (status, "synced", "acked"...). */
  | { t: "app"; from: string; to?: string; data: unknown }
  /** Several messages posted in one tick, in order (opening a database opens a doc per row). */
  | { t: "batch"; from: string; messages: TabMessage[] };

/** The transport; a BroadcastChannel in browsers, a fake in tests. */
export interface TabPort {
  postMessage(msg: TabMessage): void;
  onmessage: ((ev: { data: TabMessage }) => void) | null;
  close(): void;
}

interface Entry {
  doc: Y.Doc;
  awareness?: Awareness;
  off(): void;
}

export interface TabChannelEvents {
  /** Another tab opened `oid` (or re-announced it). */
  onPeerOpen?(oid: string, tab: string): void;
  onPeerClose?(oid: string, tab: string): void;
  onPeerGone?(tab: string): void;
  /** A new leader asked for announcements (already re-sent for attached docs). */
  onHello?(tab: string): void;
  onApp?(data: unknown, from: string): void;
}

/**
 * Keeps the docs that several tabs of one browser have open in step. Every
 * edit and cursor change is relayed to the other tabs; a tab opening a doc
 * catches up from tabs that already have it, using the same state-vector
 * exchange the server uses.
 */
export class TabChannel {
  readonly id = crypto.randomUUID();
  private docs = new Map<string, Entry>();

  constructor(
    private port: TabPort,
    private events: TabChannelEvents = {},
  ) {
    port.onmessage = (ev) => this.receive(ev.data);
  }

  static broadcast(name: string, events?: TabChannelEvents): TabChannel | null {
    if (typeof BroadcastChannel === "undefined") return null;
    const channel = new TabChannel(new BroadcastChannel(name) as unknown as TabPort, events);
    // A closing tab takes its cursors with it and says goodbye.
    const onHide = (e: PageTransitionEvent) => {
      if (!e.persisted) channel.leave();
    };
    window.addEventListener("pagehide", onHide);
    channel.cleanup = () => window.removeEventListener("pagehide", onHide);
    return channel;
  }

  private cleanup = () => {};

  /** Remove our cursors and tell the others we are gone, keeping the docs. */
  leave() {
    for (const e of this.docs.values()) {
      if (e.awareness?.getLocalState()) removeAwarenessStates(e.awareness, [e.awareness.clientID], "tab-closed");
    }
    this.post({ t: "bye", from: this.id });
    this.flush(); // now: the tab is closing
  }

  setEvents(events: TabChannelEvents) {
    this.events = events;
  }

  has(oid: string): boolean {
    return this.docs.has(oid);
  }

  /** Relay `doc` (and its cursors) to and from other tabs until detached. */
  attach(oid: string, doc: Y.Doc, awareness?: Awareness): () => void {
    if (this.docs.has(oid)) throw new Error(`doc ${oid} is already shared with other tabs`);
    const onUpdate = (update: Uint8Array, origin: unknown) => {
      if (origin !== FROM_TAB) this.post({ t: "update", from: this.id, oid, update });
    };
    const onAwareness = ({ added, updated, removed }: { added: number[]; updated: number[]; removed: number[] }, origin: unknown) => {
      if (origin === FROM_TAB || !awareness) return;
      const update = encodeAwarenessUpdate(awareness, [...added, ...updated, ...removed]);
      this.post({ t: "awareness", from: this.id, oid, update });
    };
    doc.on("update", onUpdate);
    awareness?.on("update", onAwareness);
    const entry: Entry = {
      doc,
      awareness,
      off: () => {
        doc.off("update", onUpdate);
        awareness?.off("update", onAwareness);
      },
    };
    this.docs.set(oid, entry);
    this.announce(oid, doc);
    return () => {
      if (this.docs.get(oid) !== entry) return;
      entry.off();
      this.docs.delete(oid);
      this.post({ t: "close", from: this.id, oid });
    };
  }

  /** Ask a new leader's question: everyone re-announce. */
  hello() {
    this.post({ t: "hello", from: this.id });
  }

  app(data: unknown, to?: string) {
    this.post({ t: "app", from: this.id, to, data });
  }

  close() {
    this.cleanup();
    for (const e of this.docs.values()) e.off();
    this.docs.clear();
    this.post({ t: "bye", from: this.id });
    this.flush();
    this.port.onmessage = null;
    this.port.close();
  }

  private announce(oid: string, doc: Y.Doc) {
    this.post({ t: "open", from: this.id, oid, sv: Y.encodeStateVector(doc) });
  }

  /** Messages waiting for the end of this tick, to go as one. */
  private outbox: TabMessage[] = [];

  private post(msg: TabMessage) {
    if (this.outbox.push(msg) === 1) queueMicrotask(() => this.flush());
  }

  /** Send what waits: alone, or as one batch. */
  private flush() {
    const out = this.outbox;
    if (!out.length) return;
    this.outbox = [];
    try {
      this.port.postMessage(out.length === 1 ? out[0]! : { t: "batch", from: this.id, messages: out });
    } catch {
      /* the channel is closed: the tab is going away */
    }
  }

  private receive(m: TabMessage) {
    if (m.from === this.id) return;
    if (m.t === "batch") {
      for (const one of m.messages) this.receive(one);
      return;
    }
    if ("to" in m && m.to && m.to !== this.id) return;
    const entry = "oid" in m ? this.docs.get(m.oid) : undefined;
    switch (m.t) {
      case "open":
        if (entry) {
          const awareness = entry.awareness?.getStates().size
            ? encodeAwarenessUpdate(entry.awareness, [...entry.awareness.getStates().keys()])
            : undefined;
          this.post({
            t: "diff",
            from: this.id,
            to: m.from,
            oid: m.oid,
            update: Y.encodeStateAsUpdate(entry.doc, m.sv),
            sv: Y.encodeStateVector(entry.doc),
            awareness,
          });
        }
        this.events.onPeerOpen?.(m.oid, m.from);
        break;
      case "diff":
        if (!entry) break;
        Y.applyUpdate(entry.doc, m.update, FROM_TAB);
        if (m.awareness && entry.awareness) applyAwarenessUpdate(entry.awareness, m.awareness, FROM_TAB);
        if (m.sv) {
          const back = Y.encodeStateAsUpdate(entry.doc, m.sv);
          // An update that changes nothing is two zero bytes.
          if (back.length > 2) this.post({ t: "diff", from: this.id, to: m.from, oid: m.oid, update: back });
        }
        break;
      case "update":
        if (entry) Y.applyUpdate(entry.doc, m.update, FROM_TAB);
        break;
      case "awareness":
        if (entry?.awareness) applyAwarenessUpdate(entry.awareness, m.update, FROM_TAB);
        break;
      case "close":
        this.events.onPeerClose?.(m.oid, m.from);
        break;
      case "bye":
        this.events.onPeerGone?.(m.from);
        break;
      case "hello":
        for (const [oid, e] of this.docs) this.announce(oid, e.doc);
        this.events.onHello?.(m.from);
        break;
      case "app":
        this.events.onApp?.(m.data, m.from);
        break;
    }
  }
}

/**
 * Become the leader of `name` once no other tab is: `onLeader` runs then, and
 * the lock is held until the tab closes or `release` is called. `leadsNow`
 * says whether this tab led straight away. Without Web Locks every tab leads.
 */
export function electLeader(name: string, onLeader: () => void): { leadsNow: Promise<boolean>; release(): void } {
  const locks = typeof navigator !== "undefined" ? navigator.locks : undefined;
  if (!locks) {
    onLeader();
    return { leadsNow: Promise.resolve(true), release() {} };
  }
  let release!: () => void;
  const held = new Promise<void>((r) => (release = r));
  const abort = new AbortController();
  let answer!: (leads: boolean) => void;
  const leadsNow = new Promise<boolean>((r) => (answer = r));
  const lead = () => {
    onLeader();
    return held; // keep the lock until released or the tab closes
  };
  void locks
    .request(name, { ifAvailable: true }, (lock) => {
      answer(lock !== null);
      return lock ? lead() : undefined;
    })
    .then(() => {
      // Another tab leads: wait in line.
      if (abort.signal.aborted) return;
      return locks.request(name, { signal: abort.signal }, lead);
    })
    .catch(() => {
      /* aborted on release */
    });
  return {
    leadsNow,
    release() {
      abort.abort();
      release();
    },
  };
}
