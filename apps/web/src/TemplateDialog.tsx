import { For, Show, createMemo, createSignal } from "solid-js";
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle, Icon, toast } from "@algorisys/zen-ui-solid";
import { go } from "./route";
import { useFolderVersion } from "./reactive";
import { BUILT_IN, fromPageTemplate } from "./templates";
import type { Workspace } from "./workspace";

/** Pick a template to start a new page from, in the space (or page) `parentId`. */
export function TemplateDialog(props: { ws: Workspace; parentId: string | null; onClose(): void }) {
  const version = useFolderVersion(props.ws.folder);
  const own = createMemo(() => (version(), props.ws.folder.templates()));
  const [busy, setBusy] = createSignal(false);
  const make = async (create: () => Promise<string>) => {
    if (busy()) return;
    setBusy(true);
    try {
      const id = await create();
      props.onClose();
      go({ name: "page", id });
    } catch (e) {
      toast.error(`Could not make the page: ${(e as Error).message}`);
    } finally {
      setBusy(false);
    }
  };
  const parent = () => props.parentId!;
  return (
    <Dialog open={props.parentId !== null} onOpenChange={(open) => !open && props.onClose()}>
      <DialogContent class="dt-templates">
        <DialogHeader>
          <DialogTitle>New page from a template</DialogTitle>
          <DialogDescription>Mark any page as a template from its ⋮ menu to see it here.</DialogDescription>
        </DialogHeader>
        <Show when={own().length > 0}>
          <h3 class="dt-templates-head">This workspace</h3>
          <div class="dt-template-grid">
            <For each={own()}>
              {(t) => (
                <button
                  type="button"
                  class="dt-template"
                  disabled={busy()}
                  onClick={() => void make(() => fromPageTemplate(props.ws, t.id, parent()))}
                >
                  <span class="dt-template-icon">{t.icon || <Icon name={t.kind === "database" ? "chart" : "file"} size={18} />}</span>
                  <span class="dt-template-name">{t.name || "Untitled"}</span>
                </button>
              )}
            </For>
          </div>
        </Show>
        <h3 class="dt-templates-head">Built in</h3>
        <div class="dt-template-grid">
          <For each={BUILT_IN}>
            {(t) => (
              <button type="button" class="dt-template" disabled={busy()} onClick={() => void make(() => t.create(props.ws, parent()))}>
                <span class="dt-template-icon">{t.icon}</span>
                <span class="dt-template-name">{t.name}</span>
                <span class="dt-template-desc">{t.description}</span>
              </button>
            )}
          </For>
        </div>
      </DialogContent>
    </Dialog>
  );
}
