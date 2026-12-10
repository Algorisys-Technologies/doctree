import type { Node as PMNode } from "prosemirror-model";
import type { Decoration, EditorView, NodeView, NodeViewConstructor } from "prosemirror-view";
import { toggleBlockAttr } from "./commands";

const CONTENT_TAG: Record<string, string> = {
  paragraph: "p",
  quote: "blockquote",
  bullet: "div",
  numbered: "div",
  todo: "div",
  toggle: "div",
  callout: "div",
};

export interface NodeViewMessages {
  toggleOpen: string;
  toggleClose: string;
  todoCheck: string;
}

/**
 * One view for every text block: an outer element carrying the block's data
 * attributes, a non-editable marker (bullet, number, checkbox, arrow, icon) and
 * the editable content. Plain DOM, so it works under any framework.
 */
class BlockView implements NodeView {
  dom: HTMLElement;
  contentDOM: HTMLElement;
  private marker: HTMLElement | null = null;

  constructor(
    private node: PMNode,
    private view: EditorView,
    private getPos: () => number | undefined,
    decorations: readonly Decoration[],
    private messages: NodeViewMessages,
  ) {
    this.dom = document.createElement("div");
    const tag = node.type.name === "heading" ? `h${node.attrs.level}` : (CONTENT_TAG[node.type.name] ?? "div");
    this.contentDOM = document.createElement(tag);
    this.contentDOM.className = "zbe-content";
    const marker = this.buildMarker();
    if (marker) {
      this.marker = marker;
      this.dom.append(marker);
    }
    this.dom.append(this.contentDOM);
    this.sync(node, decorations);
  }

  private buildMarker(): HTMLElement | null {
    const type = this.node.type.name;
    if (type === "paragraph" || type === "heading" || type === "quote") return null;
    const marker = document.createElement("span");
    marker.className = "zbe-marker";
    marker.contentEditable = "false";
    if (type === "todo") {
      const box = document.createElement("input");
      box.type = "checkbox";
      box.tabIndex = -1;
      box.setAttribute("aria-label", this.messages.todoCheck);
      box.addEventListener("mousedown", (e) => e.preventDefault());
      box.addEventListener("click", () => {
        // No preventDefault: on a checkbox it puts the old state back after
        // this handler, undoing what the document now says.
        this.flip("checked");
        box.checked = Boolean(this.node.attrs.checked);
      });
      marker.append(box);
    } else if (type === "toggle") {
      const btn = document.createElement("button");
      btn.type = "button";
      btn.tabIndex = -1;
      btn.className = "zbe-toggle-btn";
      btn.addEventListener("mousedown", (e) => e.preventDefault());
      btn.addEventListener("click", () => this.flip("open"));
      marker.append(btn);
    } else if (type === "callout") {
      marker.textContent = this.node.attrs.icon as string;
    }
    return marker;
  }

  private flip(attr: "checked" | "open") {
    const pos = this.getPos();
    if (pos === undefined || !this.view.editable) return;
    toggleBlockAttr(pos, attr)(this.view.state, this.view.dispatch);
  }

  private sync(node: PMNode, decorations: readonly Decoration[]) {
    this.node = node;
    const a = node.attrs;
    const d = this.dom;
    d.className = `zbe-block zbe-${node.type.name}`;
    d.dataset.blockType = node.type.name;
    d.dataset.id = (a.id as string | null) ?? "";
    d.dataset.indent = String(a.indent);
    d.style.setProperty("--zbe-indent", String(a.indent));
    if (node.type.name === "todo") {
      d.dataset.checked = String(a.checked);
      const box = this.marker?.querySelector("input");
      if (box) box.checked = Boolean(a.checked);
    }
    if (node.type.name === "toggle") {
      d.dataset.open = String(a.open);
      const btn = this.marker?.querySelector("button");
      btn?.setAttribute("aria-expanded", String(a.open));
      btn?.setAttribute("aria-label", a.open ? this.messages.toggleClose : this.messages.toggleOpen);
    }
    if (node.type.name === "callout" && this.marker) this.marker.textContent = a.icon as string;
    const ordinal = decorations.map((x) => (x.spec as { ordinal?: number }).ordinal).find((o) => o !== undefined);
    if (this.marker && node.type.name === "numbered") this.marker.dataset.ordinal = String(ordinal ?? 1);
    const placeholder = decorations.map((x) => (x.spec as { placeholder?: string }).placeholder).find(Boolean);
    if (placeholder) this.contentDOM.dataset.placeholder = placeholder;
    else delete this.contentDOM.dataset.placeholder;
  }

  update(node: PMNode, decorations: readonly Decoration[]): boolean {
    if (node.type !== this.node.type) return false;
    if (node.type.name === "heading" && node.attrs.level !== this.node.attrs.level) return false;
    this.sync(node, decorations);
    return true;
  }

  stopEvent(event: Event): boolean {
    return !!this.marker && this.marker.contains(event.target as Node);
  }

  ignoreMutation(m: { target: Node; type: string }): boolean {
    if (m.type === "selection") return false;
    if (this.marker?.contains(m.target)) return true;
    // Attribute changes we make on the outer element are not content changes.
    return m.target === this.dom && m.type === "attributes";
  }
}

export function blockNodeViews(messages: NodeViewMessages): Record<string, NodeViewConstructor> {
  const make: NodeViewConstructor = (node, view, getPos, decorations) =>
    new BlockView(node, view, getPos, decorations, messages);
  return Object.fromEntries(Object.keys(CONTENT_TAG).concat("heading").map((t) => [t, make]));
}
