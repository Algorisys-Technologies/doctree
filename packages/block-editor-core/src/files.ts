import type { Node as PMNode } from "prosemirror-model";
import { Plugin, PluginKey, type EditorState } from "prosemirror-state";
import { Decoration, DecorationSet, type EditorView, type NodeView } from "prosemirror-view";
import { schema } from "./schema";
import { blockListAt } from "./structure";

/**
 * How the editor stores and shows files. The app decides where files live:
 * `upload` returns the `src` saved in the document, and `resolve` turns a
 * saved `src` into something an <img> can show (for example a blob: URL for
 * files that need an access token). Without `resolve`, `src` is used as is.
 */
export interface FileHandler {
  upload(file: File): Promise<{ src: string; width?: number }>;
  resolve?(src: string): string | Promise<string>;
  /** Files the picker offers and paste/drop accepts. Default: images. */
  accept?: string;
}

export interface FileMessages {
  imageUpload: string;
  imageLink: string;
  imageLinkPlaceholder: string;
  imageUploading: string;
  imageFailed: string;
  imageEmpty: string;
}

interface Pending {
  id: object;
  pos: number;
}

const uploadsKey = new PluginKey<DecorationSet>("zbe-uploads");

function findPending(state: EditorState, id: object): number | null {
  const set = uploadsKey.getState(state);
  const found = set?.find(undefined, undefined, (spec) => (spec as { id?: object }).id === id);
  return found?.length ? found[0]!.from : null;
}

function isImageFile(file: File, accept: string): boolean {
  if (accept === "image/*") return file.type.startsWith("image/");
  return accept.split(",").some((a) => {
    const t = a.trim();
    return t.endsWith("/*") ? file.type.startsWith(t.slice(0, -1)) : file.type === t || file.name.endsWith(t);
  });
}

/**
 * Upload `files` and insert an image block for each at `pos`. A placeholder
 * shows meanwhile; the block itself is only added once the upload succeeded,
 * so collaborators never see half-made images.
 */
export function uploadImages(view: EditorView, handler: FileHandler, files: File[], pos: number, messages: FileMessages) {
  for (const file of files.reverse()) {
    const pending: Pending = { id: {}, pos };
    view.dispatch(view.state.tr.setMeta(uploadsKey, { add: pending, label: messages.imageUploading }));
    handler.upload(file).then(
      ({ src, width }) => {
        if (view.isDestroyed) return;
        const at = findPending(view.state, pending.id);
        const tr = view.state.tr.setMeta(uploadsKey, { remove: pending.id });
        if (at !== null) {
          const $at = tr.doc.resolve(at);
          // Insert between blocks: after the block the placeholder sits in.
          const list = blockListAt($at);
          const insertAt = $at.depth >= list.depth ? $at.after(list.depth) : at;
          tr.insert(insertAt, schema.nodes.image!.create({ src, alt: file.name, width: width ?? null }));
        }
        view.dispatch(tr);
      },
      (error: unknown) => {
        if (view.isDestroyed) return;
        view.dispatch(view.state.tr.setMeta(uploadsKey, { remove: pending.id }));
        view.dom.dispatchEvent(new CustomEvent("zbe-upload-error", { bubbles: true, detail: { file, error } }));
      },
    );
  }
}

/** Placeholders for uploads in flight, plus paste and drop of image files. */
export function filesPlugin(handler: FileHandler, messages: FileMessages) {
  const accept = handler.accept ?? "image/*";
  return new Plugin<DecorationSet>({
    key: uploadsKey,
    state: {
      init: () => DecorationSet.empty,
      apply(tr, set) {
        set = set.map(tr.mapping, tr.doc);
        const meta = tr.getMeta(uploadsKey) as { add?: Pending; label?: string; remove?: object } | undefined;
        if (meta?.add) {
          const el = document.createElement("div");
          el.className = "zbe-upload-placeholder";
          el.textContent = meta.label ?? "";
          el.setAttribute("role", "status");
          set = set.add(tr.doc, [Decoration.widget(meta.add.pos, el, { id: meta.add.id, side: 1 })]);
        }
        if (meta?.remove) set = set.remove(set.find(undefined, undefined, (s) => (s as { id?: object }).id === meta.remove));
        return set;
      },
    },
    props: {
      decorations: (state) => uploadsKey.getState(state),
      handlePaste(view, event) {
        const files = Array.from(event.clipboardData?.files ?? []).filter((f) => isImageFile(f, accept));
        if (!files.length || !view.editable) return false;
        uploadImages(view, handler, files, view.state.selection.from, messages);
        return true;
      },
      handleDrop(view, event) {
        const files = Array.from(event.dataTransfer?.files ?? []).filter((f) => isImageFile(f, accept));
        if (!files.length || !view.editable) return false;
        const at = view.posAtCoords({ left: event.clientX, top: event.clientY });
        event.preventDefault();
        uploadImages(view, handler, files, at?.pos ?? view.state.selection.from, messages);
        return true;
      },
    },
  });
}

/**
 * The image block. With a `src` it shows the picture (resolved through the
 * handler); empty, it offers an upload button and a link field.
 * A failed upload fires a bubbling `zbe-upload-error` event with
 * `detail: { file, error }` on the editor, for the app to report.
 */
export class ImageView implements NodeView {
  dom: HTMLElement;
  private shown: string | null = null;

  constructor(
    private node: PMNode,
    private view: EditorView,
    private getPos: () => number | undefined,
    private handler: FileHandler | undefined,
    private messages: FileMessages,
  ) {
    this.dom = document.createElement("figure");
    this.render();
  }

  private setAttrs(attrs: Record<string, unknown>) {
    const pos = this.getPos();
    if (pos === undefined) return;
    this.view.dispatch(this.view.state.tr.setNodeMarkup(pos, undefined, { ...this.node.attrs, ...attrs }));
  }

  private render() {
    const a = this.node.attrs;
    const d = this.dom;
    d.className = "zbe-block zbe-image";
    d.dataset.blockType = "image";
    d.dataset.id = (a.id as string | null) ?? "";
    d.dataset.indent = String(a.indent);
    d.style.setProperty("--zbe-indent", String(a.indent));
    const src = a.src as string;
    if (src === this.shown && d.childElementCount) return;
    this.shown = src;
    d.replaceChildren(src ? this.picture(src) : this.empty());
  }

  private picture(src: string): HTMLElement {
    const img = document.createElement("img");
    img.alt = (this.node.attrs.alt as string) ?? "";
    img.draggable = false;
    if (this.node.attrs.width) img.width = Number(this.node.attrs.width);
    const fail = () => {
      if (this.shown !== src) return;
      const msg = document.createElement("div");
      msg.className = "zbe-image-failed";
      msg.textContent = this.messages.imageFailed;
      img.replaceWith(msg);
    };
    img.addEventListener("error", fail);
    const resolved = this.handler?.resolve ? this.handler.resolve(src) : src;
    if (typeof resolved === "string") img.src = resolved;
    else {
      img.classList.add("zbe-image-loading");
      resolved.then(
        (url) => {
          if (this.shown !== src) return;
          img.classList.remove("zbe-image-loading");
          img.src = url;
        },
        fail,
      );
    }
    return img;
  }

  private empty(): HTMLElement {
    const box = document.createElement("div");
    box.className = "zbe-image-empty";
    box.contentEditable = "false";
    if (!this.view.editable) {
      box.textContent = this.messages.imageEmpty;
      return box;
    }
    if (this.handler) {
      const input = document.createElement("input");
      input.type = "file";
      input.accept = this.handler.accept ?? "image/*";
      input.hidden = true;
      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = "zbe-image-upload";
      btn.textContent = this.messages.imageUpload;
      btn.addEventListener("click", () => input.click());
      input.addEventListener("change", () => {
        const file = input.files?.[0];
        if (!file || !this.handler) return;
        btn.disabled = true;
        btn.textContent = this.messages.imageUploading;
        this.handler.upload(file).then(
          ({ src, width }) => this.setAttrs({ src, alt: file.name, width: width ?? null }),
          (error: unknown) => {
            btn.disabled = false;
            btn.textContent = this.messages.imageUpload;
            this.view.dom.dispatchEvent(new CustomEvent("zbe-upload-error", { bubbles: true, detail: { file, error } }));
          },
        );
      });
      box.append(btn, input);
    }
    const form = document.createElement("form");
    form.className = "zbe-image-link";
    const url = document.createElement("input");
    url.type = "url";
    url.placeholder = this.messages.imageLinkPlaceholder;
    url.setAttribute("aria-label", this.messages.imageLink);
    const go = document.createElement("button");
    go.type = "submit";
    go.textContent = this.messages.imageLink;
    form.append(url, go);
    form.addEventListener("submit", (e) => {
      e.preventDefault();
      const value = url.value.trim();
      // Only web addresses: no javascript: or data: smuggled into the document.
      if (/^https?:\/\//i.test(value)) this.setAttrs({ src: value });
    });
    box.append(form);
    return box;
  }

  update(node: PMNode): boolean {
    if (node.type !== this.node.type) return false;
    this.node = node;
    this.render();
    return true;
  }

  // The buttons and the link field are ours, not ProseMirror's.
  stopEvent(event: Event): boolean {
    const t = event.target as HTMLElement | null;
    return !!t?.closest(".zbe-image-empty");
  }

  ignoreMutation(): boolean {
    return true;
  }
}
