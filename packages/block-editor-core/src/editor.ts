import { dropCursor } from "prosemirror-dropcursor";
import { gapCursor } from "prosemirror-gapcursor";
import { EditorState, type Plugin } from "prosemirror-state";
import { EditorView } from "prosemirror-view";
import type { StorageAdapter } from "./adapters/types";
import type { BlockItem } from "./blocks";
import { decorationsPlugin, type PlaceholderMessages } from "./decorations";
import { idsPlugin, type IdGenerator } from "./ids";
import { blockInputRules } from "./inputrules";
import { blockKeymap } from "./keymap";
import { FileView, ImageView, filesPlugin, type FileHandler, type FileMessages } from "./files";
import { blockNodeViews, type NodeViewMessages } from "./nodeviews";
import { EmbedView, type EmbedMessages, type EmbedRenderer } from "./embeds";
import { schema } from "./schema";
import { TableView, tablePlugins, type TableMessages } from "./tables";
import { MathView, mathKeymap, type MathMessages, type MathRenderer } from "./math";
import { removeSlashText, slashPlugin, type SlashOptions } from "./slash";
import { MentionView, mentionPlugin, type MentionOptions, type MentionState } from "./mentions";

export interface EditorMessages extends PlaceholderMessages, NodeViewMessages, FileMessages, EmbedMessages, TableMessages, MathMessages {}

export const defaultMessages: EditorMessages = {
  empty: "Type '/' for commands",
  heading: (level) => `Heading ${level}`,
  list: "List",
  quote: "Quote",
  toggleOpen: "Expand",
  toggleClose: "Collapse",
  todoCheck: "Done",
  fileUpload: "Upload a file",
  fileUploading: "Uploading {name}…",
  fileEmpty: "No file",
  fileFailed: "Could not download it",
  fileDownload: (name) => `Download ${name}`,
  imageUpload: "Upload image",
  imageLink: "Embed link",
  imageLinkPlaceholder: "Paste an image link…",
  imageUploading: "Uploading…",
  imageFailed: "This image could not be loaded.",
  imageEmpty: "No image",
  embedUnknown: "This block cannot be shown here.",
  mathEmpty: "Add an equation",
  mathInlineEmpty: "New equation",
  mathError: "This TeX has a mistake",
  mathPlaceholder: "TeX, e.g. E = mc^2",
  tableMenu: "Table options",
  tableAddRow: "Add a row",
  tableAddColumn: "Add a column",
  tableRowAbove: "Row above",
  tableRowBelow: "Row below",
  tableColumnLeft: "Column left",
  tableColumnRight: "Column right",
  tableDeleteRow: "Delete row",
  tableDeleteColumn: "Delete column",
  tableDeleteTable: "Delete table",
  tableHeaderRow: "Header row",
};

export interface BlockEditorOptions {
  adapter: StorageAdapter;
  messages?: Partial<EditorMessages>;
  slash?: SlashOptions;
  /** Extra ProseMirror plugins, placed before the editor's own. */
  plugins?: Plugin[];
  editable?: boolean;
  generateId?: IdGenerator;
  /** Where uploaded files go and how stored ones are shown. Without it, images are links only. */
  files?: FileHandler;
  /** Draws embed blocks (inline databases and the like). Without it, embeds show a placeholder. */
  embeds?: EmbedRenderer;
  /** Draws TeX for equations (KaTeX, say). Without it, equations show their TeX. */
  math?: MathRenderer;
  /** Inline mentions (pages, people…): search, drawing and opening are the app's. */
  mentions?: MentionOptions;
  /** For a binding: draws the mention picker and handles its keys. */
  mentionUi?: {
    onKeyDown?: (event: KeyboardEvent) => boolean;
    onChange?: (state: MentionState, view: EditorView) => void;
  };
  /** Called after every transaction is applied. */
  onUpdate?: (view: EditorView) => void;
}

export interface BlockEditor {
  view: EditorView;
  /** Run a menu item: remove the "/query" text (if a slash command is open), then its command. */
  runItem(item: BlockItem): void;
  setEditable(editable: boolean): void;
  /** Draw mentions again (the things they name were renamed, say). */
  refreshMentions(): void;
  destroy(): void;
}

/** Mount a block editor in `mount`. Framework bindings wrap this. */
export function createBlockEditor(mount: HTMLElement, opts: BlockEditorOptions): BlockEditor {
  const messages = { ...defaultMessages, ...opts.messages };
  let editable = opts.editable ?? true;
  const adapter = opts.adapter;

  const plugins: Plugin[] = [
    ...(opts.plugins ?? []),
    slashPlugin(opts.slash),
    ...(opts.mentions ? [mentionPlugin({ trigger: opts.mentions.trigger, ...opts.mentionUi })] : []),
    ...(opts.files ? [filesPlugin(opts.files, messages)] : []),
    blockInputRules(),
    ...tablePlugins(),
    mathKeymap(),
    ...blockKeymap(adapter.undo, adapter.redo),
    ...adapter.plugins(schema),
    idsPlugin({ generate: opts.generateId, skip: adapter.isRemote?.bind(adapter) }),
    decorationsPlugin(messages),
    dropCursor({ class: "zbe-drop-cursor" }),
    gapCursor(),
  ];

  const embedViews = new Set<EmbedView>();
  const mentionViews = new Set<MentionView>();
  const doc = adapter.initialDoc(schema) ?? schema.node("doc", null, [schema.nodes.paragraph!.create()]);
  const view = new EditorView(mount, {
    state: EditorState.create({ schema, doc, plugins }),
    nodeViews: {
      ...blockNodeViews(messages),
      image: (node, view, getPos) => new ImageView(node, view, getPos, opts.files, messages),
      file: (node, view, getPos) => new FileView(node, view, getPos, opts.files, messages),
      table: (node, view, getPos) => new TableView(node, view, getPos, messages),
      math: (node, view, getPos) => new MathView(node, view, getPos, opts.math, messages),
      math_inline: (node, view, getPos) => new MathView(node, view, getPos, opts.math, messages),
      mention: (node) => {
        const v = new MentionView(node, opts.mentions, (gone) => mentionViews.delete(gone));
        mentionViews.add(v);
        return v;
      },
      embed: (node, view, getPos) => {
        const v = new EmbedView(node, view, getPos, opts.embeds, messages);
        embedViews.add(v);
        const destroy = v.destroy.bind(v);
        v.destroy = () => {
          embedViews.delete(v);
          destroy();
        };
        return v;
      },
    },
    editable: () => editable,
    attributes: { class: "zbe-editor", spellcheck: "true" },
    // `this`, not `view`: plugins (y-prosemirror) dispatch while the view is still being constructed.
    dispatchTransaction(this: EditorView, tr) {
      // y-prosemirror may still dispatch (on a timer) once the view is gone.
      if (this.isDestroyed) return;
      this.updateState(this.state.apply(tr));
      opts.onUpdate?.(this);
    },
  });

  return {
    view,
    runItem(item) {
      const tr = removeSlashText(view.state);
      if (tr) view.dispatch(tr);
      item.command(view.state, view.dispatch, view);
      view.focus();
    },
    setEditable(next) {
      editable = next;
      view.setProps({});
      for (const v of embedViews) v.refresh();
    },
    refreshMentions() {
      for (const v of mentionViews) v.refresh();
    },
    destroy() {
      // The binding first, so it stops writing to the view.
      adapter.destroy?.();
      view.destroy();
    },
  };
}
