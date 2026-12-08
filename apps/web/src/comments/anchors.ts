import type { EditorState } from "prosemirror-state";
import { absolutePositionToRelativePosition, relativePositionToAbsolutePosition, ySyncPluginKey } from "y-prosemirror";
import * as Y from "yjs";

/**
 * Where a comment sits in a page: two Yjs relative positions, so the range
 * follows the text as anyone edits it. They are hex strings, as the server
 * stores them.
 */
export interface Anchor {
  start: string;
  end: string;
}

interface SyncState {
  doc: Y.Doc;
  type: Y.XmlFragment;
  binding: { mapping: Map<Y.AbstractType<unknown>, unknown> };
}

function sync(state: EditorState): SyncState | null {
  const s = ySyncPluginKey.getState(state) as SyncState | undefined;
  return s?.binding ? s : null;
}

export const toHex = (bytes: Uint8Array) => Array.from(bytes, (b) => b.toString(16).padStart(2, "0")).join("");

export function fromHex(hex: string): Uint8Array | null {
  if (hex.length % 2 !== 0 || /[^0-9a-f]/i.test(hex)) return null;
  const out = new Uint8Array(hex.length / 2);
  for (let i = 0; i < out.length; i++) out[i] = parseInt(hex.slice(i * 2, i * 2 + 2), 16);
  return out;
}

/** The anchor of `from`–`to` in an editor bound to a Yjs doc. */
export function anchorOf(state: EditorState, from: number, to: number): Anchor | null {
  const s = sync(state);
  if (!s) return null;
  const rel = (pos: number) =>
    toHex(Y.encodeRelativePosition(absolutePositionToRelativePosition(pos, s.type, s.binding.mapping as never)));
  return { start: rel(from), end: rel(to) };
}

/**
 * Where an anchor is now; null when its text is gone. `state` gives the Yjs
 * binding (the same object in every state of an editor), `doc` the document.
 */
export function resolveAnchor(state: EditorState, anchor: Anchor, doc = state.doc): { from: number; to: number } | null {
  const s = sync(state);
  if (!s) return null;
  const abs = (hex: string) => {
    const bytes = fromHex(hex);
    if (!bytes) return null;
    try {
      return relativePositionToAbsolutePosition(s.doc, s.type, Y.decodeRelativePosition(bytes), s.binding.mapping as never);
    } catch {
      return null;
    }
  };
  const from = abs(anchor.start);
  const to = abs(anchor.end);
  if (from === null || to === null || to <= from) return null;
  const size = doc.content.size;
  if (from < 0 || to > size) return null;
  return { from, to };
}
