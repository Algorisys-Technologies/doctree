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
  /** Store a picture, for an image block. */
  upload(file: File): Promise<{ src: string; width?: number }>;
  /**
   * Store any file, for a file block. Without it, file blocks cannot be
   * added from this device (stored ones still download).
   */
  uploadFile?(file: File): Promise<{ src: string }>;
  resolve?(src: string): string | Promise<string>;
  /** Files the picker offers and paste/drop accepts. Default: images. */
  accept?: string;
}

export interface FileMessages {
  fileUpload: string;
  fileUploading: string;
  fileEmpty: string;
  fileFailed: string;
  /** Label of a file block: what clicking it does. */
  fileDownload: (name: string) => string;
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
 * Upload `files` and insert a block for each at `pos`: an image block for
 * pictures, a file block for the rest (`asFiles`). A placeholder shows
 * meanwhile; the block itself is only added once the upload succeeded, so
 * collaborators never see half-made blocks.
 */
export function uploadFiles(view: EditorView, handler: FileHandler, files: File[], pos: number, messages: FileMessages, asFiles = false) {
  for (const file of [...files].reverse()) {
    const pending: Pending = { id: {}, pos };
    const label = asFiles ? messages.fileUploading.replace("{name}", file.name) : messages.imageUploading;
    view.dispatch(view.state.tr.setMeta(uploadsKey, { add: pending, label }));
    const upload = asFiles ? handler.uploadFile!(file) : handler.upload(file);
    upload.then(
      (done) => {
        if (view.isDestroyed) return;
        const at = findPending(view.state, pending.id);
        const tr = view.state.tr.setMeta(uploadsKey, { remove: pending.id });
        if (at !== null) {
          const $at = tr.doc.resolve(at);
          // Insert between blocks: after the block the placeholder sits in.
          const list = blockListAt($at);
          const insertAt = $at.depth >= list.depth ? $at.after(list.depth) : at;
          const node = asFiles
            ? schema.nodes.file!.create({ src: done.src, name: file.name, size: file.size })
            : schema.nodes.image!.create({ src: done.src, alt: file.name, width: (done as { width?: number }).width ?? null });
          tr.insert(insertAt, node);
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

/** Upload pictures and insert an image block for each at `pos`. */
export function uploadImages(view: EditorView, handler: FileHandler, files: File[], pos: number, messages: FileMessages) {
  uploadFiles(view, handler, files, pos, messages);
}

/** Placeholders for uploads in flight, plus paste and drop of image files. */
export function filesPlugin(handler: FileHandler, messages: FileMessages) {
  const accept = handler.accept ?? "image/*";
  /** Upload pasted or dropped files: pictures as images, the rest as files (when the app takes them). */
  const take = (view: EditorView, files: File[], pos: number): boolean => {
    if (!files.length || !view.editable) return false;
    const pictures = files.filter((f) => isImageFile(f, accept));
    const others = handler.uploadFile ? files.filter((f) => !isImageFile(f, accept)) : [];
    if (!pictures.length && !others.length) return false;
    if (others.length) uploadFiles(view, handler, others, pos, messages, true);
    if (pictures.length) uploadFiles(view, handler, pictures, pos, messages);
    return true;
  };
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
        return take(view, Array.from(event.clipboardData?.files ?? []), view.state.selection.from);
      },
      handleDrop(view, event) {
        const files = Array.from(event.dataTransfer?.files ?? []);
        const at = view.posAtCoords({ left: event.clientX, top: event.clientY });
        if (!take(view, files, at?.pos ?? view.state.selection.from)) return false;
        event.preventDefault();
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

/** A size for people: "820 bytes", "312 KB", "4.2 MB". */
export function formatSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} bytes`;
  const units = ["KB", "MB", "GB"];
  let n = bytes / 1024;
  let u = 0;
  while (n >= 1024 && u < units.length - 1) {
    n /= 1024;
    u++;
  }
  return `${n < 10 ? n.toFixed(1).replace(/\.0$/, "") : Math.round(n)} ${units[u]}`;
}

/**
 * The file block: the file's name and size, downloaded on a click (through
 * the handler's `resolve`). Empty, it offers an upload button. A failed
 * upload fires `zbe-upload-error`, as for images.
 */
export class FileView implements NodeView {
  dom: HTMLElement;
  private shown: string | null = null;

  constructor(
    private node: PMNode,
    private view: EditorView,
    private getPos: () => number | undefined,
    private handler: FileHandler | undefined,
    private messages: FileMessages,
  ) {
    this.dom = document.createElement("div");
    this.render();
  }

  private render() {
    const a = this.node.attrs;
    const d = this.dom;
    d.className = "zbe-block zbe-file";
    d.dataset.blockType = "file";
    d.dataset.id = (a.id as string | null) ?? "";
    d.dataset.indent = String(a.indent);
    d.style.setProperty("--zbe-indent", String(a.indent));
    const key = `${a.src}\u0000${a.name}\u0000${a.size}`;
    if (key === this.shown && d.childElementCount) return;
    this.shown = key;
    d.replaceChildren(a.src ? this.card() : this.empty());
  }

  private card(): HTMLElement {
    const { src, name, size } = this.node.attrs as { src: string; name: string; size: number | null };
    const btn = document.createElement("button");
    btn.type = "button";
    btn.className = "zbe-file-card";
    btn.contentEditable = "false";
    btn.title = this.messages.fileDownload(name);
    btn.setAttribute("aria-label", this.messages.fileDownload(name));
    const icon = document.createElement("span");
    icon.className = "zbe-file-icon";
    icon.textContent = "📎";
    icon.setAttribute("aria-hidden", "true");
    const label = document.createElement("span");
    label.className = "zbe-file-name";
    label.textContent = name || src;
    const meta = document.createElement("span");
    meta.className = "zbe-file-size";
    meta.textContent = size === null ? "" : formatSize(size);
    btn.append(icon, label, meta);
    btn.addEventListener("click", () => {
      btn.classList.add("zbe-file-busy");
      btn.classList.remove("zbe-file-failed");
      Promise.resolve(this.handler?.resolve ? this.handler.resolve(src) : src).then(
        (url) => {
          btn.classList.remove("zbe-file-busy");
          const a = document.createElement("a");
          a.href = url;
          a.download = name || "";
          a.rel = "noopener";
          document.body.append(a);
          a.click();
          a.remove();
        },
        () => {
          btn.classList.remove("zbe-file-busy");
          btn.classList.add("zbe-file-failed");
          meta.textContent = this.messages.fileFailed;
        },
      );
    });
    return btn;
  }

  private empty(): HTMLElement {
    const box = document.createElement("div");
    box.className = "zbe-file-empty";
    box.contentEditable = "false";
    if (!this.view.editable || !this.handler?.uploadFile) {
      box.textContent = this.messages.fileEmpty;
      return box;
    }
    const input = document.createElement("input");
    input.type = "file";
    input.hidden = true;
    const btn = document.createElement("button");
    btn.type = "button";
    btn.className = "zbe-file-upload";
    btn.textContent = `📎 ${this.messages.fileUpload}`;
    btn.addEventListener("click", () => input.click());
    input.addEventListener("change", () => {
      const file = input.files?.[0];
      if (!file || !this.handler?.uploadFile) return;
      btn.disabled = true;
      btn.textContent = this.messages.fileUploading.replace("{name}", file.name);
      this.handler.uploadFile(file).then(
        ({ src }) => {
          const pos = this.getPos();
          if (pos === undefined) return;
          this.view.dispatch(this.view.state.tr.setNodeMarkup(pos, undefined, { ...this.node.attrs, src, name: file.name, size: file.size }));
        },
        (error: unknown) => {
          btn.disabled = false;
          btn.textContent = `📎 ${this.messages.fileUpload}`;
          this.view.dom.dispatchEvent(new CustomEvent("zbe-upload-error", { bubbles: true, detail: { file, error } }));
        },
      );
    });
    box.append(btn, input);
    return box;
  }

  update(node: PMNode): boolean {
    if (node.type !== this.node.type) return false;
    this.node = node;
    this.render();
    return true;
  }

  // The buttons are ours, not ProseMirror's.
  stopEvent(event: Event): boolean {
    const t = event.target as HTMLElement | null;
    return !!t?.closest(".zbe-file-card, .zbe-file-empty");
  }

  ignoreMutation(): boolean {
    return true;
  }
}
