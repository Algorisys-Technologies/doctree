import { For, Show, createResource, createSignal } from "solid-js";
import { Button, Sheet, SheetContent, SheetTitle, toast } from "@algorisys/zen-ui-solid";
import { BlockEditor } from "@doctree/block-editor-solid";
import { jsonAdapter, schema } from "@doctree/block-editor-core";
import { CollabKind } from "@doctree/model";
import { prosemirrorToYXmlFragment } from "y-prosemirror";
import { databaseEmbeds } from "./database/InlineDatabase";
import { contentOf, type Workspace } from "./workspace";
import { renderMath } from "./math";
import { pageEmbeds } from "./links/SubPage";
import { tocEmbeds } from "./blocks/Toc";
import { linkEmbeds } from "./blocks/Links";
import { syncedEmbeds } from "./blocks/Synced";

const when = new Intl.DateTimeFormat(undefined, { dateStyle: "medium", timeStyle: "medium" });

/**
 * A page's earlier versions: pick one to see it, and restore it. Restoring
 * first saves the page as it is now, then edits the page to match the old
 * version. The change syncs like any edit, and the version saved just before
 * brings the page back if the restore was a mistake.
 */
export function VersionHistory(props: { ws: Workspace; pageId: string; open: boolean; onOpenChange(open: boolean): void }) {
  const session = () => props.ws.session!;
  const [list, { refetch }] = createResource(
    () => props.open && props.pageId,
    async (pageId) => (await session().versions(props.ws.id, pageId)).versions,
  );
  const [picked, setPicked] = createSignal<number | null>(null);
  const [preview] = createResource(picked, async (id) => (await session().version(props.ws.id, props.pageId, id)).doc);
  const [restoring, setRestoring] = createSignal(false);

  const restore = async () => {
    const doc = preview();
    if (!doc) return;
    setRestoring(true);
    try {
      await session().saveVersion(props.ws.id, props.pageId);
      const node = schema.nodeFromJSON(doc);
      const page = props.ws.openCollab(props.pageId, CollabKind.Document);
      try {
        await page.ready;
        // Changes only what differs, as one edit.
        prosemirrorToYXmlFragment(node, contentOf(page.doc));
      } finally {
        void page.destroy();
      }
      toast.success(`Restored the version of ${when.format(new Date(list()!.find((v) => v.id === picked())!.createdAt))}.`);
      props.onOpenChange(false);
      setPicked(null);
      void refetch();
    } catch (e) {
      toast.error(`Could not restore it: ${(e as Error).message}`);
    } finally {
      setRestoring(false);
    }
  };

  return (
    <Sheet open={props.open} onOpenChange={props.onOpenChange}>
      <SheetContent side="right" class="dt-versions">
        <SheetTitle>Version history</SheetTitle>
        <div class="dt-versions-body">
          <nav class="dt-versions-list" aria-label="Versions">
            <Show when={!list.loading} fallback={<p class="dt-muted dt-small">Loading…</p>}>
              <Show
                when={list()?.length}
                fallback={
                  <p class="dt-muted dt-small">
                    No versions yet. A page keeps a version of itself every ten minutes or so while it is being edited.
                  </p>
                }
              >
                <For each={list()}>
                  {(v, i) => (
                    <button
                      type="button"
                      class="dt-version"
                      aria-current={picked() === v.id ? "true" : undefined}
                      onClick={() => setPicked(v.id)}
                    >
                      {when.format(new Date(v.createdAt))}
                      <Show when={i() === 0}>
                        <span class="dt-muted dt-small"> · latest</span>
                      </Show>
                    </button>
                  )}
                </For>
              </Show>
            </Show>
            <Show when={list.error}>
              <p class="dt-ai-error">Could not load the versions.</p>
            </Show>
          </nav>
          <section class="dt-versions-preview" aria-label="The version's content">
            <Show when={picked()} fallback={<p class="dt-muted dt-small">Pick a version to see it.</p>}>
              <Show when={preview()} keyed fallback={<p class="dt-muted dt-small">{preview.error ? "Could not load it." : "Loading…"}</p>}>
                {(doc) => (
                  <>
                    <div class="dt-versions-actions">
                      <Show when={props.ws.canEdit(props.pageId)}>
                        <Button size="sm" disabled={restoring()} onClick={() => void restore()}>
                          {restoring() ? "Restoring…" : "Restore this version"}
                        </Button>
                      </Show>
                    </div>
                    <BlockEditor
                      class="dt-editor dt-version-doc"
                      adapter={jsonAdapter({ content: doc })}
                      files={props.ws.files}
                      embeds={(host, attrs, ctx) => databaseEmbeds(props.ws)(host, attrs, ctx) ?? pageEmbeds(props.ws)(host, attrs, ctx) ?? tocEmbeds(host, attrs, ctx) ?? linkEmbeds(props.ws.session, props.ws.id)(host, attrs, ctx) ?? syncedEmbeds(props.ws)(host, attrs, ctx)}
                      math={renderMath}
                      editable={false}
                    />
                  </>
                )}
              </Show>
            </Show>
          </section>
        </div>
      </SheetContent>
    </Sheet>
  );
}
