/**
 * Doctree's client data layer: durable local storage for Yjs docs now
 * (Phase 1), the sync engine with the server next (Phase 2).
 */
export { MemoryDocStore, type DocStore } from "./store";
export { IdbDocStore } from "./idb";
export { openDoc, FROM_STORE, type PersistedDoc } from "./persist";
export { CollabKind } from "@doctree/model";
