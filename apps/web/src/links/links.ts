import { openMention, type BlockItem, type MentionOptions } from "@doctree/block-editor-core";
import { defaultFilter } from "@algorisys/zen-ui-solid";
import { findablePages, type Hit } from "../QuickFind";
import { go } from "../route";
import type { Workspace } from "../workspace";

/** Pages matching what was typed after "[[": best title matches first. */
export function searchPages(ws: Workspace, query: string, exclude?: string): Hit[] {
  const q = query.trim();
  const pages = findablePages(ws).filter((p) => p.id !== exclude);
  const ranked = q
    ? pages
        .map((p) => ({ p, score: Math.max(defaultFilter(p.name, q), defaultFilter(p.path, q) / 2) }))
        .filter((x) => x.score > 0)
        .sort((a, b) => b.score - a.score)
        .map((x) => x.p)
    : pages;
  return ranked.slice(0, 20);
}

/**
 * Links to pages, written "[[" in a page. A link shows the page's name and
 * icon as they are now; one to a page that is gone (or not shared with this
 * reader) is greyed out.
 */
export function pageMentions(ws: Workspace, pageId: string): MentionOptions {
  return {
    search: (query) =>
      searchPages(ws, query, pageId).map((p) => ({
        kind: "page",
        id: p.id,
        label: p.name,
        icon: p.icon || (p.kind === "database" ? "🗂" : "📄"),
        hint: p.path || undefined,
      })),
    describe(kind, id) {
      if (kind !== "page") return undefined;
      const meta = ws.folder.meta(id);
      if (!meta || ws.folder.isTrashed(id)) return { label: "", icon: "📄", missing: true };
      return { label: meta.name || "Untitled", icon: meta.icon || (meta.kind === "database" ? "🗂" : "📄") };
    },
    open(kind, id) {
      if (kind === "page" && ws.folder.meta(id) && !ws.folder.isTrashed(id)) go({ name: "page", id });
    },
  };
}

/** The "Link to page" item of the "/" menu: opens the "[[" picker. */
export function linkBlockItem(): BlockItem {
  return {
    id: "page-link",
    group: "Basic",
    title: "Link to page",
    description: "Mention another page; it lists this one as a backlink",
    icon: "↗",
    keywords: ["link", "page", "mention", "reference", "backlink"],
    command: (_state, _dispatch, view) => {
      if (view) openMention(view);
      return true;
    },
  };
}
