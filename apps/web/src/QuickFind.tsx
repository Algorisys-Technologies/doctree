import { For, Show, createEffect, createMemo, createSignal, on, onCleanup } from "solid-js";
import {
  Command,
  CommandGroup,
  CommandInput,
  CommandItem,
  CommandList,
  Dialog,
  DialogContent,
  DialogTitle,
  Icon,
  defaultFilter,
} from "@algorisys/zen-ui-solid";
import { go } from "./route";
import { useFolderVersion } from "./reactive";
import type { Workspace } from "./workspace";

export interface Hit {
  id: string;
  name: string;
  icon: string;
  kind: string;
  /** The spaces and pages above it, e.g. "General / Plans". */
  path: string;
}

/** The pages to search: every page that is not in the trash, with where it is. */
export function findablePages(ws: Workspace): Hit[] {
  const pages = ws.folder;
  const roots = new Set([pages.rootId, pages.privateRootId]);
  const hits: Hit[] = [];
  for (const id of pages.ids()) {
    const meta = pages.meta(id);
    if (!meta || meta.kind === "space" || pages.isTrashed(id)) continue;
    const path: string[] = [];
    for (let p = pages.parentOf(id); p !== undefined && !roots.has(p); p = pages.parentOf(p))
      path.unshift(pages.meta(p)?.name || "Untitled");
    if (pages.isPrivate(id)) path.unshift("Private");
    hits.push({ id, name: meta.name || "Untitled", icon: meta.icon ?? "", kind: meta.kind, path: path.join(" / ") });
  }
  return hits.sort((a, b) => a.name.localeCompare(b.name));
}

// Whether quick find is open: one for the app, opened from anywhere.
const [findOpen, setFindOpen] = createSignal(false);
export { findOpen, setFindOpen };
export const openQuickFind = () => setFindOpen(true);

/** Ctrl/Cmd+P (or Ctrl/Cmd+K): find a page by its title and open it. */
export function QuickFind(props: { ws: Workspace; open: boolean; onOpenChange(open: boolean): void }) {
  const version = useFolderVersion(props.ws.folder);
  const [query, setQuery] = createSignal("");
  const all = createMemo(() => (version(), props.open ? findablePages(props.ws) : []));
  // Title matches first (best first), then pages found by where they are.
  const hits = createMemo(() => {
    const q = query().trim();
    if (!q) return all();
    return all()
      .map((hit) => ({ hit, score: Math.max(defaultFilter(hit.name, q), defaultFilter(hit.path, q) / 2) }))
      .filter((x) => x.score > 0)
      .sort((a, b) => b.score - a.score)
      .map((x) => x.hit);
  });
  // Members of a cloud workspace also search inside pages, on the server.
  const canSearchText = !!props.ws.session && props.ws.role !== "guest";
  const [textHits, setTextHits] = createSignal<Array<Hit & { snippet: string }>>([]);
  let pending: AbortController | undefined;
  let timer: ReturnType<typeof setTimeout> | undefined;
  createEffect(
    on(query, (q) => {
      clearTimeout(timer);
      pending?.abort();
      if (!canSearchText || q.trim().length < 2) return setTextHits([]);
      timer = setTimeout(async () => {
        pending = new AbortController();
        try {
          const { hits } = await props.ws.session!.search(props.ws.id, q, pending.signal);
          const byId = new Map(all().map((h) => [h.id, h]));
          setTextHits(hits.flatMap((h) => (byId.has(h.oid) ? [{ ...byId.get(h.oid)!, snippet: h.snippet }] : [])));
        } catch {
          /* offline, or a newer query took over: titles still work */
        }
      }, 200);
    }),
  );
  onCleanup(() => {
    clearTimeout(timer);
    pending?.abort();
  });
  // Pages found by their text that the titles did not already find.
  const moreHits = createMemo(() => {
    const shown = new Set(hits().map((h) => h.id));
    return textHits().filter((h) => !shown.has(h.id));
  });

  const pick = (id: string) => {
    props.onOpenChange(false);
    setQuery("");
    go({ name: "page", id });
  };
  return (
    <Dialog open={props.open} onOpenChange={props.onOpenChange}>
      <DialogContent class="dt-find">
        <DialogTitle class="dt-sr-only">Find a page</DialogTitle>
        <Command label="Find a page" loop shouldFilter={false}>
          <CommandInput placeholder="Find a page…" value={query()} onValueChange={setQuery} autofocus />
          <CommandList>
            <Show when={hits().length === 0 && moreHits().length === 0}>
              <div cmdk-empty="">{canSearchText ? "No page has that in its title or text." : "No page is called that."}</div>
            </Show>
            <For each={hits()}>
              {(hit) => (
                <CommandItem value={hit.id} onSelect={() => pick(hit.id)}>
                  <span class="dt-find-icon">{hit.icon || <Icon name={hit.kind === "database" ? "chart" : "file"} size={14} />}</span>
                  <span class="dt-find-name">{hit.name}</span>
                  <Show when={hit.path}>
                    <span class="dt-find-path">{hit.path}</span>
                  </Show>
                </CommandItem>
              )}
            </For>
            <Show when={moreHits().length > 0}>
              <CommandGroup heading="In the text">
                <For each={moreHits()}>
                  {(hit) => (
                    <CommandItem value={`text:${hit.id}`} onSelect={() => pick(hit.id)} class="dt-find-text">
                      <span class="dt-find-icon">{hit.icon || <Icon name="file" size={14} />}</span>
                      <span class="dt-find-body">
                        <span class="dt-find-name">{hit.name}</span>
                        <span class="dt-find-snippet">
                          <Snippet text={hit.snippet} />
                        </span>
                      </span>
                    </CommandItem>
                  )}
                </For>
              </CommandGroup>
            </Show>
          </CommandList>
        </Command>
      </DialogContent>
    </Dialog>
  );
}

/** A snippet from the server, matches marked (as text: nothing in it is HTML). */
function Snippet(props: { text: string }) {
  const parts = () => props.text.split(/(\u0002[^\u0003]*\u0003)/).filter(Boolean);
  return <For each={parts()}>{(p) => (p.startsWith("\u0002") ? <mark>{p.slice(1, -1)}</mark> : <>{p.replace(/\s+/g, " ")}</>)}</For>;
}

/** Open quick find on Ctrl/Cmd+P or Ctrl/Cmd+K, anywhere in the app. */
export function useQuickFindShortcut(open: () => void) {
  const onKey = (e: KeyboardEvent) => {
    if (!(e.ctrlKey || e.metaKey) || e.altKey || e.shiftKey) return;
    if (e.key === "p" || e.key === "k") {
      e.preventDefault();
      open();
    }
  };
  window.addEventListener("keydown", onKey);
  onCleanup(() => window.removeEventListener("keydown", onKey));
}
