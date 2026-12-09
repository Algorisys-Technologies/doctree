/** Every collaborative object is one Yjs doc of one of these kinds. Mirrors `CollabKind` in sync.proto. */
export const CollabKind = {
  Folder: 1,
  User: 2,
  Document: 3,
  Database: 4,
  Row: 5,
  /** A synced block's content, shown on any number of pages. */
  Block: 6,
} as const;
export type CollabKind = (typeof CollabKind)[keyof typeof CollabKind];

/** What a page in the tree shows. */
export type PageKind = "space" | "document" | "database";
