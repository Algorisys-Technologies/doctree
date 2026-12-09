/** Test helpers: ZIP files made in memory. */

/** A ZIP of these files: deflated where asked (CRCs are left 0: the reader does not check them). */
export async function makeZip(files: Array<{ path: string; data: string | Uint8Array; deflate?: boolean; claim?: number }>): Promise<Uint8Array> {
  const enc = new TextEncoder();
  const locals: Uint8Array[] = [];
  const dir: Uint8Array[] = [];
  let offset = 0;
  for (const f of files) {
    const raw = typeof f.data === "string" ? enc.encode(f.data) : f.data;
    const packed = f.deflate
      ? new Uint8Array(await new Response(new Blob([raw as BlobPart]).stream().pipeThrough(new CompressionStream("deflate-raw"))).arrayBuffer())
      : raw;
    const name = enc.encode(f.path);
    const h = new DataView(new ArrayBuffer(30));
    h.setUint32(0, 0x04034b50, true);
    h.setUint16(6, 0x800, true);
    h.setUint16(8, f.deflate ? 8 : 0, true);
    h.setUint32(18, packed.length, true);
    h.setUint32(22, f.claim ?? raw.length, true);
    h.setUint16(26, name.length, true);
    const c = new DataView(new ArrayBuffer(46));
    c.setUint32(0, 0x02014b50, true);
    c.setUint16(8, 0x800, true);
    c.setUint16(10, f.deflate ? 8 : 0, true);
    c.setUint32(20, packed.length, true);
    c.setUint32(24, f.claim ?? raw.length, true);
    c.setUint16(28, name.length, true);
    c.setUint32(42, offset, true);
    locals.push(new Uint8Array(h.buffer), name, packed);
    dir.push(new Uint8Array(c.buffer), name);
    offset += 30 + name.length + packed.length;
  }
  const dirSize = dir.reduce((n, d) => n + d.length, 0);
  const e = new DataView(new ArrayBuffer(22));
  e.setUint32(0, 0x06054b50, true);
  e.setUint16(8, files.length, true);
  e.setUint16(10, files.length, true);
  e.setUint32(12, dirSize, true);
  e.setUint32(16, offset, true);
  const parts = [...locals, ...dir, new Uint8Array(e.buffer)];
  const out = new Uint8Array(parts.reduce((n, p) => n + p.length, 0));
  let at = 0;
  for (const p of parts) out.set(p, at), (at += p.length);
  return out;
}

