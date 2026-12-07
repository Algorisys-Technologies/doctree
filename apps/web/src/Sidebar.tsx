import { For, createMemo, createSignal, type JSX } from "solid-js";
import {
  Icon,
  Search,
  Sidebar as ZenSidebar,
  SidebarContent,
  SidebarFooter,
  SidebarHeader,
  SidebarHeaderLabel,
  Tree,
  type TreeNode,
} from "@algorisys/zen-ui-solid";
import type { TreeItem } from "@doctree/model";
import { go, route } from "./route";
import { useDocVersion } from "./reactive";
import type { Workspace } from "./workspace";

/** A small icon button inside a tree row; it must not select the row. */
function RowButton(props: { label: string; icon: "plus" | "trash"; onClick: () => void }) {
  return (
    <button
      type="button"
      class="dt-row-btn"
      aria-label={props.label}
      title={props.label}
      onClick={(e) => {
        e.stopPropagation();
        props.onClick();
      }}
      onKeyDown={(e) => e.stopPropagation()}
    >
      <Icon name={props.icon} size={14} />
    </button>
  );
}

export function Sidebar(props: { ws: Workspace }) {
  const folder = props.ws.folder;
  const version = useDocVersion(folder.doc);
  const [expanded, setExpanded] = createSignal<string[]>([]);
  const [filter, setFilter] = createSignal("");

  const spaces = createMemo(() => {
    version();
    return folder.tree();
  });

  const selected = () => {
    const r = route();
    return r.name === "page" ? r.id : null;
  };

  const addPage = (parentId: string) => {
    const id = folder.addPage(parentId, { name: "", kind: "document" }, props.ws.userId);
    if (parentId !== folder.rootId) setExpanded((e) => (e.includes(parentId) ? e : [...e, parentId]));
    go({ name: "page", id });
  };

  const trash = (id: string) => {
    folder.moveToTrash(id, props.ws.userId);
    const r = route();
    if (r.name === "page" && folder.isTrashed(r.id)) go({ name: "home" });
  };

  const matches = (item: TreeItem, q: string): boolean =>
    item.name.toLowerCase().includes(q) || item.children.some((c) => matches(c, q));

  const toNodes = (items: TreeItem[]): TreeNode[] => {
    const q = filter().trim().toLowerCase();
    return items
      .filter((item) => !q || matches(item, q))
      .map((item) => ({
        id: item.id,
        label: (
          <span class="dt-row">
            <span class="dt-row-name">
              {item.icon ? `${item.icon} ` : ""}
              {item.name || "Untitled"}
            </span>
            <span class="dt-row-actions">
              <RowButton label="Add a page inside" icon="plus" onClick={() => addPage(item.id)} />
              <RowButton label="Move to trash" icon="trash" onClick={() => trash(item.id)} />
            </span>
          </span>
        ) as JSX.Element,
        icon: (item.icon ? undefined : item.kind === "database" ? "chart" : "file") as TreeNode["icon"],
        children: item.children.length ? toNodes(item.children) : undefined,
      }));
  };

  // While filtering, show every match expanded.
  const allIds = (items: TreeItem[]): string[] => items.flatMap((i) => [i.id, ...allIds(i.children)]);
  const shownExpanded = () => (filter().trim() ? allIds(spaces()) : expanded());

  return (
    <ZenSidebar class="dt-sidebar">
      <SidebarHeader>
        <SidebarHeaderLabel>Doctree</SidebarHeaderLabel>
      </SidebarHeader>
      <SidebarContent>
        <div class="dt-search">
          <Search size="sm" placeholder="Filter pages" aria-label="Filter pages" value={filter()} onValueChange={setFilter} />
        </div>
        <For each={spaces()}>
          {(space) => (
            <section class="dt-space">
              <div class="dt-space-head">
                <h2 class="dt-space-title">{space.name}</h2>
                <RowButton label={`Add a page to ${space.name}`} icon="plus" onClick={() => addPage(space.id)} />
              </div>
              <Tree
                aria-label={space.name}
                density="compact"
                items={toNodes(space.children)}
                expanded={shownExpanded()}
                onExpandedChange={setExpanded}
                selected={selected()}
                onSelectedChange={(id) => go({ name: "page", id })}
              />
            </section>
          )}
        </For>
      </SidebarContent>
      <SidebarFooter>
        <button type="button" class="dt-footer-btn" aria-current={route().name === "trash" ? "page" : undefined} onClick={() => go({ name: "trash" })}>
          <Icon name="trash" size={16} /> Trash
        </button>
      </SidebarFooter>
    </ZenSidebar>
  );
}
