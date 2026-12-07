import { For, Show, createMemo, createSignal, onCleanup } from "solid-js";
import {
  Command,
  CommandEmpty,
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

interface Hit {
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
            <CommandEmpty>No page is called that.</CommandEmpty>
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
          </CommandList>
        </Command>
      </DialogContent>
    </Dialog>
  );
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
