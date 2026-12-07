import * as Y from "yjs";

/** Maps an id of the original to the id of its copy (and leaves anything else as it is). */
export type IdMap = (s: string) => string;

export type CopyKind = "document" | "database" | "row";

/**
 * Copy one doc's content into another (empty) doc, swapping ids through
 * `map` wherever they appear: map keys, strings, element attributes. Ids are
 * UUIDs, so nothing else can match by accident. Only the current content is
 * copied, never history.
 *
 * `stamp` replaces who/when of the copy: rows' `createdAt`/`createdBy` in a
 * database, and a row's `editedAt`/`editedBy`.
 */
export function copyDoc(from: Y.Doc, to: Y.Doc, kind: CopyKind, map: IdMap, stamp: { by: string; at: number }) {
  to.transact(() => {
    if (kind === "document") {
      const src = from.getXmlFragment("content");
      const dst = to.getXmlFragment("content");
      dst.insert(
        dst.length,
        src.toArray().map((n) => cloneXml(n, map)),
      );
      return;
    }
    const roots = kind === "database" ? ["fields", "rows", "views"] : ["cells", "meta"];
    for (const name of roots) {
      const src = from.getMap(name);
      const dst = to.getMap(name);
      for (const [k, v] of src) dst.set(map(k), cloneValue(v, map));
    }
    if (kind === "database") {
      for (const row of to.getMap<Y.Map<unknown>>("rows").values()) {
        if (!(row instanceof Y.Map)) continue;
        row.set("createdAt", stamp.at);
        row.set("createdBy", stamp.by);
      }
    } else if (kind === "row") {
      const meta = to.getMap("meta");
      meta.set("editedAt", stamp.at);
      meta.set("editedBy", stamp.by);
    }
  });
}

function cloneValue(v: unknown, map: IdMap): unknown {
  if (v instanceof Y.Map) {
    const m = new Y.Map<unknown>();
    for (const [k, x] of v) m.set(map(k), cloneValue(x, map));
    return m;
  }
  if (v instanceof Y.Array) {
    const a = new Y.Array<unknown>();
    a.push(v.toArray().map((x) => cloneValue(x, map)));
    return a;
  }
  if (v instanceof Y.Text) return v.clone();
  return clonePlain(v, map);
}

function clonePlain(v: unknown, map: IdMap): unknown {
  if (typeof v === "string") return map(v);
  if (Array.isArray(v)) return v.map((x) => clonePlain(x, map));
  if (v && typeof v === "object" && !(v instanceof Uint8Array)) {
    return Object.fromEntries(Object.entries(v).map(([k, x]) => [map(k), clonePlain(x, map)]));
  }
  return v;
}

/** Our docs hold elements and text only (no hooks). */
function cloneXml(node: Y.XmlElement | Y.XmlText | Y.XmlHook, map: IdMap): Y.XmlElement | Y.XmlText {
  if (node instanceof Y.XmlElement) {
    const el = new Y.XmlElement(node.nodeName);
    for (const [k, v] of Object.entries(node.getAttributes())) el.setAttribute(k, clonePlain(v, map) as string);
    el.insert(
      0,
      node.toArray().map((c) => cloneXml(c, map)),
    );
    return el;
  }
  return node.clone() as Y.XmlText;
}
