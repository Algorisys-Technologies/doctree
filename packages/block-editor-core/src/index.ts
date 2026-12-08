/**
 * Block editor engine: framework-agnostic, built on ProseMirror.
 *
 * This package must not import anything from Doctree: it is meant to move into
 * zen-ui. Apps plug in their own block items, mentions and storage.
 * The Yjs adapter is a separate entry point: `@doctree/block-editor-core/yjs`.
 */
export { schema, BLOCK_TYPES, TEXT_BLOCKS, MAX_INDENT, isTextBlock, type BlockType } from "./schema";
export * from "./structure";
export * from "./commands";
export { idsPlugin, assignIds, type IdGenerator } from "./ids";
export { decorationsPlugin, type PlaceholderMessages } from "./decorations";
export { blockInputRules } from "./inputrules";
export { blockKeymap } from "./keymap";
export { blockNodeViews, type NodeViewMessages } from "./nodeviews";
export { slashPlugin, slashKey, closeSlash, removeSlashText, openSlash, type SlashState, type SlashOptions } from "./slash";
export { filesPlugin, uploadImages, uploadFiles, formatSize, ImageView, FileView, type FileHandler, type FileMessages } from "./files";
export { insertEmbed, EmbedView, type EmbedAttrs, type EmbedContext, type EmbedInstance, type EmbedRenderer, type EmbedMessages } from "./embeds";
export {
  TableView,
  tablePlugins,
  tableKey,
  cellAt,
  cellPos,
  createTable,
  insertTable,
  goToCell,
  cellEnter,
  exitTable,
  addRow,
  addColumn,
  deleteRow,
  deleteColumn,
  deleteTable,
  toggleHeaderRow,
  type CellRef,
  type TableMessages,
} from "./tables";
export {
  MathView,
  mathInputRules,
  mathKeymap,
  insertMathBlock,
  insertMathInline,
  editSelectedMath,
  type MathRenderer,
  type MathMessages,
} from "./math";
export {
  createColumns,
  insertColumns,
  insertColumn,
  insertColumnAt,
  removeColumnAt,
  deleteColumnsAt,
  backspaceColumn,
  MIN_COLUMNS,
  MAX_COLUMNS,
} from "./columns";
export { defaultBlockItems, filterBlockItems, type BlockItem } from "./blocks";
export { createBlockEditor, defaultMessages, type BlockEditor, type BlockEditorOptions, type EditorMessages } from "./editor";
export { jsonAdapter, type JSONDoc } from "./adapters/json";
export { toMarkdown, fromMarkdown, parseInline, type ToMarkdownOptions, type FromMarkdownOptions } from "./markdown";
export type { StorageAdapter } from "./adapters/types";
export {
  mentionPlugin,
  mentionKey,
  insertMention,
  openMention,
  closeMention,
  MentionView,
  type MentionItem,
  type MentionLook,
  type MentionOptions,
  type MentionState,
} from "./mentions";
