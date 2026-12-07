# Doctree architecture (v1 plan)

Doctree is a local-first workspace for pages, documents and databases.
Licence: AGPL-3.0 (for now). The block editor packages are written from our own design
only, so they can later move into zen-ui (see "Block editor").

## Stack

| Layer | Choice |
|---|---|
| Server | Rust, axum + tokio, sqlx |
| Server storage | PostgreSQL 16 (+ pgvector later); S3/MinIO for user files only |
| CRDT | Yjs in the clients, `yrs` on the server |
| Realtime | One WebSocket per workspace, binary protobuf frames (prost / protobuf-es) |
| Web UI | SolidJS + Vite + `@algorisys/zen-ui-solid` |
| Desktop + mobile | Tauri 2 wrapping the same Solid UI; Rust side does local storage and OS integration |
| Local storage | IndexedDB in the browser; SQLite (rusqlite) through Tauri commands on desktop and mobile |
| Tooling | bun workspaces for TS, a cargo workspace for Rust |

### A change from the first proposal
The first proposal put the sync engine in a shared Rust core. The editor binds
to **Yjs in JavaScript**, so the documents live in the webview anyway. That makes
it simpler to put the **sync engine in TypeScript** (shared by web, desktop and
mobile). Tauri's Rust side does the durable storage. The storage interface is
the same everywhere: IndexedDB on the web and SQLite on Tauri.

## Repository layout

```
doctree/
  Cargo.toml                 cargo workspace
  package.json               bun workspace
  crates/
    doctree-server/            axum binary: REST + WebSocket
    doctree-collab/            yrs doc store, compaction, sync protocol logic
    doctree-db/                sqlx queries + migrations
    doctree-proto/             .proto files + generated Rust types
  apps/
    web/                     Solid app (also the UI that Tauri loads)
    desktop/                 Tauri 2 shell (src-tauri), desktop + mobile targets
  packages/
    block-editor-core/       framework-agnostic editor engine   (zen-ui-bound)
    block-editor-solid/      Solid binding of the editor        (zen-ui-bound)
    doctree-model/             TS schemas: folder, document, database docs
    doctree-sync/              TS sync engine, storage adapters, API client
  docs/
```

## Data model (Doctree's own schema)

Every collaborative object is one Yjs doc with a UUID id and a `kind`:
`folder`, `user`, `document`, `database`, `row`.

**Folder doc** (one per workspace): the page tree.
- `pages: Map<pageId, Map{name, icon, kind, createdAt, createdBy, updatedAt, updatedBy, cover, extra…}>`.
  Every property is its own key, so concurrent edits to different properties merge cleanly.
- `children: Map<parentId, Array<pageId>>`. Order lives here, so a move is one
  array edit. Top-level "spaces" are pages with `kind = space`.
- `trash: Map<pageId, {deletedAt, deletedBy}>` (shared, like a real trash).

**User doc** (one per user per workspace): favorites, recent pages, the
last-opened page and preferences. These are private to the user, so they
stay out of the shared folder doc.

**Document doc**: `content: XmlFragment` (the editor's block tree, see below)
plus `meta: Map` (title, cover, width, font).

**Database doc**: the schema and the views, with no cell data.
- `fields: Map<fieldId, Map{name, type, options: Map<type, Map>}>`. Options are
  stored per type, so switching a field's type back and forth keeps them.
- `rows: Map<rowId, Map{createdAt, createdBy}>`: which rows belong to the database.
  Deleting a row removes it from this map.
- `views: Map<viewId, Map{name, layout, rowOrder: Array, fieldOrder: Array,
  fieldSettings, filters, sorts, groups, calculations, layoutSettings}>`.
  Filters, sorts and groups are **typed** (schemas in `doctree-model`), not free-form maps.

**Row doc** (one per row, from day one): `cells: Map<fieldId, value>` and
`meta: Map{icon, cover, createdAt, createdBy, updatedAt, updatedBy}`.
- Each cell is its own key, so concurrent edits to different cells merge cleanly.
- Large databases load lazily: the client fetches row docs in batches
  (`POST /collab/batch`) for the rows in view, and syncs the rest in the background.
- To filter, sort and group without loading every row doc, the server keeps a
  derived `row_cell` table that it updates when it compacts a row doc. This is a
  read-only cache; the row docs are the source of truth. The grid uses it for
  large databases (later in Phase 3).
- A row's page body is a separate document doc with id `uuidv5(rowId, "body")`.
- Pages link to databases: a database page, extra view tabs and inline database
  blocks in documents are all folder pages that point at `(databaseId, viewId)`.

Field types, in order: text, number, select, multi-select, checkbox, date,
url, checklist, created/updated time, created/updated by, person, relation,
rollup, formula, media. Relation and rollup are computed when read.

## Block editor (`packages/block-editor-*`)

It is designed to be reusable and to move into zen-ui later. Rules:
- No Doctree imports. Pages, mentions, file uploads and embeds are **plugins** with
  interfaces that the app provides.
- Follows zen-ui's conventions: core logic is framework-agnostic TypeScript, the
  binding is separate, it uses UnoCSS tokens, `cn`, Kobalte popovers and menus,
  and `messages` for text.
- **Engine: ProseMirror** (MIT). It solves contenteditable, IME, selection and
  clipboard, which are the hard parts.
- **Flat block model.** The document is a flat list of blocks; nesting is an
  `indent` attribute, and a block's children are the blocks right after it with
  a deeper indent. Every block has a stable `id`. This keeps splitting, joining,
  collaborative merging and drag-and-drop simple; the tree (list numbering,
  collapsed toggles, "move with children") is derived in `structure.ts`.
  Rules: a block is at most one level deeper than the block above it; indent,
  outdent, move, delete and duplicate act on a block together with its children;
  a moved block takes the indent of the block it lands before.
- **Storage adapters:** `yjs` (via y-prosemirror; this is what Doctree uses, and it
  gives collaborative editing and remote cursors) and `json` (for plain zen-ui use).
- **Layers:** `block-editor-core` is plain TypeScript and DOM (schema, commands,
  keymap, markdown shortcuts, slash-menu state, node views, `createBlockEditor`).
  `block-editor-solid` adds the UI: slash menu, block handle (+, drag, menu) and
  the formatting toolbar.
- Our own work in the editor: the block schema, slash menu, block handles
  (+ and drag), turn-into, markdown shortcuts, paste parsing, inline mentions,
  and block types (lists, todo, toggle, callout, quote, code, math, image/file,
  table, columns, embedded database, sub-page).
- Written from our own design only.

## Sync protocol

One protocol, with no Redis dependency.

- `GET /ws/{workspaceId}` with a token and `since=<seq>`. Frames are protobuf `Envelope`s.
- Messages: `SyncRequest{oid, stateVector}`, `Update{oid, seq, update}`,
  `Awareness{oid, state}` (never stored), `AccessChanged`, `Notice`.
- Handshake per doc: the client sends its state vector. The server replies with
  the diff plus its own state vector, and the client sends back what the server
  is missing.
- The server gives updates a **monotonic `seq` per workspace**. Clients persist
  the last `seq` they saw and resume from it. There are no per-message acks.
- The server sends every update in the workspace to every connection allowed to
  read that doc, so clients never manage subscriptions per document.
- **Persistence:** append to `collab_update(seq bigserial, workspace_id, oid, update)`.
  A compactor merges updates into `collab.state` (and its state vector) once a
  doc has 200 updates, or after 60 seconds idle, then deletes the merged rows.
- **Fan-out:** an in-process `tokio::broadcast` per workspace.
  `LISTEN/NOTIFY` (or Redis) comes in only when we run more than one server.
- **Client:** the Yjs doc is persisted on every update, plus an outbox of updates
  not yet sent. On reconnect the client resumes from `since`, then sends a
  SyncRequest for each open doc and for docs with outbox entries. In the browser,
  one tab holds the socket and the other tabs relay over BroadcastChannel.

## Server

- **Auth:** our own. Passwords (argon2) plus email magic link; JWT access tokens
  plus refresh tokens kept in a table. OAuth (Google, GitHub) via the `oauth2`
  crate later. The first login creates the user and a default workspace.
- **Permissions:** `workspace_member(role: owner|member|guest)` plus per-page
  grants for guests. Checks are plain SQL, with no Casbin.
- **REST:** `/auth/*`, `/workspaces/*`, `/members/*`, `/collab/{oid}` (full
  state, batch), `/files` (S3 presigned upload and download), `/search`,
  `/publish/*` (later), `/ai/*` (later).
- **Tables:** `app_user`, `refresh_token`, `workspace`, `workspace_member`,
  `invite`, `collab(oid, workspace_id, kind, state, state_vector, updated_at,
  deleted_at)`, `collab_update`, `file_object`, and later `collab_index`
  (full-text search + pgvector), `published_page`.
- **Search:** the compactor extracts plain text into a Postgres `tsvector`.
  Embeddings with pgvector come later.

## Phases

0. **Skeleton.** Repos, cargo and bun workspaces, CI checks, the Solid app shell
   with zen-ui, the Tauri shell, Postgres via docker compose.
1. **Local-first pages + editor (single user, offline).** Folder tree in the
   sidebar, create/rename/move/delete pages, trash, the block editor with core
   blocks, IndexedDB and SQLite storage. Web and desktop.
2. **Server + sync.** Auth, workspaces, the WebSocket sync with compaction,
   remote cursors, invites and members, file uploads.
3. **Databases.** Grid (zen-ui data-table/spreadsheet-grid), fields and cell
   editors, filters, sorts and groups, then board, calendar, row pages, and
   inline databases in documents. Then relation, rollup and formula.
4. **Mobile + polish.** Tauri iOS/Android builds and a mobile layout, search
   (Ctrl/Cmd+P), import/export (Markdown), publish, templates.
5. **AI.** Writer actions in the editor, chat over the workspace with pgvector.
