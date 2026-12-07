import { Match, Show, Switch, createResource } from "solid-js";
import { SidebarProvider } from "@algorisys/zen-ui-solid";
import { PageView } from "./PageView";
import { route } from "./route";
import { Sidebar } from "./Sidebar";
import { createStore } from "./storage";
import { TrashView } from "./TrashView";
import { openLocalWorkspace } from "./workspace";

export function App() {
  const [ws] = createResource(() => openLocalWorkspace(createStore()));

  return (
    <Show when={ws()} fallback={<p class="dt-empty">{ws.error ? `Could not open the workspace: ${ws.error}` : "Opening…"}</p>}>
      {(w) => (
        <SidebarProvider overlay={{ below: 720 }}>
          <div class="dt-shell">
            <Sidebar ws={w()} />
            <main class="dt-main">
              <Switch fallback={<p class="dt-empty">Pick a page in the sidebar, or add one with +.</p>}>
                <Match when={(() => { const r = route(); return r.name === "page" ? r.id : null; })()} keyed>
                  {(id) => <PageView ws={w()} pageId={id} />}
                </Match>
                <Match when={route().name === "trash"}>
                  <TrashView ws={w()} />
                </Match>
              </Switch>
            </main>
          </div>
        </SidebarProvider>
      )}
    </Show>
  );
}
