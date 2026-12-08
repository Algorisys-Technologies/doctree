/**
 * The sync protocol's wire format (crates/doctree-proto/proto/sync.proto),
 * encoded by hand. The messages are small and flat, so this beats a code
 * generator and a runtime dependency. `proto.test.ts` pins the bytes against
 * the Rust side's encoding.
 */

export type Frame =
  | { type: "syncRequest"; oid: Uint8Array; kind: number; stateVector: Uint8Array }
  | { type: "update"; oid: Uint8Array; kind: number; seq: number; update: Uint8Array }
  | { type: "awareness"; oid: Uint8Array; state: Uint8Array }
  | { type: "accessChanged"; oid: Uint8Array; canRead: boolean; canWrite: boolean }
  | { type: "notice"; level: number; code: string; message: string }
  | { type: "hello"; accessToken: string }
  | { type: "ack"; oid: Uint8Array; seq: number }
  | { type: "detach"; oid: Uint8Array }
  | { type: "syncBatch"; requests: Array<{ oid: Uint8Array; kind: number; stateVector: Uint8Array }> }
  | { type: "changed"; oid: Uint8Array; topic: number };

/** Envelope field number for each frame type. */
const FIELD = { syncRequest: 1, update: 2, awareness: 3, accessChanged: 4, notice: 5, hello: 6, ack: 7, detach: 8, syncBatch: 9, changed: 10 } as const;
const TYPE_OF = Object.fromEntries(Object.entries(FIELD).map(([k, v]) => [v, k])) as Record<number, Frame["type"]>;

export const NoticeLevel = { Info: 0, Warn: 1, Error: 2 } as const;
/** What a `changed` frame is about: a page's comments, or the reader's inbox. */
export const ChangedTopic = { Comments: 1, Inbox: 2 } as const;

const text = new TextEncoder();
const untext = new TextDecoder();

class Writer {
  private chunks: number[] = [];
  private parts: Uint8Array[] = [];

  varint(n: number) {
    // Numbers here are non-negative and below 2^53.
    while (n > 0x7f) {
      this.chunks.push((n % 128) | 0x80);
      n = Math.floor(n / 128);
    }
    this.chunks.push(n);
  }
  private flush() {
    if (this.chunks.length) {
      this.parts.push(Uint8Array.from(this.chunks));
      this.chunks = [];
    }
  }
  raw(bytes: Uint8Array) {
    this.flush();
    this.parts.push(bytes);
  }
  /** A varint field; proto3 leaves out zero values. */
  uint(field: number, n: number) {
    if (!n) return;
    this.varint(field << 3);
    this.varint(n);
  }
  bool(field: number, b: boolean) {
    this.uint(field, b ? 1 : 0);
  }
  /** A length-delimited field; proto3 leaves out empty ones unless `always`. */
  bytes(field: number, bytes: Uint8Array, always = false) {
    if (!bytes.length && !always) return;
    this.varint((field << 3) | 2);
    this.varint(bytes.length);
    this.raw(bytes);
  }
  string(field: number, s: string) {
    this.bytes(field, text.encode(s));
  }
  finish(): Uint8Array<ArrayBuffer> {
    this.flush();
    const out = new Uint8Array(this.parts.reduce((n, p) => n + p.length, 0));
    let at = 0;
    for (const p of this.parts) {
      out.set(p, at);
      at += p.length;
    }
    return out;
  }
}

function encodeBody(f: Frame): Uint8Array {
  const w = new Writer();
  switch (f.type) {
    case "syncRequest":
      w.bytes(1, f.oid);
      w.uint(2, f.kind);
      w.bytes(3, f.stateVector);
      break;
    case "update":
      w.bytes(1, f.oid);
      w.uint(2, f.kind);
      w.uint(3, f.seq);
      w.bytes(4, f.update);
      break;
    case "awareness":
      w.bytes(1, f.oid);
      w.bytes(2, f.state);
      break;
    case "accessChanged":
      w.bytes(1, f.oid);
      w.bool(2, f.canRead);
      w.bool(3, f.canWrite);
      break;
    case "notice":
      w.uint(1, f.level);
      w.string(2, f.code);
      w.string(3, f.message);
      break;
    case "hello":
      w.string(1, f.accessToken);
      break;
    case "ack":
      w.bytes(1, f.oid);
      w.uint(2, f.seq);
      break;
    case "detach":
      w.bytes(1, f.oid);
      break;
    case "syncBatch":
      for (const r of f.requests) w.bytes(1, encodeBody({ type: "syncRequest", ...r }), true);
      break;
    case "changed":
      w.bytes(1, f.oid);
      w.uint(2, f.topic);
      break;
  }
  return w.finish();
}

export function encodeFrame(f: Frame): Uint8Array<ArrayBuffer> {
  const w = new Writer();
  w.bytes(FIELD[f.type], encodeBody(f), true); // the oneof is present even when empty
  return w.finish();
}

class Reader {
  at = 0;
  constructor(private buf: Uint8Array) {}
  get done() {
    return this.at >= this.buf.length;
  }
  varint(): number {
    let n = 0;
    let mul = 1;
    for (;;) {
      if (this.at >= this.buf.length) throw new Error("truncated varint");
      const b = this.buf[this.at++]!;
      n += (b & 0x7f) * mul;
      if (b < 0x80) return n;
      mul *= 128;
      if (mul > 2 ** 56) throw new Error("varint too long");
    }
  }
  bytes(): Uint8Array {
    const len = this.varint();
    if (this.at + len > this.buf.length) throw new Error("truncated field");
    const out = this.buf.subarray(this.at, this.at + len);
    this.at += len;
    return out;
  }
  skip(wire: number) {
    if (wire === 0) this.varint();
    else if (wire === 2) this.bytes();
    else if (wire === 1) this.at += 8;
    else if (wire === 5) this.at += 4;
    else throw new Error(`unsupported wire type ${wire}`);
  }
  /** Read every field as [number, value]; varints as numbers, the rest as bytes. */
  *fields(): Generator<[number, number | Uint8Array]> {
    while (!this.done) {
      const key = this.varint();
      const field = Math.floor(key / 8);
      const wire = key & 7;
      if (wire === 0) yield [field, this.varint()];
      else if (wire === 2) yield [field, this.bytes()];
      else this.skip(wire);
    }
  }
}

const EMPTY = new Uint8Array(0);

function decodeBody(type: Frame["type"], buf: Uint8Array): Frame {
  if (type === "syncBatch") {
    const requests: Array<{ oid: Uint8Array; kind: number; stateVector: Uint8Array }> = [];
    for (const [field, value] of new Reader(buf).fields()) {
      if (field !== 1 || !(value instanceof Uint8Array)) continue;
      const r = decodeBody("syncRequest", value) as Extract<Frame, { type: "syncRequest" }>;
      requests.push({ oid: r.oid, kind: r.kind, stateVector: r.stateVector });
    }
    return { type, requests };
  }
  const v: Record<number, number | Uint8Array> = {};
  for (const [field, value] of new Reader(buf).fields()) v[field] = value;
  const b = (n: number) => (v[n] instanceof Uint8Array ? (v[n] as Uint8Array) : EMPTY);
  const u = (n: number) => (typeof v[n] === "number" ? (v[n] as number) : 0);
  const s = (n: number) => untext.decode(b(n));
  switch (type) {
    case "syncRequest":
      return { type, oid: b(1), kind: u(2), stateVector: b(3) };
    case "update":
      return { type, oid: b(1), kind: u(2), seq: u(3), update: b(4) };
    case "awareness":
      return { type, oid: b(1), state: b(2) };
    case "accessChanged":
      return { type, oid: b(1), canRead: u(2) === 1, canWrite: u(3) === 1 };
    case "notice":
      return { type, level: u(1), code: s(2), message: s(3) };
    case "hello":
      return { type, accessToken: s(1) };
    case "ack":
      return { type, oid: b(1), seq: u(2) };
    case "detach":
      return { type, oid: b(1) };
    case "changed":
      return { type, oid: b(1), topic: u(2) };
  }
  throw new Error(`unknown frame type ${type}`);
}

/** Decode one Envelope. Returns null for an envelope with an unknown body (a newer server). */
export function decodeFrame(buf: Uint8Array): Frame | null {
  let found: Frame | null = null;
  for (const [field, value] of new Reader(buf).fields()) {
    const type = TYPE_OF[field];
    if (type && value instanceof Uint8Array) found = decodeBody(type, value);
  }
  return found;
}

/** UUID string <-> the 16 bytes the protocol carries. */
export function uuidToBytes(id: string): Uint8Array {
  const hex = id.replace(/-/g, "");
  if (!/^[0-9a-f]{32}$/i.test(hex)) throw new Error(`not a UUID: ${id}`);
  const out = new Uint8Array(16);
  for (let i = 0; i < 16; i++) out[i] = parseInt(hex.slice(i * 2, i * 2 + 2), 16);
  return out;
}

export function bytesToUuid(b: Uint8Array): string {
  const h = Array.from(b, (x) => x.toString(16).padStart(2, "0")).join("");
  return `${h.slice(0, 8)}-${h.slice(8, 12)}-${h.slice(12, 16)}-${h.slice(16, 20)}-${h.slice(20)}`;
}
