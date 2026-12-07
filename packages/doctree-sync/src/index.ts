/** Doctree's client data layer: durable local storage for Yjs docs and the sync engine. */
export { MemoryDocStore, type DocStore } from "./store";
export { IdbDocStore } from "./idb";
export { openDoc, FROM_STORE, type PersistedDoc } from "./persist";
export { SyncClient, FROM_SERVER, type SyncClientOptions, type SyncStatus } from "./client";
export { LocalDirtyStore, MemoryDirtyStore, type DirtyStore } from "./dirty";
export { bytesToUuid, decodeFrame, encodeFrame, uuidToBytes, type Frame } from "./proto";
export { CollabKind } from "@doctree/model";
