import { createSignal } from "solid-js";

/** A page, and optionally a comment thread on it to show. */
export type Route = { name: "page"; id: string; thread?: string } | { name: "trash" } | { name: "home" };

/** `#/p/<page>`, `#/p/<page>?thread=<thread>`, or the same after `#/w/<workspace>` (links in emails). */
const PAGE = /^#(?:\/w\/([\w-]+))?\/p\/([\w-]+)(?:\?thread=([\w-]+))?$/;

function parse(hash: string): Route {
  const m = PAGE.exec(hash);
  if (m) return m[3] ? { name: "page", id: m[2]!, thread: m[3] } : { name: "page", id: m[2]! };
  if (hash === "#/trash") return { name: "trash" };
  return { name: "home" };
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
    to.name === "page" ? `#/p/${to.id}${to.thread ? `?thread=${to.thread}` : ""}` : to.name === "trash" ? "#/trash" : "";
}
