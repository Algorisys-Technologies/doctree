import { describe, expect, test } from "bun:test";
import { bytesToUuid, decodeFrame, encodeFrame, uuidToBytes, type Frame } from "./proto";

const hex = (b: Uint8Array) => Array.from(b, (x) => x.toString(16).padStart(2, "0")).join("");

describe("sync wire format", () => {
  test("matches the Rust encoding byte for byte", () => {
    // Same frame and bytes as `wire_format_is_pinned` in crates/doctree-proto.
    const frame: Frame = { type: "update", oid: new Uint8Array(16).fill(1), kind: 3, seq: 300, update: Uint8Array.of(9, 8, 7) };
    expect(hex(encodeFrame(frame))).toBe("121c0a1001010101010101010101010101010101100318ac022203090807");
  });

  test("every frame type round-trips", () => {
    const oid = uuidToBytes("0b6f1c9e-3c1d-4a7e-9d2f-5e8b7a6c4d3e");
    const frames: Frame[] = [
      { type: "syncRequest", oid, kind: 1, stateVector: Uint8Array.of(0) },
      { type: "update", oid, kind: 5, seq: 2 ** 40, update: Uint8Array.of(1, 2) },
      { type: "awareness", oid, state: Uint8Array.of(4) },
      { type: "accessChanged", oid, canRead: true, canWrite: false },
      { type: "notice", level: 2, code: "bad_kind", message: "héllo" },
      { type: "hello", accessToken: "a.b.c" },
      { type: "ack", oid, seq: 7 },
      { type: "detach", oid },
    ];
    for (const f of frames) expect(decodeFrame(encodeFrame(f))).toEqual(f);
  });

  test("empty fields decode to defaults, and unknown bodies to null", () => {
    expect(decodeFrame(encodeFrame({ type: "notice", level: 0, code: "ready", message: "" }))).toEqual({
      type: "notice",
      level: 0,
      code: "ready",
      message: "",
    });
    expect(decodeFrame(Uint8Array.of(0x7a, 0x00))).toBeNull(); // field 15: not known yet
  });

  test("a changed frame carries a page (or nothing) and a topic", () => {
    const oid = Uint8Array.from({ length: 16 }, (_, i) => i);
    expect(decodeFrame(encodeFrame({ type: "changed", oid, topic: 1 }))).toEqual({ type: "changed", oid, topic: 1 });
    // 0x52 = field 10; inside, only the topic (an empty oid is left out).
    expect(Array.from(encodeFrame({ type: "changed", oid: new Uint8Array(0), topic: 2 }))).toEqual([0x52, 2, 0x10, 2]);
  });

  test("a sync batch is repeated SyncRequests in field 9", () => {
    const req = { oid: Uint8Array.of(1, 2), kind: 5, stateVector: Uint8Array.of(0) };
    const bytes = encodeFrame({ type: "syncBatch", requests: [req, { ...req, oid: Uint8Array.of(3) }] });
    // 0x4a = field 9, length-delimited; inside, 0x0a = field 1 (one request) twice.
    expect(Array.from(bytes)).toEqual([0x4a, 21, 0x0a, 9, 0x0a, 2, 1, 2, 0x10, 5, 0x1a, 1, 0, 0x0a, 8, 0x0a, 1, 3, 0x10, 5, 0x1a, 1, 0]);
    expect(decodeFrame(bytes)).toEqual({ type: "syncBatch", requests: [req, { ...req, oid: Uint8Array.of(3) }] });
  });

  test("uuids convert both ways", () => {
    const id = "0b6f1c9e-3c1d-4a7e-9d2f-5e8b7a6c4d3e";
    expect(bytesToUuid(uuidToBytes(id))).toBe(id);
    expect(() => uuidToBytes("nope")).toThrow();
  });
});
