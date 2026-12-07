import { Show, createEffect, on } from "solid-js";
import { Icon, SidebarTrigger, useSidebar } from "@algorisys/zen-ui-solid";
import { route } from "./route";
import { useFolderVersion } from "./reactive";
import type { Workspace } from "./workspace";

/**
 * On narrow screens the sidebar is an overlay: this bar opens it, says where
 * we are, and closes the overlay once a page is picked.
 */
export function MobileBar(props: { ws: Workspace; onFind(): void }) {
  const sidebar = useSidebar();
  const version = useFolderVersion(props.ws.folder);
  const title = () => {
    version();
    const r = route();
    if (r.name === "trash") return "Trash";
    if (r.name !== "page") return props.ws.name;
    const m = props.ws.folder.meta(r.id);
    return m ? `${m.icon ? `${m.icon} ` : ""}${m.name || "Untitled"}` : props.ws.name;
  };
  // Picking a page in the overlay shows the page.
  createEffect(on(route, () => sidebar.overlayActive() && sidebar.setCollapsed(true), { defer: true }));
  return (
    <Show when={sidebar.overlayActive()}>
      <header class="dt-mobile-bar">
        <SidebarTrigger class="dt-icon-btn" aria-label="Pages">
          <Icon name="menu" size={18} />
        </SidebarTrigger>
        <span class="dt-mobile-title">{title()}</span>
        <button type="button" class="dt-icon-btn" aria-label="Find a page" onClick={props.onFind}>
          <Icon name="search" size={18} />
        </button>
      </header>
    </Show>
  );
}
