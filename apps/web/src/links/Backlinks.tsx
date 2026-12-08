import { For, Show, createMemo, createResource, onCleanup } from "solid-js";
import { go } from "../route";
import { useFolderVersion } from "../reactive";
import type { Workspace } from "../workspace";

/** How often the list is asked for again while the page is open. */
const REFRESH_MS = 30_000;

/**
 * The pages that link to this one, under its content. The server keeps the
 * list (it reads links when it indexes pages), so a new link shows after a
 * few seconds; only pages the reader may open are listed.
 */
export function Backlinks(props: { ws: Workspace; pageId: string }) {
  const session = props.ws.session!;
  const version = useFolderVersion(props.ws.folder);
  const [ids, { refetch }] = createResource(
    () => props.pageId,
    async (page) => {
      try {
        return (await session.backlinks(props.ws.id, page)).pages;
      } catch {
        return [] as string[];
      }
    },
  );
  const timer = setInterval(() => document.visibilityState === "visible" && refetch(), REFRESH_MS);
  const onVisible = () => document.visibilityState === "visible" && refetch();
  document.addEventListener("visibilitychange", onVisible);
  onCleanup(() => {
    clearInterval(timer);
    document.removeEventListener("visibilitychange", onVisible);
  });
  // Pages this reader knows by name and that are not in the trash.
  const pages = createMemo(() => {
    version();
    return (ids() ?? []).flatMap((id) => {
      const meta = props.ws.folder.meta(id);
      return meta && !props.ws.folder.isTrashed(id) ? [meta] : [];
    });
  });
  return (
    <Show when={pages().length}>
      <section class="dt-backlinks" aria-label="Linked from">
        <h2>Linked from {pages().length === 1 ? "1 page" : `${pages().length} pages`}</h2>
        <ul>
          <For each={pages()}>
            {(p) => (
              <li>
                <a
                  href={`#/p/${p.id}`}
                  onClick={(e) => {
                    e.preventDefault();
                    go({ name: "page", id: p.id });
                  }}
                >
                  <span class="dt-backlink-icon">{p.icon || (p.kind === "database" ? "🗂" : "📄")}</span>
                  {p.name || "Untitled"}
                </a>
              </li>
            )}
          </For>
        </ul>
      </section>
    </Show>
  );
}
