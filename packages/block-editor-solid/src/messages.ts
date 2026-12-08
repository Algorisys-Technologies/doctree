import { defaultMessages, type EditorMessages } from "@doctree/block-editor-core";

/** Every string the Solid editor shows. Override any subset through the `messages` prop. */
export interface BlockEditorMessages extends EditorMessages {
  slashEmpty: string;
  mentionEmpty: string;
  addBlock: string;
  blockMenu: string;
  turnInto: string;
  duplicate: string;
  delete: string;
  bold: string;
  italic: string;
  underline: string;
  strike: string;
  inlineCode: string;
  link: string;
  linkPlaceholder: string;
  removeLink: string;
}

export const defaultSolidMessages: BlockEditorMessages = {
  ...defaultMessages,
  slashEmpty: "No matching blocks",
  mentionEmpty: "No matching pages",
  addBlock: "Add a block below",
  blockMenu: "Drag to move, click for options",
  turnInto: "Turn into",
  duplicate: "Duplicate",
  delete: "Delete",
  bold: "Bold",
  italic: "Italic",
  underline: "Underline",
  strike: "Strikethrough",
  inlineCode: "Inline code",
  link: "Link",
  linkPlaceholder: "Paste a link and press Enter",
  removeLink: "Remove link",
};
