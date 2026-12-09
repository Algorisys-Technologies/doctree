import type { Node as PMNode } from "prosemirror-model";
import { NodeSelection, type Command } from "prosemirror-state";
import type { EditorView, NodeView } from "prosemirror-view";
import { placeBlock } from "./commands";
import { schema } from "./schema";

/**
 * Embeds: blocks whose content the app draws (an inline database, a chart, a
 * map…). The editor stores only `kind` and `ref`, and leaves the inside alone.
 */
export interface EmbedAttrs {
  kind: string;
  ref: string;
}

export interface EmbedContext {
  /** Whether the document can be edited right now. */
  editable: boolean;
  /** Remove the embed block from the document. */
  remove(): void;
  /** Change the block's `kind` or `ref` (a new kind draws the block again). */
  set(attrs: Partial<EmbedAttrs>): void;
  /** Put these blocks (as ProseMirror JSON) in the embed's place. */
  replace(blocks: unknown[]): void;
}

/** What the app returns for one embed it has drawn. */
export interface EmbedInstance {
  /** The block's attributes or the editor's editability changed. */
  update?(attrs: EmbedAttrs, ctx: EmbedContext): void;
  destroy(): void;
}

/**
 * Draw an embed into `host`. Return undefined for kinds the app does not know:
 * the editor then shows a placeholder.
 */
export type EmbedRenderer = (host: HTMLElement, attrs: EmbedAttrs, ctx: EmbedContext) => EmbedInstance | undefined;

export interface EmbedMessages {
  embedUnknown: string;
}

/** Insert an embed block in place of the empty line the selection is on, or after the selection's block. */
export function insertEmbed(kind: string, ref: string): Command {
  return (state, dispatch) => {
    const { tr, pos } = placeBlock(state, schema.nodes.embed!.create({ kind, ref }));
    dispatch?.(tr.setSelection(NodeSelection.create(tr.doc, pos)).scrollIntoView());
    return true;
  };
}

export class EmbedView implements NodeView {
  dom: HTMLElement;
  private host: HTMLElement;
  private instance: EmbedInstance | undefined;
  private attrs: EmbedAttrs;

  constructor(
    private node: PMNode,
    private view: EditorView,
    private getPos: () => number | undefined,
    render: EmbedRenderer | undefined,
    messages: EmbedMessages,
  ) {
    this.attrs = { kind: node.attrs.kind as string, ref: node.attrs.ref as string };
    this.dom = document.createElement("div");
    this.dom.className = "zbe-block zbe-embed";
    this.dom.dataset.blockType = "embed";
    this.dom.dataset.id = (node.attrs.id as string) ?? "";
    this.dom.dataset.indent = String(node.attrs.indent);
    this.dom.style.setProperty("--zbe-indent", String(node.attrs.indent));
    this.dom.contentEditable = "false";
    this.host = document.createElement("div");
    this.host.className = "zbe-embed-body";
    this.dom.append(this.host);
    this.instance = render?.(this.host, this.attrs, this.context());
    if (!this.instance) {
      this.host.textContent = messages.embedUnknown;
      this.host.classList.add("zbe-embed-unknown");
    }
  }

  private context(): EmbedContext {
    return {
      editable: this.view.editable,
      remove: () => {
        const pos = this.getPos();
        if (pos === undefined) return;
        this.view.dispatch(this.view.state.tr.delete(pos, pos + this.node.nodeSize));
      },
      set: (attrs) => {
        const pos = this.getPos();
        if (pos === undefined || !this.view.editable) return;
        this.view.dispatch(this.view.state.tr.setNodeMarkup(pos, undefined, { ...this.node.attrs, ...attrs }));
      },
      replace: (blocks) => {
        const pos = this.getPos();
        if (pos === undefined || !this.view.editable) return;
        const nodes = blocks.map((b) => schema.nodeFromJSON(b));
        this.view.dispatch(this.view.state.tr.replaceWith(pos, pos + this.node.nodeSize, nodes).scrollIntoView());
      },
    };
  }

  update(node: PMNode): boolean {
    if (node.type !== this.node.type || node.attrs.kind !== this.attrs.kind) return false;
    this.node = node;
    this.dom.dataset.indent = String(node.attrs.indent);
    this.dom.style.setProperty("--zbe-indent", String(node.attrs.indent));
    this.attrs = { kind: node.attrs.kind as string, ref: node.attrs.ref as string };
    this.instance?.update?.(this.attrs, this.context());
    return true;
  }

  /** Editability changed (the editor calls this). */
  refresh() {
    this.instance?.update?.(this.attrs, this.context());
  }

  /** Clicks, keys and drags inside belong to the app's content, not the editor. */
  stopEvent(event: Event): boolean {
    return this.host.contains(event.target as Node);
  }

  ignoreMutation(): boolean {
    return true;
  }

  destroy() {
    this.instance?.destroy();
  }
}
