import * as Y from "yjs";

/** An update that changes nothing still has a header: 0 structs, 0 deletes. */
export const isEmptyUpdate = (u: Uint8Array) => u.length <= 2 && u.every((b) => b === 0);

/**
 * Whether `missing` (what we would send the server) tells it nothing new,
 * given `known`, the update the server just sent us.
 *
 * Yjs always puts a doc's whole delete set in the updates it encodes, so a doc
 * that ever had something deleted (any overwritten map value) would send its
 * deletions back on every sync. When `missing` has no content and the server's
 * own update already deleted everything it deletes, there is nothing to send.
 */
export function addsNothing(missing: Uint8Array, known: Uint8Array | undefined): boolean {
  if (isEmptyUpdate(missing)) return true;
  if (!known) return false;
  const ours = Y.decodeUpdate(missing);
  if (ours.structs.length) return false;
  const theirs = Y.decodeUpdate(known).ds.clients;
  for (const [client, items] of ours.ds.clients) {
    const have = merged(theirs.get(client) ?? []);
    for (const item of items) if (!covered(have, item.clock, item.len)) return false;
  }
  return true;
}

type Range = { clock: number; len: number };

/** Ranges sorted by clock, touching ones joined. */
function merged(items: Range[]): Range[] {
  const sorted = [...items].sort((a, b) => a.clock - b.clock);
  const out: Range[] = [];
  for (const r of sorted) {
    const last = out[out.length - 1];
    if (last && r.clock <= last.clock + last.len) last.len = Math.max(last.len, r.clock + r.len - last.clock);
    else out.push({ clock: r.clock, len: r.len });
  }
  return out;
}

function covered(ranges: Range[], clock: number, len: number): boolean {
  return ranges.some((r) => r.clock <= clock && clock + len <= r.clock + r.len);
}
