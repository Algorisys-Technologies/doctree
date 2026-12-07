import type { Node as PMNode, Schema } from "prosemirror-model";
import type { Command, Plugin, Transaction } from "prosemirror-state";

/**
 * Where a document lives. The editor asks the adapter for the starting
 * document, its plugins (history or a CRDT binding) and undo/redo.
 */
export interface StorageAdapter {
  readonly kind: string;
  /** The starting document; undefined means an empty one. */
  initialDoc(schema: Schema): PMNode | undefined;
  plugins(schema: Schema): Plugin[];
  undo: Command;
  redo: Command;
  /** True for transactions that came from elsewhere (remote edits); the ids plugin leaves them alone. */
  isRemote?(tr: Transaction): boolean;
  destroy?(): void;
}
