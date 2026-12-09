import { Match, Switch, createResource } from "solid-js";
import { render } from "solid-js/web";
import { jsonAdapter, type EmbedRenderer, type FileHandler, type JSONDoc } from "@doctree/block-editor-core";
import { BlockEditor } from "@doctree/block-editor-solid";
import { tocEmbeds } from "./blocks/Toc";
import { linkEmbeds } from "./blocks/Links";
import { FILE_SCHEME } from "./files";
import { renderMath } from "./math";

interface PublicDoc {
  name: string;
  icon: string;
  doc: JSONDoc;
  /** The content of the page's synced blocks, by doc id. */
  synced?: Record<string, JSONDoc>;
}

/** The `#/pub/<slug>` link of a published page. */
export function publishedSlug(hash = location.hash): string | null {
  return /^#\/pub\/([0-9a-f]{16,64})$/.exec(hash)?.[1] ?? null;
}

/** A published page, for anyone with the link: read-only, no account, no workspace. */
export function PublicPage(props: { slug: string }) {
  const base = `${location.origin}/api/public/${props.slug}`;
  const [page] = createResource(async () => {
    const res = await fetch(base);
    if (res.status === 404) return null;
    if (!res.ok) throw new Error(`The server answered ${res.status}.`);
    return (await res.json()) as PublicDoc;
  });
  const files: FileHandler = {
    upload: () => Promise.reject(new Error("read only")),
    // Stored pictures are served through the published page.
    resolve: (src) => (src.startsWith(FILE_SCHEME) ? `${base}/files/${src.split("/").pop()}` : src),
  };
  const embeds = (synced: Record<string, JSONDoc>): EmbedRenderer => (host, attrs, ctx) => {
    const content = attrs.kind === "synced" ? synced[attrs.ref] : undefined;
    if (content) {
      // Its blocks, drawn as the page's own (a synced block inside is not followed).
      const dispose = render(
        () => <BlockEditor adapter={jsonAdapter({ content })} editable={false} files={files} embeds={embeds({})} math={renderMath} />,
        host,
      );
      return { destroy: dispose };
    }
    // Readers have no account: bookmarks show their address, without a preview.
    const drawn = tocEmbeds(host, attrs, ctx) ?? linkEmbeds(undefined, "")(host, attrs, ctx);
    if (drawn) return drawn;
    host.textContent =
      attrs.kind === "page" ? "📄 A page that is not published." : attrs.kind === "synced" ? "A synced block that is not published." : "A database that is not published.";
    host.classList.add("dt-pub-embed");
    return { destroy: () => {} };
  };
  const setTitle = (p: PublicDoc) => (document.title = `${p.name || "Untitled"} · Doctree`);
  return (
    <main class="dt-pub">
      <Switch>
        <Match when={page.loading}>
          <p class="dt-empty">Loading…</p>
        </Match>
        <Match when={page.error as unknown}>
          <p class="dt-empty">Could not load this page. {String((page.error as Error)?.message ?? "")}</p>
        </Match>
        <Match when={page() === null}>
          <p class="dt-empty">This page is not published, or the link is wrong.</p>
        </Match>
        <Match when={page()} keyed>
          {(p) => (
            <article class="dt-page">
              {(setTitle(p), null)}
              <h1 class="dt-title dt-pub-title">
                {p.icon ? `${p.icon} ` : ""}
                {p.name || "Untitled"}
              </h1>
              <BlockEditor adapter={jsonAdapter({ content: p.doc })} editable={false} files={files} embeds={embeds(p.synced ?? {})} math={renderMath} />
            </article>
          )}
        </Match>
      </Switch>
      <footer class="dt-pub-foot">Published with Doctree</footer>
    </main>
  );
}
