/**
 * Block editor engine: framework-agnostic, built on ProseMirror (Phase 1).
 *
 * This package must not import anything from Doctree: it is meant to move into
 * zen-ui. Apps plug in their own block types, mentions and storage.
 */

/** Where the document lives. Adapters: `yjs` (collaborative) and `json` (plain). */
export interface StorageAdapter {
  readonly kind: string;
}

/** A block type the editor can show and insert (from the slash menu, markdown shortcuts, paste). */
export interface BlockSpec {
  /** Unique type name, e.g. "paragraph", "heading", "todo". */
  type: string;
  /** Words the slash menu matches on. */
  keywords?: string[];
}

/** Inline mentions (pages, people, dates…) are supplied by the app. */
export interface MentionProvider {
  trigger: string;
  search(query: string): Promise<Array<{ id: string; label: string }>>;
}
