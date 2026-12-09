import { For, Show, createSignal, onCleanup } from "solid-js";
import { render } from "solid-js/web";
import { insertEmbed, type BlockItem, type EmbedRenderer } from "@doctree/block-editor-core";

interface Heading {
  id: string;
  level: number;
  text: string;
  el: HTMLElement;
}

/** The headings of the editor `host` sits in (not those of editors nested in it). */
function readHeadings(root: HTMLElement): Heading[] {
  return [...root.querySelectorAll<HTMLElement>("[data-block-type=heading]")]
    .filter((el) => el.closest(".ProseMirror") === root && el.textContent?.trim())
    .map((el) => ({
      id: el.dataset.id ?? "",
      // The level is the inner tag's (h1–h3); `data-level` where the editor writes one.
      level: Math.min(Math.max(Number(el.dataset.level) || Number(el.querySelector("h1, h2, h3")?.tagName.slice(1)) || 1, 1), 3),
      text: el.textContent!.trim(),
      el,
    }));
}

/** A live list of the page's headings; a click scrolls to one. */
function TableOfContents(props: { host: HTMLElement }) {
  const [headings, setHeadings] = createSignal<Heading[]>([]);
  // The editor puts the block in the page after drawing it: look once it is there.
  let root: HTMLElement | null = null;
  let frame = 0;
  let shown = "";
  const read = () => {
    cancelAnimationFrame(frame);
    frame = requestAnimationFrame(() => {
      root ??= props.host.closest<HTMLElement>(".ProseMirror");
      if (!root) return;
      const next = readHeadings(root);
      // Redraw only when the headings changed (drawing them changes the page too).
      const key = next.map((h) => `${h.id}:${h.level}:${h.text}`).join("\n");
      if (key === shown) return;
      shown = key;
      setHeadings(next);
    });
  };
  // Changes inside this block are its own drawing: not a reason to look again.
  const watch = new MutationObserver((records) => {
    if (records.some((r) => !props.host.contains(r.target))) read();
  });
  queueMicrotask(() => {
    root = props.host.closest<HTMLElement>(".ProseMirror");
    if (root) watch.observe(root, { childList: true, subtree: true, characterData: true });
    read();
  });
  onCleanup(() => {
    watch.disconnect();
    cancelAnimationFrame(frame);
  });
  const top = () => Math.min(3, ...headings().map((h) => h.level));
  const jump = (h: Heading) => {
    // The editor may have drawn the heading again since: find it by its block id.
    const el = (h.id && root?.querySelector<HTMLElement>(`[data-block-type=heading][data-id="${CSS.escape(h.id)}"]`)) || h.el;
    el.scrollIntoView({ behavior: "smooth", block: "start" });
    el.classList.add("dt-toc-target");
    setTimeout(() => el.classList.remove("dt-toc-target"), 1200);
  };
  return (
    <nav class="dt-toc" aria-label="Table of contents">
      <Show when={headings().length > 0} fallback={<p class="dt-muted dt-small">Add headings to the page to see them here.</p>}>
        <ul>
          <For each={headings()}>
            {(h) => (
              <li style={{ "padding-left": `${(h.level - top()) * 16}px` }}>
                <button type="button" class="dt-toc-link" onClick={() => jump(h)}>
                  {h.text}
                </button>
              </li>
            )}
          </For>
        </ul>
      </Show>
    </nav>
  );
}

/** Draws `toc` embeds. Works wherever the editor shows a page (read-only too). */
export const tocEmbeds: EmbedRenderer = (host, attrs) => {
  if (attrs.kind !== "toc") return undefined;
  const dispose = render(() => <TableOfContents host={host} />, host);
  return { destroy: dispose };
};

export const tocBlockItem: BlockItem = {
  id: "toc",
  group: "Basic",
  title: "Table of contents",
  description: "The page's headings, kept up to date",
  icon: "☰",
  keywords: ["toc", "table of contents", "contents", "outline", "headings", "index"],
  command: insertEmbed("toc", ""),
};
