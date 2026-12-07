import * as Y from "yjs";
import { Folder } from "@doctree/model";

/**
 * Phase 0: an in-memory workspace with sample pages, so the shell has something
 * to show. Phase 1 loads it from local storage; Phase 2 syncs it with the server.
 */
export function sampleWorkspace(): Folder {
  const me = "local-user";
  const folder = new Folder(new Y.Doc(), "workspace");
  const general = folder.addPage(folder.rootId, { name: "General", kind: "space" }, me);
  const welcome = folder.addPage(general, { name: "Welcome to Doctree", kind: "document" }, me);
  folder.addPage(welcome, { name: "Getting started", kind: "document" }, me);
  folder.addPage(general, { name: "Tasks", kind: "database" }, me);
  const priv = folder.addPage(folder.rootId, { name: "Private", kind: "space" }, me);
  folder.addPage(priv, { name: "Notes", kind: "document" }, me);
  return folder;
}
