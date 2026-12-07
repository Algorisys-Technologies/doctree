import { createSignal } from "solid-js";

export type Route = { name: "page"; id: string } | { name: "trash" } | { name: "home" };

function parse(hash: string): Route {
  const m = /^#\/p\/([\w-]+)$/.exec(hash);
  if (m) return { name: "page", id: m[1]! };
  if (hash === "#/trash") return { name: "trash" };
  return { name: "home" };
}

const [route, setRoute] = createSignal<Route>(parse(location.hash));
window.addEventListener("hashchange", () => setRoute(parse(location.hash)));

export { route };

export function go(to: Route) {
  location.hash = to.name === "page" ? `#/p/${to.id}` : to.name === "trash" ? "#/trash" : "";
}
