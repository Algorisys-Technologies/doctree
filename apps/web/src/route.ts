import { createSignal } from "solid-js";

/** A page, and optionally a comment thread on it, or a row of it (a database), to show. */
export type Route = { name: "page"; id: string; thread?: string; row?: string } | { name: "trash" } | { name: "home" };

/** `#/p/<page>`, `…?thread=<thread>`, `…?row=<row>`, or the same after `#/w/<workspace>` (links in emails). */
const PAGE = /^#(?:\/w\/([\w-]+))?\/p\/([\w-]+)(?:\?(thread|row)=([\w-]+))?$/;

function parse(hash: string): Route {
  const m = PAGE.exec(hash);
  if (!m) return hash === "#/trash" ? { name: "trash" } : { name: "home" };
  const page = { name: "page" as const, id: m[2]! };
  return m[3] === "thread" ? { ...page, thread: m[4] } : m[3] === "row" ? { ...page, row: m[4] } : page;
}

/** The workspace a link names (`#/w/<id>/…`), if any. */
export function linkedWorkspace(hash = location.hash): string | null {
  return PAGE.exec(hash)?.[1] ?? null;
}

/** The same link without its workspace part. */
export function withoutWorkspace(hash = location.hash): string {
  return hash.replace(/^#\/w\/[\w-]+/, "#");
}

const [route, setRoute] = createSignal<Route>(parse(location.hash));
window.addEventListener("hashchange", () => setRoute(parse(location.hash)));

export { route };

export function go(to: Route) {
  location.hash =
    to.name === "page"
      ? `#/p/${to.id}${to.thread ? `?thread=${to.thread}` : to.row ? `?row=${to.row}` : ""}`
      : to.name === "trash"
        ? "#/trash"
        : "";
}
