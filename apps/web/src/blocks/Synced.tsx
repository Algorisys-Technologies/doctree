import { Show, createResource, createSignal, onCleanup } from "solid-js";
import { render } from "solid-js/web";
import { Button, Icon, toast } from "@algorisys/zen-ui-solid";
import { BlockEditor } from "@doctree/block-editor-solid";
import { defaultBlockItems, insertEmbed, schema, type BlockItem, type EmbedAttrs, type EmbedContext, type EmbedRenderer } from "@doctree/block-editor-core";
import { yjsAdapter } from "@doctree/block-editor-core/yjs";
import { CollabKind } from "@doctree/model";
import { yXmlFragmentToProseMirrorRootNode } from "y-prosemirror";
import { databaseEmbeds } from "../database/InlineDatabase";
import { renderMath } from "../math";
import { contentOf, type Workspace } from "../workspace";
import { linkBlockItems, linkEmbeds } from "./Links";
import { tocBlockItem, tocEmbeds } from "./Toc";

/** Synced blocks made in this tab: their docs are new, with nothing to wait for. */
const madeHere = new Set<string>();

/** The HTML the editor reads back as this synced block, for the clipboard. */
export const syncedBlockHtml = (id: string) => `<div data-block-type="embed" data-embed-kind="synced" data-embed-ref="${id}" data-indent="0"></div>`;

/** Put the block on the clipboard as the editor's own HTML, so pasting it makes a synced copy. */
function copyBlock(id: string) {
  const onCopy = (e: ClipboardEvent) => {
    e.clipboardData?.setData("text/html", syncedBlockHtml(id));
    e.clipboardData?.setData("text/plain", "(a synced block: paste it into a Doctree page)");
    e.preventDefault();
    e.stopImmediatePropagation();
  };
  document.addEventListener("copy", onCopy, { capture: true });
  const ok = document.execCommand("copy");
  document.removeEventListener("copy", onCopy, { capture: true });
  if (ok) toast.success("Copied. Paste it into any page of this workspace: every copy stays the same.");
  else toast.error("Could not copy. Select the block by its handle and copy it instead.");
}

function SyncedBlock(props: { ws: Workspace; attrs: EmbedAttrs; ctx: EmbedContext }) {
  const id = props.attrs.ref;
  const handle = props.ws.openCollab(id, CollabKind.Block, { fresh: madeHere.has(id) });
  onCleanup(() => void handle.destroy());
  const [ready] = createResource(() => handle.ready.then(() => true));

  // Inside: what a page has, but not pages, synced blocks or new databases (those belong to one page).
  const databases = databaseEmbeds(props.ws);
  const links = linkEmbeds(props.ws.session, props.ws.id);
  const inner: EmbedRenderer = (host, attrs, ctx) => {
    if (attrs.kind === "synced" || attrs.kind === "page") {
      host.textContent = attrs.kind === "synced" ? "A synced block cannot go inside another one." : "Pages cannot go inside a synced block.";
      host.classList.add("dt-pub-embed");
      return { destroy: () => {} };
    }
    return databases(host, attrs, ctx) ?? tocEmbeds(host, attrs, ctx) ?? links(host, attrs, ctx);
  };
  const items: BlockItem[] = [...defaultBlockItems(), tocBlockItem, ...linkBlockItems];

  const unsync = () => {
    const doc = yXmlFragmentToProseMirrorRootNode(contentOf(handle.doc), schema);
    const blocks = doc.content.toJSON() as unknown[] | null;
    props.ctx.replace(blocks?.length ? blocks : [{ type: "paragraph" }]);
    toast("Unsynced: this copy is ordinary blocks now. Other copies stay synced.");
  };

  return (
    <section class="dt-synced" aria-label="Synced block">
      <header class="dt-synced-bar">
        <span class="dt-synced-label">
          <Icon name="repeat" size={14} /> Synced block
        </span>
        <Show when={!props.ws.closed(id)}>
          <Button size="sm" variant="ghost" onClick={() => copyBlock(id)} title="Copy it to paste into another page">
            Copy and sync
          </Button>
        </Show>
        <Show when={props.ctx.editable && !props.ws.closed(id)}>
          <Button size="sm" variant="ghost" onClick={unsync} title="Turn this copy into ordinary blocks">
            Unsync
          </Button>
        </Show>
      </header>
      <Show
        when={!props.ws.closed(id)}
        fallback={<p class="dt-muted dt-small">This synced block was made on a private page, so only its owner can see it.</p>}
      >
      <Show when={ready()} fallback={<p class="dt-muted dt-small">Loading…</p>}>
        <BlockEditor
          class="dt-editor dt-synced-editor"
          adapter={yjsAdapter({ fragment: contentOf(handle.doc) })}
          editable={props.ctx.editable}
          files={props.ws.files}
          embeds={inner}
          math={renderMath}
          items={items}
        />
      </Show>
      </Show>
    </section>
  );
}

/**
 * Synced blocks: an `embed` of kind `synced` whose `ref` is a doc of its own
 * (kind Block). Every copy shows and edits that doc, so they stay the same.
 */
export function syncedEmbeds(ws: Workspace): EmbedRenderer {
  return (host, attrs, ctx) => {
    if (attrs.kind !== "synced") return undefined;
    if (!attrs.ref) {
      host.textContent = "An empty synced block.";
      return { destroy: () => {} };
    }
    const [state, setState] = createSignal({ attrs, ctx });
    // A new ref (another doc) draws a new block.
    let shown = attrs.ref;
    let dispose = render(() => <SyncedBlock ws={ws} attrs={state().attrs} ctx={state().ctx} />, host);
    return {
      update: (next, nextCtx) => {
        if (next.ref !== shown) {
          shown = next.ref;
          dispose();
          setState({ attrs: next, ctx: nextCtx });
          dispose = render(() => <SyncedBlock ws={ws} attrs={state().attrs} ctx={state().ctx} />, host);
        } else setState({ attrs: next, ctx: nextCtx });
      },
      destroy: () => dispose(),
    };
  };
}

export const syncedBlockItem: BlockItem = {
  id: "synced",
  group: "Basic",
  title: "Synced block",
  description: "Blocks that stay the same on every page you paste them into",
  icon: "⟳",
  keywords: ["synced", "sync", "shared", "reuse", "mirror", "transclusion"],
  command: (state, dispatch, view) => {
    if (!dispatch) return true;
    const id = crypto.randomUUID();
    madeHere.add(id);
    return insertEmbed("synced", id)(state, dispatch, view);
  },
};
