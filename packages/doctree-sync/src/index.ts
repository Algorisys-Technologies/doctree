/** Doctree's client data layer: durable local storage for Yjs docs and the sync engine. */
export { MemoryDocStore, type DocStore, type StoredUpdate } from "./store";
export { IdbDocStore } from "./idb";
export { openDoc, FROM_STORE, type PersistedDoc } from "./persist";
export { SyncClient, FROM_SERVER, type SyncClientOptions, type SyncStatus } from "./client";
export { TabChannel, electLeader, FROM_TAB, type TabMessage, type TabPort, type TabChannelEvents } from "./tabs";
export { LocalDirtyStore, MemoryDirtyStore, type DirtyStore } from "./dirty";
export { ChangedTopic, bytesToUuid, decodeFrame, encodeFrame, uuidToBytes, type Frame } from "./proto";
export { CollabKind } from "@doctree/model";
