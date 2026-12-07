import { createMemo, createSignal, onCleanup, Show } from "solid-js";
import {
  Search,
  Sidebar,
  SidebarContent,
  SidebarHeader,
  SidebarHeaderLabel,
  SidebarProvider,
  Tree,
  type TreeNode,
} from "@algorisys/zen-ui-solid";
import type { TreeItem } from "@flowy/model";
import { sampleWorkspace } from "./workspace";

function toNodes(items: TreeItem[]): TreeNode[] {
  return items.map((item) => ({
    id: item.id,
    label: item.name || "Untitled",
    icon: (item.kind === "database" ? "chart" : "file") as TreeNode["icon"],
    children: item.children.length ? toNodes(item.children) : undefined,
  }));
}

export function App() {
  const folder = sampleWorkspace();

  // Re-read the tree whenever the folder doc changes.
  const [version, setVersion] = createSignal(0);
  const bump = () => setVersion((v) => v + 1);
  folder.doc.on("update", bump);
  onCleanup(() => folder.doc.off("update", bump));

  const spaces = createMemo(() => {
    version();
    return folder.tree();
  });
  const [selected, setSelected] = createSignal<string | null>(null);
  const page = createMemo(() => {
    version();
    const id = selected();
    return id ? folder.meta(id) : undefined;
  });

  return (
    <SidebarProvider overlay={{ below: 720 }}>
      <div class="flowy-shell">
        <Sidebar class="flowy-sidebar">
          <SidebarHeader>
            <SidebarHeaderLabel>Flowy</SidebarHeaderLabel>
          </SidebarHeader>
          <SidebarContent>
            <div class="flowy-search">
              <Search size="sm" placeholder="Search" aria-label="Search pages" />
            </div>
            {spaces().map((space) => (
              <section class="flowy-space">
                <h2 class="flowy-space-title">{space.name}</h2>
                <Tree
                  aria-label={space.name}
                  density="compact"
                  items={toNodes(space.children)}
                  selected={selected()}
                  onSelectedChange={setSelected}
                />
              </section>
            ))}
          </SidebarContent>
        </Sidebar>
        <main class="flowy-main">
          <Show
            when={page()}
            fallback={<p class="flowy-empty">Pick a page in the sidebar.</p>}
          >
            {(p) => (
              <article class="flowy-page">
                <h1>{p().name}</h1>
                <p class="flowy-muted">
                  {p().kind === "database"
                    ? "Databases arrive in Phase 3."
                    : "The block editor arrives in Phase 1."}
                </p>
              </article>
            )}
          </Show>
        </main>
      </div>
    </SidebarProvider>
  );
}
