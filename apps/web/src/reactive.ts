import { createSignal, onCleanup, type Accessor } from "solid-js";
import type * as Y from "yjs";
import type { Pages } from "@doctree/model";

/** A signal that changes whenever a Y.Doc changes; read it to re-run on edits. */
export function useDocVersion(doc: Y.Doc): Accessor<number> {
  const [version, setVersion] = createSignal(0);
  const bump = () => setVersion((v) => v + 1);
  doc.on("update", bump);
  onCleanup(() => doc.off("update", bump));
  return version;
}

/** A signal that changes whenever the page tree (either folder) changes. */
export function useFolderVersion(pages: Pages): Accessor<number> {
  const [version, setVersion] = createSignal(0);
  onCleanup(pages.observe(() => setVersion((v) => v + 1)));
  return version;
}
