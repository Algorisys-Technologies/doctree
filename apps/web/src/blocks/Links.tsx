import { Show, createResource, createSignal } from "solid-js";
import { render } from "solid-js/web";
import { Button, Icon, Input, toast } from "@algorisys/zen-ui-solid";
import { insertEmbed, type BlockItem, type EmbedAttrs, type EmbedContext, type EmbedRenderer } from "@doctree/block-editor-core";
import type { LinkPreview, Session } from "../api";
import { embedTarget } from "./providers";

const isWebLink = (s: string) => /^https?:\/\/[^\s]+$/i.test(s.trim());
const hostOf = (url: string) => {
  try {
    return new URL(url).hostname.replace(/^www\./, "");
  } catch {
    return url;
  }
};

/** Previews already asked for, by address (a page shows a bookmark many times as it is redrawn). */
const previews = new Map<string, Promise<LinkPreview | null>>();
function previewOf(session: Session | undefined, workspaceId: string, url: string): Promise<LinkPreview | null> {
  if (!session) return Promise.resolve(null);
  let p = previews.get(url);
  if (!p) {
    p = session.linkPreview(workspaceId, url).catch(() => null);
    previews.set(url, p);
  }
  return p;
}

/** Where a new bookmark or embed asks for its address. */
function LinkInput(props: { kind: "bookmark" | "web"; ctx: EmbedContext }) {
  const [value, setValue] = createSignal("");
  // Just made: type the address straight away (the editor had the focus).
  const focus = (el: HTMLInputElement) => setTimeout(() => el.isConnected && el.focus(), 0);
  const submit = (e: SubmitEvent) => {
    e.preventDefault();
    const url = value().trim();
    if (!isWebLink(url)) return toast.error("Paste a web address that starts with http:// or https://.");
    if (props.kind === "web" && !embedTarget(url)) {
      toast("That site cannot be shown inside a page, so it is a bookmark.");
      props.ctx.set({ kind: "bookmark", ref: url });
      return;
    }
    props.ctx.set({ ref: url });
  };
  return (
    <form class="dt-link-input" onSubmit={submit}>
      <Icon name="external-link" size={16} />
      <Input
        aria-label={props.kind === "web" ? "Address to embed" : "Address to bookmark"}
        placeholder={props.kind === "web" ? "Paste a YouTube, Vimeo, Figma, Loom, CodePen, Spotify or Google Docs link" : "Paste a link"}
        value={value()}
        onInput={(e) => setValue(e.currentTarget.value)}
        ref={(el) => props.ctx.editable && focus(el)}
      />
      <Button type="submit" size="sm">
        {props.kind === "web" ? "Embed" : "Add"}
      </Button>
    </form>
  );
}

/** A card for a web page: its title, description, site and picture. */
function Bookmark(props: { url: string; session?: Session; workspaceId: string }) {
  const [preview] = createResource(
    () => props.url,
    (url) => previewOf(props.session, props.workspaceId, url),
  );
  const p = () => preview() ?? null;
  return (
    <a class="dt-bookmark" href={props.url} target="_blank" rel="noopener noreferrer nofollow">
      <span class="dt-bookmark-text">
        <span class="dt-bookmark-title">{p()?.title || hostOf(props.url)}</span>
        <Show when={p()?.description}>
          <span class="dt-bookmark-desc">{p()!.description}</span>
        </Show>
        <span class="dt-bookmark-site">
          <Show when={p()?.icon}>
            <img src={p()!.icon!} alt="" width="14" height="14" referrerpolicy="no-referrer" onError={(e) => e.currentTarget.remove()} />
          </Show>
          {p()?.site_name ? `${p()!.site_name} · ${hostOf(props.url)}` : props.url}
        </span>
      </span>
      <Show when={p()?.image}>
        <img class="dt-bookmark-image" src={p()!.image!} alt="" loading="lazy" referrerpolicy="no-referrer" onError={(e) => e.currentTarget.remove()} />
      </Show>
    </a>
  );
}

/** A known site's player or viewer, in a sandboxed frame. */
function WebEmbed(props: { url: string }) {
  const target = () => embedTarget(props.url);
  return (
    <Show when={target()} fallback={<Bookmark url={props.url} workspaceId="" />}>
      {(t) => (
        <figure class="dt-web-embed">
          <div class="dt-web-frame" style={t().ratio ? { "aspect-ratio": String(t().ratio) } : { height: `${t().height}px` }}>
            <iframe
              src={t().src}
              title={`${t().provider}: ${props.url}`}
              loading="lazy"
              referrerpolicy="strict-origin-when-cross-origin"
              sandbox="allow-scripts allow-same-origin allow-popups allow-popups-to-escape-sandbox allow-presentation allow-forms"
              allow="fullscreen; picture-in-picture; encrypted-media; clipboard-write"
            />
          </div>
          <figcaption class="dt-muted dt-small">
            <a href={props.url} target="_blank" rel="noopener noreferrer nofollow">
              {t().provider} · {hostOf(props.url)}
            </a>
          </figcaption>
        </figure>
      )}
    </Show>
  );
}

function LinkBlock(props: { attrs: EmbedAttrs; ctx: EmbedContext; session?: Session; workspaceId: string }) {
  const kind = () => (props.attrs.kind === "web" ? "web" : "bookmark");
  return (
    <Show
      when={isWebLink(props.attrs.ref)}
      fallback={
        <Show when={props.ctx.editable} fallback={<p class="dt-muted dt-small">An empty {kind() === "web" ? "embed" : "bookmark"}.</p>}>
          <LinkInput kind={kind()} ctx={props.ctx} />
        </Show>
      }
    >
      <Show when={kind() === "web"} fallback={<Bookmark url={props.attrs.ref} session={props.session} workspaceId={props.workspaceId} />}>
        <WebEmbed url={props.attrs.ref} />
      </Show>
    </Show>
  );
}

/**
 * Draws `bookmark` and `web` embeds. Previews come from the server for
 * workspaces in the cloud; elsewhere a bookmark shows the address.
 */
export function linkEmbeds(session: Session | undefined, workspaceId: string): EmbedRenderer {
  return (host, attrs, ctx) => {
    if (attrs.kind !== "bookmark" && attrs.kind !== "web") return undefined;
    const [state, setState] = createSignal({ attrs, ctx });
    const dispose = render(() => <LinkBlock attrs={state().attrs} ctx={state().ctx} session={session} workspaceId={workspaceId} />, host);
    return {
      update: (next, nextCtx) => setState({ attrs: next, ctx: nextCtx }),
      destroy: dispose,
    };
  };
}

export const linkBlockItems: BlockItem[] = [
  {
    id: "bookmark",
    group: "Media",
    title: "Bookmark",
    description: "A card for a web page",
    icon: "🔖",
    keywords: ["bookmark", "link", "url", "web", "card", "preview"],
    command: insertEmbed("bookmark", ""),
  },
  {
    id: "web-embed",
    group: "Media",
    title: "Embed",
    description: "A video, design, map or document from the web",
    icon: "▶",
    keywords: ["embed", "video", "youtube", "vimeo", "figma", "loom", "codepen", "spotify", "google docs", "maps", "iframe"],
    command: insertEmbed("web", ""),
  },
];
