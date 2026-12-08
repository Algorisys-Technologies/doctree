/** Solid binding of the block editor. No Doctree imports: destined for zen-ui. */
export { BlockEditor, type BlockEditorProps } from "./BlockEditor";
export { defaultSolidMessages, type BlockEditorMessages } from "./messages";
export {
  defaultBlockItems,
  jsonAdapter,
  type BlockItem,
  type BlockEditor as BlockEditorHandle,
  type StorageAdapter,
  type MentionItem,
  type MentionOptions,
} from "@doctree/block-editor-core";
