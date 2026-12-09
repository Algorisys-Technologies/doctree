/**
 * Reading ZIP files (as Notion, Google and others export them), with the
 * browser's own inflater. Entries are read when asked for, so a large export
 * is not unpacked all at once. Zip64 is understood; encrypted entries are not.
 */

export interface ZipEntry {
  /** The path inside the archive, with "/" between folders. */
  path: string;
  /** Its size unpacked, as the archive says. */
  size: number;
  read(): Promise<Uint8Array>;
}

/** Unpacked bytes allowed in one archive (a guard against zip bombs). */
export const MAX_UNPACKED = 2 * 1024 * 1024 * 1024;

export class ZipError extends Error {}

const u16 = (v: DataView, at: number) => v.getUint16(at, true);
const u32 = (v: DataView, at: number) => v.getUint32(at, true);
const u64 = (v: DataView, at: number) => {
  const n = v.getBigUint64(at, true);
  if (n > BigInt(Number.MAX_SAFE_INTEGER)) throw new ZipError("This archive is too large.");
  return Number(n);
};

async function inflate(data: Uint8Array, size: number): Promise<Uint8Array> {
  const stream = new Blob([data as BlobPart]).stream().pipeThrough(new DecompressionStream("deflate-raw"));
  const out = new Uint8Array(await new Response(stream).arrayBuffer());
  // The archive says how big it is: more is not what it claims to be.
  if (out.length !== size) throw new ZipError("An entry of this archive is damaged.");
  return out;
}

export function readZip(bytes: Uint8Array): ZipEntry[] {
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  // The end record: within the last 64 KiB (and its own 22 bytes).
  let end = -1;
  for (let i = bytes.length - 22; i >= Math.max(0, bytes.length - 22 - 0xffff); i--) {
    if (u32(view, i) === 0x06054b50) {
      end = i;
      break;
    }
  }
  if (end < 0) throw new ZipError("This is not a ZIP file.");
  let count = u16(view, end + 10);
  let dirSize = u32(view, end + 12);
  let dirAt = u32(view, end + 16);
  if (count === 0xffff || dirSize === 0xffffffff || dirAt === 0xffffffff) {
    const locator = end - 20;
    if (locator < 0 || u32(view, locator) !== 0x07064b50) throw new ZipError("This ZIP file is damaged.");
    const z = u64(view, locator + 8);
    if (z + 56 > bytes.length || u32(view, z) !== 0x06064b50) throw new ZipError("This ZIP file is damaged.");
    count = u64(view, z + 32);
    dirSize = u64(view, z + 40);
    dirAt = u64(view, z + 48);
  }
  if (dirAt + dirSize > bytes.length) throw new ZipError("This ZIP file is damaged.");

  const decoder = new TextDecoder();
  const entries: ZipEntry[] = [];
  let total = 0;
  let at = dirAt;
  for (let n = 0; n < count; n++) {
    if (at + 46 > bytes.length || u32(view, at) !== 0x02014b50) throw new ZipError("This ZIP file is damaged.");
    const flags = u16(view, at + 8);
    const method = u16(view, at + 10);
    let packed = u32(view, at + 20);
    let size = u32(view, at + 24);
    const nameLen = u16(view, at + 28);
    const extraLen = u16(view, at + 30);
    const commentLen = u16(view, at + 32);
    let local = u32(view, at + 42);
    const path = decoder.decode(bytes.subarray(at + 46, at + 46 + nameLen)).replace(/\\/g, "/");
    // Zip64: the sizes and offset that did not fit, in this order.
    let x = at + 46 + nameLen;
    const extraEnd = x + extraLen;
    while (x + 4 <= extraEnd) {
      const id = u16(view, x);
      const len = u16(view, x + 2);
      if (id === 0x0001) {
        let p = x + 4;
        if (size === 0xffffffff) (size = u64(view, p)), (p += 8);
        if (packed === 0xffffffff) (packed = u64(view, p)), (p += 8);
        if (local === 0xffffffff) local = u64(view, p);
      }
      x += 4 + len;
    }
    at = extraEnd + commentLen;
    if (path.endsWith("/")) continue; // a folder
    if (flags & 1) throw new ZipError("This archive is encrypted: export it again without a password.");
    if (method !== 0 && method !== 8) throw new ZipError(`${path} is packed in a way this cannot read.`);
    total += size;
    if (total > MAX_UNPACKED) throw new ZipError("This archive unpacks to more than 2 GB: export it in parts.");
    const entryAt = local;
    const entryPacked = packed;
    const entrySize = size;
    entries.push({
      path,
      size,
      read: async () => {
        if (entryAt + 30 > bytes.length || u32(view, entryAt) !== 0x04034b50) throw new ZipError(`${path} is damaged.`);
        const start = entryAt + 30 + u16(view, entryAt + 26) + u16(view, entryAt + 28);
        const data = bytes.subarray(start, start + entryPacked);
        if (data.length !== entryPacked) throw new ZipError(`${path} is damaged.`);
        if (method === 0) return data;
        return inflate(data, entrySize);
      },
    });
  }
  return entries;
}

/**
 * The entries of an archive, looking inside archives it holds (Notion splits
 * big exports into a ZIP of ZIPs).
 */
export async function readZipDeep(bytes: Uint8Array): Promise<ZipEntry[]> {
  const entries = readZip(bytes);
  const inner = entries.filter((e) => /\.zip$/i.test(e.path));
  if (!inner.length) return entries;
  const out = entries.filter((e) => !/\.zip$/i.test(e.path));
  for (const z of inner) out.push(...readZip(await z.read()));
  return out;
}
