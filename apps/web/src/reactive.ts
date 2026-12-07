import { createSignal, onCleanup, type Accessor } from "solid-js";
import type * as Y from "yjs";

/** A signal that changes whenever a Y.Doc changes; read it to re-run on edits. */
export function useDocVersion(doc: Y.Doc): Accessor<number> {
  const [version, setVersion] = createSignal(0);
  const bump = () => setVersion((v) => v + 1);
  doc.on("update", bump);
  onCleanup(() => doc.off("update", bump));
  return version;
}
