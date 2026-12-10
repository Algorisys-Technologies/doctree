# Doctree architecture (v1 plan)

See also: [HLD.md](HLD.md) (the system), [LLD.md](LLD.md) (modules, APIs,
algorithms) and [ERD.md](ERD.md) (tables and Yjs docs).

Doctree is a local-first workspace for pages, documents and databases.
Licence: AGPL-3.0 (for now). The block editor packages are written from our
own design only, so they can later move into zen-ui (see "Block editor").

## Stack

| Layer | Choice |
|---|---|
| Server | Rust, axum + tokio, sqlx |
| Server storage | PostgreSQL 16 (+ pgvector later); user files in any object store (local folder in dev, S3 or S3-compatible in production) |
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
- A database opens every row doc. Their sync requests go out together, in
  `SyncBatch` frames of up to 500, and the server reads each batch from
  Postgres in two queries. From an empty device, 3,000 rows show in about 3
  seconds and the page is usable in under 5 (a debug server on a laptop).
- Opening many docs at once is batched at every step: IndexedDB loads and
  appends asked for in one tick share a transaction; tabs send the
  announcements of one tick as one message; loading a doc does not make Yjs
  encode its content again (no `update` listener while it is applied, and the
  database view listens to `afterTransaction`). The unacknowledged-docs list in
  localStorage is written once per tick. A 10,000-row database opens in about
  4 to 5 seconds, and imports in about 11 (December 2026, release server).
- Views keep each row's computed cells until that row, the fields, or (for
  rollups and formulas) a related database change, and hand the table the same
  row objects; an edit redraws its own row only (`viewRows`, `Grid.tsx`).
- Later, for databases far bigger than that: a derived `row_cell` table that
  the server updates when it compacts a row doc, so it can filter, sort and
  page a view without the client opening every row. A read-only cache; the
  row docs stay the source of truth.
- A row's page body is a separate document doc with id `uuidv5(rowId, "body")`.
- Pages link to databases: a database page, extra view tabs and inline database
  blocks in documents are all folder pages that point at `(databaseId, viewId)`.

Field types, in order: text, number, select, multi-select, checkbox, date,
url, checklist, created/updated time, created/updated by, person, relation,
rollup, formula, media. Relation and rollup are computed when read.

What is built (Phase 3, first part), in `doctree-model/src/database.ts`:
- Field types text, number, select, multi-select, checkbox, date and link.
  One field is primary (the row's title); it cannot be deleted or retyped.
- Cells are never rewritten when a field's type changes. They are read through
  the current type (`readCell`): "12" reads as a number, text that names an
  option reads as that option, and changing the type back shows the old value.
  Select choices are kept whatever the type.
- Views are grids with a manual row order, a field order, hidden fields, and
  typed sorts and filters (`Sort`, `Filter`) that everyone sees. Orders merge:
  rows and fields added concurrently appear after the stored order.
- The database doc of a database page has the page's id. Deleting the page for
  good deletes its row docs too; deleting rows deletes their docs.
- The grid is zen-ui's `DataTable`. Every row doc is opened while the database
  is shown (filters, sorts and totals need every value). Above 100 rows a table
  draws only the rows in view and scrolls inside itself, and a board column
  shows 50 cards at a time ("Show more"). With 1,000 rows the first row shows in
  about 0.3 s, down from 2 s, with a fifth of the memory. An open database
  draws again at most every 100 ms while its rows change, so a first sync of
  thousands of rows is one burst of work, not one per row.
- A row opens as a page in a side sheet: its title, every field as a property,
  and a body of blocks in a document doc whose id is `uuidv5("body", rowId)`,
  so every device finds the same body without asking.
- Board views group rows by a select field, one column per choice plus "No
  value". Dragging a card (or "Move to…" from its menu, for keyboards) sets
  the field and the view's row order.
- Guests can be given a database page: they may open its database doc, its
  rows and the rows' bodies, and edit them if the page was shared for editing.
  The server reads the rows from the database doc (`doctree_collab::database_rows`).
- Calendar views place rows on a month grid by a date field (the week starts
  on the locale's first day). Dragging a card to a day sets its date.
- Grids can be grouped by a select field (the view's `groupBy`, which boards
  use too): one table per option, collapsible, with "+" adding a row to it.
  Dragging rows to reorder is off while grouped.
- Inline databases: the block editor has an `embed` block (`kind`, `ref`)
  whose inside the app draws. Doctree's "/database" adds a child database page
  of the document and embeds it; the document stores only the page id.
- Computed fields: "Created time" (from the database's row entry) and "Last
  edited" (`editedAt` in the row doc's `meta`, set by every `Row.set`). Nobody
  types into them; they sort as text and filter by day.
- Relations link a row to rows of a database (another, or the same one): the
  cell holds row ids, and the field's `options.relation.databaseId` says where.
  `useDatabase` opens the databases relations point to, one level deep, and
  passes them to `Database.cell` as a `CellContext`.
- Rollups sum up a relation's rows (show, count, count values, sum, average,
  smallest, largest) and update live when those rows change.
- Formulas (`formula.ts`) are a small expression language, parsed and
  evaluated by hand (no `eval`): `prop("Name")`, arithmetic, comparisons,
  `and`/`or`/`not`, `if`, `concat`, `round` and a few more. They refer to
  fields by name; a formula that reads itself stops at a depth limit.
- A guest sees a relation's titles only if the linked database is shared with
  them too.
- Person fields hold user ids; "Created by" and "Last edited by" are computed
  (the row entry's `createdBy`, the row doc's `meta.editedBy`). Names come from
  the workspace's member list, cached for offline use. Guests cannot read that
  list, so they see people other than themselves as "Someone".
- Checklist cells are lists of strings, "x:" (done) or "o:" (to do) and the
  text. They show a progress bar; "is complete" filters for all done.
- Media ("Files & media") cells are lists of picture `src`s, uploaded and
  resolved the same way as pictures in pages. They show thumbnails; filters
  ask only whether a cell has any.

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
- **Columns are the one exception.** A columns block holds two to four
  columns, and each column is a flat list of blocks like the page. The
  commands work on "a list of blocks" (the page or a column), so lists,
  indent, Enter, the slash menu and drag-and-drop work the same in a column.
  Columns do not go inside columns. Markdown and search read the columns one
  after the other.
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

One protocol, with no Redis dependency. Schema:
`crates/doctree-proto/proto/sync.proto`; the TypeScript codec is hand-written
(`packages/doctree-sync/src/proto.ts`) and a test on each side pins the same bytes.

- **One WebSocket per open workspace:** `GET /api/workspaces/{id}/sync`. Every
  frame is one protobuf `Envelope`.
- **Auth in the first frame.** The client sends `Hello{access_token}`, so the token never
  appears in a URL or an access log. The server checks membership and answers
  `Notice{code:"ready"}`, or closes with 4401 (bad token) or 4403 (not a member).
- **Attach by state vector.** `SyncRequest{oid, kind, state_vector}` attaches a
  doc. The server answers with what the client is missing (`Update`) and then its own
  state vector (`SyncRequest`). The client answers that with what the server is
  missing. This one exchange covers first load, reconnects, offline edits and
  new devices, so v1 needs no replay log keyed by `seq`. Requests made within
  5 ms of each other go out as one `SyncBatch` (at most 500 per frame), which
  the server answers request by request. The client sends nothing back when
  all it has for the server is deletions the server just sent it (Yjs puts the
  whole delete set in every update).
- **Live updates.** Each client `Update` is validated, appended to Postgres,
  acknowledged (`Ack{oid, seq}`) and relayed to the other sockets attached to the
  doc. The hub knows which sockets have each doc attached and publishes only
  when another one has: a client writing thousands of new rows fills no
  socket's channel, so nobody lags and reconnects. A doc the client detaches
  before its acks arrive still leaves the unacknowledged list when they do.
  Updates already waiting on a socket are stored in one commit (up to 500) and
  acknowledged in order, and the new docs of a `SyncBatch` are created with one
  insert. A 10,000-row CSV import is all on the server about 40 seconds after
  it starts (it took three minutes before, one commit and six queries a row). `seq` is the workspace-wide position from `collab_update`. `Awareness`
  (cursors) is relayed and never stored. `Detach{oid}` stops the relay.
- **Doc ownership.** The first attach creates the `collab` row in the attaching
  workspace. A doc id from another workspace is refused, and only the workspace's
  own id can be its folder doc.
- **Persistence.** Updates are appended to `collab_update`. A background compactor
  merges a doc's log into `collab.state` once it has 100 updates, or after 60
  seconds idle. It deletes exactly the rows it merged; deleting by `seq <=` could
  drop an update that committed late. Readers load the log *before* the state, so a compaction in between only
  yields duplicates, which Yjs ignores.
- **Fan-out:** an in-process `tokio::broadcast` per workspace. A socket that
  falls behind is closed (4409) and repairs itself by reconnecting.
  `LISTEN/NOTIFY` (or Redis) comes in only when we run more than one server.
- **Client** (`SyncClient` in `packages/doctree-sync`):
  - Every doc is saved locally first (IndexedDB or SQLite), then synced.
  - Docs with unacknowledged edits are kept in a dirty list (localStorage).
    They are re-attached in the background at startup and on every reconnect,
    so edits to pages closed while offline still arrive.
  - The client drops the socket when the browser goes offline, or when an update
    stays unacknowledged for 15 seconds, because networks often die without
    closing the socket. It reconnects with jittered exponential backoff.
  - A page whose local copy is empty waits briefly for the server before opening
    its editor. Otherwise the editor's starting paragraph would be merged into
    the shared doc.
  - Only one tab per workspace holds the socket; the others relay through it
    (see "Several tabs" below).

## Server

- **Auth:** our own (`crates/doctree-server/src/auth.rs`).
  - Passwords are hashed with argon2id. An unknown email still costs a full hash
    check, so timing does not reveal which emails have accounts.
  - Access tokens are HS256 JWTs that last 15 minutes. The key comes from
    `DOCTREE_JWT_SECRET`.
  - Refresh tokens are 32 random bytes, stored as SHA-256 hashes, and last 30 days.
    They rotate on each use, and a used token stays valid for 30 seconds so a
    client that lost the response can retry. Sign-out ends a token at once.
  - Sign-up creates the user and a workspace. The server writes that workspace's
    folder doc (a General space) itself, so two devices signing in
    at once never both create it.
  - **Email links** are single-use random tokens stored as hashes (`email_token`):
    - a magic sign-in link lasts 15 minutes and creates the account if needed;
    - a sign-up confirmation link lasts 2 days;
    - an invitation lasts 7 days.
  - Links point at `DOCTREE_APP_URL` (server configuration, never the request) and
    carry the token in the URL fragment. The app removes it from the address bar at once.
  - **Pre-hijacking defence:** following a magic link or invitation proves the
    address. The first time an address is proved that way, a password set before
    verification is removed and its sessions end. Someone who registered an
    address that isn't theirs loses the account to its real owner. The sign-up's
    own confirmation link keeps the password.
  - **Rate limits** (in memory, per process): 10 sign-in attempts per address
    per 15 minutes, 5 emails per recipient per hour, 100 invitations per sender a day.
  - **Mail:** any SMTP server (`DOCTREE_SMTP_URL`). In development that is Mailpit
    from docker compose, with its inbox at http://localhost:8025. With no SMTP
    configured, emails go to the server log. Mail is sent in the background.
  - Later: OAuth (Google, GitHub).
- **Permissions:** `workspace_member(role: owner|member|guest)`. Owners invite anyone
  by email. Following the invitation signs the invitee in (creating the account
  if needed) and makes them a member.
- **Guests:** any member can share one page with someone outside the workspace,
  for viewing or for editing.
  - The invitee joins as a `guest` with a `page_grant(page, user, can_write)`.
    A grant covers the page and every page under it. Sharing again for editing
    upgrades the grant; it never downgrades it.
  - Guests never receive the folder doc, since it names every page.
    `GET /api/workspaces/{id}/shared` returns the tree they may see
    (`doctree_collab::shared_view`), and the client shows it as a local folder.
  - The sync server lets a guest attach only shared documents, and accepts
    updates only on pages shared for editing. When the folder or the grants
    change, it recomputes the guest's access (at most once a second). It sends
    `AccessChanged` for open docs whose access changed, closing those the guest
    lost, and a `tree_changed` notice when the visible tree changed.
  - Guests cannot list members, invite, delete docs, or upload to view-only pages.
    Inviting a guest to the whole workspace makes them a member.
- **Private pages:** each member has a private folder doc, with the id
  `uuidv5("private:" + userId, workspaceId)`, holding their private page tree.
  - The server lets only that member attach it as a folder, and refuses that id
    to anyone else as any other kind of doc, so nobody can take it first.
  - The docs of private pages have an owner (`collab.owner_id`): the server
    refuses them to everyone else, and other members cannot delete them.
    `POST /api/workspaces/{id}/docs/privacy` makes docs private or the
    workspace's again; for a database it takes the rows and their bodies along.
  - When a doc becomes private, connections that have it open get
    `AccessChanged` and close it (an empty hub event on the doc's id).
  - The client sees both folders through `Pages` (doctree-model), which finds a
    page in either and carries a subtree across when it moves. Privacy changes
    are queued until the server confirms them, like deletions.
  - Rows added to a private database become its owner's as the update
    arrives: the server reads the new keys of the database's `rows` map from
    that update alone, and owns the row and body docs, creating them first if
    they do not exist yet. A device that had a page open before it became
    private may keep its local copy.
  - Workspaces made before this had a shared "Private" space. On first load it
    is removed if empty, else renamed "Shared (was Private)".
  - The device-only workspace keeps a "Private" space in its one folder.
- **REST:**
  - Auth: `POST /api/auth/{signup,login,refresh,logout,magic,link}`.
  - `POST /api/invites/accept`, `GET /api/me`, `POST /api/workspaces`.
  - Members and invites: `GET /api/workspaces/{id}/members` and
    `GET|POST|DELETE /api/workspaces/{id}/invites`.
  - Guests: `GET /api/workspaces/{id}/shared`,
    `GET|DELETE /api/workspaces/{id}/pages/{page}/access` and
    `POST /api/workspaces/{id}/pages/{page}/invites`.
  - `POST /api/workspaces/{id}/docs/delete`: deleting for good leaves a tombstone
    with the content wiped, so a device holding a stale copy cannot bring the
    page back.
  - `GET /api/workspaces/{id}/sync` (WebSocket).
  - `POST /api/workspaces/{id}/files` and `GET /api/workspaces/{id}/files/{file}`:
    see Files below.
  - Search: `GET /api/workspaces/{id}/search?q=`.
  - Publish: `POST|DELETE /api/workspaces/{id}/pages/{page}/publish`,
    `GET /api/workspaces/{id}/published`, and for anyone
    `GET /api/public/{slug}` and `GET /api/public/{slug}/files/{file}`.
  - AI: `GET /api/ai` (is it on?) and `POST /api/workspaces/{id}/ai/write`.
- **Files:**
  - Bytes stream through the server into an `object_store` backend, chosen per
    deployment with `DOCTREE_FILE_STORE`: `local` (a folder on the server's
    disk, `DOCTREE_FILES_DIR`; the default, right for a VPS) or `s3` (AWS or
    any S3-compatible store: DigitalOcean Spaces, Contabo, R2, B2, MinIO).
    Nothing holds a whole file in memory. Only members of the owning workspace
    can read a file.
  - An upload without a name (`POST …/files`) must be a picture (PNG, JPEG, GIF,
    WebP, AVIF): image blocks use this. The type is judged from the bytes, never
    from the client, and SVG is refused because it can carry scripts. With a name
    (`POST …/files?name=report.pdf`) any file is taken, for file blocks; the
    name is kept, without any path.
  - Apps choose a file's id (`?id=<uuid>`), so a file goes into the page at
    once, from the device's copy. Offline, the upload waits in a queue in
    IndexedDB and goes when the device is back online (and every minute while
    some wait). Sending an id again returns the stored file, so retries are
    safe; an id another workspace has is refused.
  - Unused files go: every 6 hours the server looks at files uploaded more than
    `DOCTREE_FILE_GRACE_DAYS` ago (30 by default) and deletes those that no doc
    of their workspace mentions: no page, database, waiting update or saved
    version. A doc stores a file as the string `doctree-file:<workspace>/<id>`,
    and Yjs keeps strings whole, so the stored bytes are searched as they are.
    The grace leaves time for undo on a device, offline edits and versions.
  - Limits: `DOCTREE_MAX_UPLOAD_MB` per file (100 by default), 5 GB per
    workspace, 300 uploads per person per hour.
  - Downloads are served with `nosniff`, a sandboxing CSP and immutable caching.
    Pictures show in place; every other file is `application/octet-stream` with
    `Content-Disposition: attachment` and its name, so nothing uploaded runs in
    the app's origin.
  - Documents store `doctree-file:<workspace>/<id>`. The app keeps every file it
    has seen in IndexedDB, so pictures and files open offline. Device-only
    workspaces keep them only there.
  - The editor knows none of this. It takes a `files` handler
    (`upload(file) → src` for pictures, `uploadFile(file) → src` for any file,
    `resolve(src) → url`), shows a placeholder while a pasted or dropped file
    uploads, and inserts its block once the handler has stored it.
- **Several tabs:**
  - Tabs of one workspace share a BroadcastChannel (`TabChannel` in
    `doctree-sync`). A tab opening a doc catches up from tabs that have it,
    using the same state-vector exchange as the server. After that, every edit
    and cursor change is relayed.
  - An edit is saved only by the tab that made it, so storage holds no copies.
  - Only one tab, the leader, holds the server connection. It is chosen with
    Web Locks. It opens a copy of each doc another tab has open and syncs it,
    relaying cursors too. When the leader tab closes, the next tab takes the
    lock, connects, and asks the others to announce their docs again. Without
    Web Locks every tab leads.
  - Refresh tokens rotate, so token refreshes run one tab at a time under a
    Web Lock, and the newest access token is shared.
  - Local storage compaction replaces only the rows that tab has merged
    (`DocStore.compact(oid, state, replaces)`), never rows another tab wrote meanwhile.
  - A closing tab removes its cursors. The server remembers each connection's
    cursors and clears them for everyone when the connection or doc goes away.
- **Static app:** with `DOCTREE_WEB_DIR`, the server also serves the web build,
  so the app and API share an origin. In development Vite proxies `/api`.
- **Tables:** `app_user`, `refresh_token`, `workspace`, `workspace_member`,
  `page_grant`, `collab(oid, workspace_id, kind, state, state_vector, compacted_seq)`,
  `collab_update`, `email_token`, `file_object`. `collab_text` (search), `published_page`. Later: pgvector embeddings.
- **Search:** after each compaction pass, the compactor writes the plain text
  of page docs that changed (and of any never indexed) to `collab_text`, which
  keeps a `tsvector` ('simple' configuration: no stemming, any language).
  - `GET /api/workspaces/{id}/search?q=` is for members. Every word must match;
    the last is a prefix. Pages private to someone else are left out. Snippets
    mark matches with `\u0002`…`\u0003`.
  - Quick find shows these as "In the text" below title matches. Text is
    indexed from compacted state, so a page is findable by new words about a
    minute after they are typed. Database rows, and guests, use titles only.
  - Embeddings with pgvector come later.

## Markdown

- `toMarkdown` and `fromMarkdown` live in the editor core (`markdown.ts`), with
  no dependencies, so any app of the editor gets them.
  - Nesting is two spaces per indent level. Blocks with no Markdown form are
    written as their nearest kind: a toggle as a bullet, a callout as a quote
    that starts with its icon (read back as a callout), underline as `<u>`,
    a line break inside a block as `<br>`.
  - The app writes embeds: an inline database becomes a table of its first
    view, filtered and sorted as that view is.
- Export (the page's ⋮ menu) downloads one `.md` file. Stored pictures are put
  inline as `data:` URLs, so the file stands alone. A database page exports as
  its table.
- Import (the upload button on a space) makes one page per `.md` file. A first
  `# heading` names the page. Pictures given as `data:` URLs, or as relative
  paths to pictures picked along with the files, are stored like pasted ones;
  others keep their web address.

## Publishing

- A member publishes a page of text from its ⋮ menu and gets a link,
  `<server>/#/pub/<slug>`, with a random 128-bit slug. Publishing again keeps
  the link; "Stop publishing" ends it.
- The server answers the public link with the page's name, icon and content
  as ProseMirror JSON, read from the doc as it is now. It never sends the Yjs
  state, which could hold deleted text.
- The link stops working when the page is unpublished, deleted, or in the
  trash, when the publisher leaves the workspace, and when the page is
  private to someone other than the publisher. Pictures are served only if
  the page shows them. Reads are rate-limited per page.
- The web app opens `#/pub/` links in a read-only view with no sign-in.
  Inline databases are not published and show a note in their place.

## Duplicating and templates

- "Duplicate" (a page's ⋮ menu) copies a page and the pages under it, leaving
  out those in the trash. Databases come with their rows and the rows' pages.
  - `copyDoc` (doctree-model) copies a doc's current content, never its
    history, into a new doc. It swaps ids through one map wherever they
    appear: map keys, strings, element attributes. Every copied page and row
    gets a new id, so inline databases, relations and row order point at the
    copies. Ids are UUIDs, so nothing else matches by accident.
  - Content is written before the pages join the tree, so nobody opens an
    empty copy.
- Templates: any page can be marked "Use as a template" (a `template` flag in
  the folder). The template button on a space offers those pages, from both
  folders, and the built-in ones: four pages of text, written as Markdown,
  and a task tracker database with a board and a calendar. Making a page from
  a template is a duplicate.

## Version history

- The compactor saves a page's compacted state in `collab_version` when it
  compacts a document doc and the page has no version from the last 10
  minutes. The latest 50 are kept per page. Other docs have no history.
- `GET /api/workspaces/{id}/docs/{oid}/versions` lists them, newest first;
  `…/versions/{version}` gives one as ProseMirror JSON; `POST …/versions`
  saves the page as it is now (state plus pending updates). Members only,
  and only for pages they may open.
- The page menu's "Version history" shows the list and a read-only preview
  (the block editor over the JSON). Restore first saves the current page as
  a version, then makes the page's Yjs content match the old version with
  y-prosemirror's diffing writer: one ordinary edit, synced like any other.
  Editor undo does not cover it; the version saved just before does.

## Writing with AI

- The server calls one of three providers with its own key: Claude (the
  Messages API), OpenAI (the Responses API) or Gemini
  (`streamGenerateContent`), all over plain HTTP. `DOCTREE_AI_PROVIDER` picks
  one, else the first of `ANTHROPIC_API_KEY`, `OPENAI_API_KEY`,
  `GEMINI_API_KEY` that is set; `DOCTREE_AI_MODEL` overrides the model.
  Without a key, AI is off and the apps hide it. Guests never get it; members
  get 120 requests an hour each.
- A workspace can bring its own key (`ai_settings.rs`). Its owner picks a
  provider, a model (the provider's default if left empty) and a key in AI
  settings (`GET/PUT/DELETE /api/workspaces/{id}/ai`). The key is tried with
  a 16-token request before it is saved, so a bad key or unknown model is
  caught at once (`ai_key`, `ai_model`), then stored encrypted
  (`workspace_ai.key_sealed`, see `vault.rs`) and never sent back: owners see
  its last four characters, members only which provider and model answer.
  Every AI request of the workspace then goes to that provider on that key;
  without settings, the server's own AI answers. Clients are cached per
  workspace and dropped when the settings change. Workspaces can only choose
  the provider, not its address (no requests to arbitrary hosts).
  `DOCTREE_AI_BYOK=off` turns this off.
- `crate::llm` hides the differences. A turn is described once (system
  prompt, messages, tools, effort, length), each provider module turns it
  into its own request and reads its own server-sent events back into text
  and tool calls. A provider's reply is kept as it came and sent back
  unchanged in the next round, so its private parts survive tool rounds:
  Claude's thinking blocks, Gemini's thought signatures, OpenAI's encrypted
  reasoning (nothing is stored at OpenAI: `store: false`).
- `POST /api/workspaces/{id}/ai/write` takes an action (improve, fix, shorter,
  longer, simplify, summarize, continue, or custom with an instruction) and
  the text, and streams the answer back as plain text. It asks for low effort
  (quick, everyday edits); with Claude it turns on server-side fallbacks for
  requests a safety check declines.
- In the editor: an "AI" button in the selection bubble (an app-supplied
  `toolbarExtra`, so the editor package knows nothing of AI) opens a panel
  with quick actions and a free-text instruction; slash items continue
  writing or summarize the page so far. The answer streams into a preview,
  then replaces the selection or goes below it, read as Markdown. If the
  selection changed meanwhile, Replace inserts below instead.
- "Ask your workspace" (`POST /api/workspaces/{id}/ai/ask`, the sidebar's star
  button or Ctrl/Cmd+J) answers questions from the pages. The app sends the
  conversation; the server runs a tool loop with the model, at most 6 rounds,
  with two tools:
  - `search_pages`: pages whose name has one of the words, then the full-text
    index (any of the words, best first).
  - `read_page`: a page's indexed text, or a database as a Markdown table of
    up to 200 rows (fields in the first view's order; select options, people
    and times written out; formulas and rollups left empty).
  Both see what the user sees: the workspace's folder and their own private
  one, never the trash or another member's private pages. The page list
  (names and ids, up to 300) goes in the system prompt, so the model can read
  a page it is asked about by name. The answer streams back as JSON lines
  (`text`, `search`, `read`, `break` before tools run, `error`, `done`), and
  cites pages as `[Name](page:ID)` links that open them. No embeddings: the
  existing index is enough to start, and vectors can come later if questions
  need them.

## Comments and the inbox

- A thread sits on a range of a page's text. The range is two Yjs relative
  positions (`Y.encodeRelativePosition`, made with y-prosemirror's
  `absolutePositionToRelativePosition`), stored in Postgres as bytes
  (`comment_thread.anchor_start`, `anchor_end`) and sent as hex. The server
  never reads them. The page's doc is not touched, so anyone who can open a
  page can comment on it, guests who may only view it included, and comments
  never show up in exports, published pages or versions.
- The editor draws the ranges as decorations (`apps/web/src/comments/plugin.ts`).
  A local edit reaches Yjs only after ProseMirror applies it, so the plugin
  reads the anchors again only when Yjs is up to date (remote changes, undo,
  a refresh after new comments) and otherwise maps the highlights through the
  edit. A range whose text was deleted no longer resolves: its thread is
  listed as "(deleted)". Text deleted and brought back by undo keeps its
  thread until the page is reloaded (Yjs does not store the link between the
  deleted text and its restored copy).
- `GET/POST /api/workspaces/{id}/docs/{oid}/comments` lists a page's threads
  (with the names of everyone in them) and starts one. `POST`/`PATCH
  /comments/{thread}` replies and resolves or reopens; `PATCH`/`DELETE
  /comments/{thread}/{comment}` edits or deletes one's own comment (a thread
  goes with its last comment). A reply reopens a resolved thread. Access is
  `comments::may_open_page`: a member, unless it is someone else's private
  page; a guest, if the page is shared with them.
- Mentions are user ids sent with the comment; the text holds "@Name". The
  server keeps only people who can open the page. A mention puts the comment
  in that person's inbox (`notification`) and emails them a link
  (`#/w/{workspace}/p/{page}?thread={thread}`, which switches workspace if
  needed), at most 20 such emails an hour per person. A new comment also goes
  to the inbox of everyone already in the thread (no email).
- `GET /api/workspaces/{id}/inbox` (`?count=true` for the badge) and `POST
  /inbox/read` (ids, a thread, or everything). Opening a thread marks its
  entries read.
- Changes are pushed over the sync socket as a `Changed` frame: a page's
  comments changed (sent to every socket that has the page attached, so only
  to people who may open it), or a person's inbox changed (sent to that
  person's sockets). The app fetches again; the leader tab relays the note to
  the other tabs. After a reconnect it fetches everything again, since notes
  may have been missed. Polling stays as a fallback: every minute on an open
  page, every two minutes for the badge.
- The side panel lists open threads in the order of the text, then those
  whose text is gone; resolved ones on demand. Below 960px it is a sheet at
  the bottom of the screen. In a read-only editor the selection bubble shows
  only the app's buttons (here, Comment).

## Links between pages

Typing `[[` (or "/Link to page") opens a picker over the workspace's pages.
The pick is an inline `mention` node (`kind: "page"`, `id`, and the `label`
at the time) in the page's doc. The editor draws it with the page's current
name and icon, so a rename shows at once; a link to a page that is in the
trash, or not shared with the reader, is greyed out. In Markdown a link is
`[name](page:<id>)` inside the editor's own round trips, and the page's name
when a page is exported.

The server reads the links when its indexer reads a page's text
(`doctree_collab::page_content`) and keeps them in `page_link`. A page lists
the pages that link to it under its content ("Linked from"), only those the
reader may open; the list is fetched when the page opens and every 30 seconds.
A new link shows there once the server has indexed the page (a minute or two).

## CSV import and export

The model does the work (`packages/doctree-model/src/csv.ts`), so it is tested
without a browser. Export writes a view's visible fields and rows, filtered and
sorted, as text that import reads back: option and people names, linked rows by
title, checklists as `[x] item` lines. Text a spreadsheet would run as a formula
(`=`, `+`, `-`, `@` first) gets a leading `'`, and import takes it off.
Uploaded files do not leave the workspace, so media keeps only web links.

Import maps each column to a field (zen-ui's ColumnMapper, matched by name to
start with) or to a new field typed from its values. Values that do not read
as the field's type are kept as written, so changing the field to text shows
them. The app writes each row's cells into its row doc first, then adds all the
rows to the database in one change (`Database.addRows`), so nobody sees
half-filled rows and a big file syncs and renders once. 3,000 rows take about
5 seconds on one device.

## The public API (`/api/v1`)

Other apps read and write a workspace over REST and JSON
(`crates/doctree-server/src/api/`). The OpenAPI description is generated from
the handlers (utoipa) and served at `/api/v1/openapi.json`.

- **Who calls.** An API token (`dt_` and 64 hex digits, made in Settings → API
  tokens) or a session's access token. A personal token acts as its maker. A
  bot token acts as a bot: an `app_user` with `bot = true`, a member of the
  workspace, so authorship, "edited by" and privacy work as for people. Bots
  are never offered in people pickers. A token is for one workspace, read only
  or read and write. Guests cannot use the API yet. 600 requests a minute per
  caller.
- **Writes are Yjs updates.** The server opens the doc (state plus pending
  updates), makes the change with yrs, stores the diff with `append_update`,
  and relays it to every socket that has the doc open. So an open editor shows
  an API write at once, and offline devices merge it like any other edit.
- **Pages** are given and taken as Markdown. `doctree-collab/src/markdown.rs`
  ports the editor's Markdown reader and writer to Rust, and writes the same
  y-prosemirror layout the editor does (checked against the editor's own
  `toMarkdown` and `check()`).
- **Databases.** `doctree-collab/src/database.rs` reads fields, views and rows
  and computes cells as the app does: `formula.rs` ports the formula language
  (same functions, same errors, JS number formatting), and rollups read the
  linked rows of other databases. `GET …/rows` applies a view's filters and
  sorts and pages with a cursor. `PATCH …/views/{view}` sets them. Inputs
  take option names, members' emails and `YYYY-MM-DD` dates. New rows of a
  private database are private too. A row's body (the page under its
  properties) is the document doc whose id is UUID v5 of the row's id and
  `body`, as the app makes it: `GET …/rows/{row}/body` gives it as Markdown,
  `PUT` replaces it, `POST` adds to it, and the first write makes the doc
  (private with the database if it is).
- **Paging rows fast.** Each row is its own doc, so a filtered or sorted
  view must read every row to know its order. The first page works the order
  out once and keeps it in memory (10 minutes, 256 orders at most); its
  cursor (`<token>.<offset>`) names that order, so later pages read only their
  own rows. A cursor is good only for its caller, database and view. Rows
  deleted since are left out; rows added since show on a new first page. A
  view with no filters or sorts needs no reading: its order is in the
  database doc. A database doc with 500 rows or more is kept read too, under
  its version (compacted seq, pending updates, last seq), as decoding a big
  one is most of a request's time. Many row docs are decoded across up to
  8 threads. Paging all 10,000 rows of a database takes about 2–3 s (it was
  about 75 s). Both caches are per process.
- **The tree.** `folder.rs` reads and edits the folder doc: create, rename,
  move within a space, trash and restore.

## Reminders

A reminder is about a page at a time, or about a row a while before one of
its date cells (`crates/doctree-server/src/reminders.rs`). Date cells hold a
day without a time zone, so a reminder stores the person's IANA time zone and
the time of day (9:00 by default), and the server works out the moment with
`jiff`. The system's time-zone database is used first, then the copy built
into the server: some systems leave out old names browsers still give
(Chrome reports `Asia/Calcutta`).

A worker runs every 15 seconds. It first re-reads the date of reminders whose
row changed since they last looked (a newer `collab_update`, or a compaction),
so a date moved on any device, offline, or through the API moves the
reminder. Then it takes due reminders with `FOR UPDATE SKIP LOCKED`, marks
them fired in the same transaction, and puts them in the inbox (a
`notification` of kind `reminder`) and sends an email. So several servers
never send one twice. A reminder about a page the person can no longer open
is dropped. Reminders are part of the public API, and the app uses the same
endpoints with its session token.

## Phases

0. **Skeleton.** Repos, cargo and bun workspaces, CI checks, the Solid app shell
   with zen-ui, the Tauri shell, Postgres via docker compose.
1. **Local-first pages + editor (single user, offline).** Folder tree in the
   sidebar, create/rename/move/delete pages, trash, the block editor with core
   blocks, IndexedDB and SQLite storage. Web and desktop.
2. **Server + sync.** Done: accounts, magic links, email invitations, workspaces
   and members, the WebSocket sync with compaction, offline edits, remote
   cursors, server-side deletion, rate limits, profiles, image uploads, guests
   with per-page sharing. Tabs share one connection. Password reset is covered
   by magic links. Private pages, in a folder only their
   owner can open.
3. **Databases.** Done: the grid (zen-ui DataTable), the basic field types and
   their cell editors, sorts and filters, several views, row pages, boards, calendars, inline databases, grouped grids, created and edited
   times, people, checklists, relations, rollups, formulas and media. Big
   grids and boards draw only what is in view, and rows sync in batches.
   Later, if databases outgrow opening every row doc: the `row_cell` cache.
4. **Mobile + polish.** Done: quick find (Ctrl/Cmd+P or Ctrl/Cmd+K) over page
   titles and where they are, and full-text search; Markdown export and import;
   publishing pages to the web; duplicating pages, and templates; a layout for
   narrow screens (below 720px the sidebar is an overlay opened from a top bar,
   and touch screens show row actions on the selected row); Android and iOS
   builds in CI; version history for pages.
5. **Collaboration.** Done: comments on text, @mentions, an inbox and mention
   emails; links between pages ("[[" or "/Link to page") and backlinks. To do,
   later: OAuth sign-in (Google, GitHub).
6. **AI (last).** Done: writer actions in the editor, and "Ask your
   workspace" over the full-text index. To do, after everything else: more AI
   features, and pgvector if questions need it.

## Link previews

Bookmark blocks show a card for a web page. The client asks
`GET /api/v1/workspaces/{id}/link-preview?url=` and the server reads the page
(`crates/doctree-server/src/preview.rs`). Because the server fetches addresses
that people give it, it guards against SSRF:

- Only http and https on ports 80 and 443, with no user name or password.
- Every address the host name resolves to must be public. The connection goes
  to the address that was checked, so the name cannot change in between.
- Redirects are followed by hand (three at most), each checked the same way.
- Five seconds, and the first 512 KB of HTML at most.
- 60 previews a minute per person. Results are cached for six hours.

Embeds (`apps/web/src/blocks/providers.ts`) turn links from known sites into
their player addresses. Only those addresses go into an iframe, which is
sandboxed. Markdown writes both blocks as links.

## Synced blocks

A synced block is an `embed` block with `kind: "synced"`. Its `ref` is the id
of a doc of its own, of kind `block`, which holds the blocks. Every copy opens
that doc in a nested editor, so the copies stay the same. "Copy and sync"
puts the embed on the clipboard; pasting it makes another copy. Copying the
block by its handle does the same. "Unsync" puts the blocks themselves in the
copy's place.

Who may open a block doc:

- Members: like any doc of the workspace, unless the block is private (below).
- Guests: the synced blocks on the pages shared with them, with the same edit
  rights as the page. The server reads the shared pages for their synced
  blocks. It only grants docs of kind `block` (or ones not made yet, which are
  then made as `block`), so a page's id pasted into a synced block's place
  gives nothing away.

Markdown (exports and the API) writes the block's content in its place.
Published pages carry the content of their synced blocks (100 at most), and
serve the pictures in them. A synced block inside another one is not followed.

A synced block is private when the page it was made on is. Its home is kept
in `synced_home`: the first page whose update names it, when the block is new
(no doc yet, or a block doc under 10 minutes old). The server reads a page
only when an update has the bytes `synced` in it, so most edits cost nothing.
On a private page, a new block's doc is made owned by the page's owner before
the update is acked. "Make private" and "Make shared" take a page's blocks
along. Blocks made before homes were kept take the first page made private
that shows them. A copy of a private block on a shared page shows other
people "only its owner can see it": the server refuses the doc and sends
`AccessChanged` after the refusal, so the app knows which doc it was. Block
docs are not searched by full-text search.

## HTML and PDF export

Both come from a page's Markdown export. In the app, that Markdown already
has pictures as data URLs, databases as tables and synced blocks in place.
`apps/web/src/html.ts` turns it into one standalone HTML file with `marked`
(math as MathML, with KaTeX). "Print or save as PDF" prints that HTML from a
hidden frame, so there is no pop-up to block and no server is needed.

The API's export (`crates/doctree-server/src/export.rs`, with
`pulldown-cmark`) does the same on the server. It inlines stored pictures as
data URLs (5 MB each, 25 MB in all). Both follow the same rules: raw HTML in
the Markdown shows as text, links keep only http(s), mailto and in-page
targets, and pictures only web and inlined ones. The API's response is a
download with a sandboxing CSP.

## Notion import

Notion exports a workspace as "Markdown & CSV" in a ZIP: sometimes a ZIP of
ZIPs. The import runs in the app (`apps/web/src/notionImport.ts`), so it
works for local workspaces too:

1. `zip.ts` reads the archive with the browser's `DecompressionStream`, one
   entry at a time. It understands zip64 and refuses archives that unpack to
   more than 2 GB, or entries that unpack to other than they claim.
2. `notion.ts` plans the pages. `Name <id>.md` is a page, and the pages inside
   it are in the folder of the same name. `Name <id>.csv` (or its `_all.csv`)
   is a database, and its folder holds its rows' pages. Those become the rows'
   bodies, without the property lines Notion writes at the top. Names lose the
   id.
3. Links between pages become page mentions. A line that only links to a page
   inside this one becomes that page's block. Pictures in the export are
   stored like uploaded ones. Databases go through the CSV import, which
   guesses each column's type.

Parents are made before their pages. Each database page shows only once its
rows are in.

The API does the same: `POST /api/v1/workspaces/{id}/import/notion`
(`?parent_id=` or `?private=true`), the ZIP as the body, up to 256 MB.
`crates/doctree-server/src/api/notion.rs` ports `notion.ts` and the import
steps, and `doctree-collab/src/csv.rs` ports the CSV reading and type
guessing (checkbox, number, date, url, select, multi-select, text). The
server reads ZIPs inside the ZIP, refuses more than 50,000 files, a page or
CSV over 10 MB, 256 MB of text in all, or 10,000 pages, and makes all the
docs before it adds the pages to the tree, in one folder update. Pictures
are stored as the caller's uploads (64 MB each at most, within the
workspace's quota). The import is in the audit log (`workspace.imported`).
Rows' bodies are made, but the API cannot read them back yet.

## Confluence import

Confluence exports a space as HTML in a ZIP (Space settings → Export space →
HTML). The import runs on the server
(`crates/doctree-server/src/api/confluence.rs`,
`POST /api/v1/workspaces/{id}/import/confluence`, `?parent_id=` or
`?private=true`, up to 512 MB). The app only tells the ZIP from a Notion
export (`apps/web/src/confluence.ts`: an `index.html` written by Confluence,
with pages named by their ids beside it) and uploads it.

1. The tree comes from `index.html`: the nested lists after "Available
   Pages". Pages it does not list go at the top. Titles are the index's
   link text, or the page's `#title-text` without the space's name.
2. Each page's `#main-content` becomes blocks directly (with `dom_query`,
   not through Markdown): headings, paragraphs with their formats, lists
   (task lists become to-dos), tables, code (`brush:` gives the language),
   info/note/warning/tip panels and plain panels (callouts), expands
   (closed toggles), the table of contents macro, dividers and pictures.
   Emoticons become emoji, status lozenges bold capitals, and user links
   "@Name". Hidden elements and the recent-activity macro (true only when
   the space was exported) are left out. An item with no text of its own
   gives way to what is in it.
3. Links to pages of the export become page mentions, by file name,
   `data-linked-resource-id`, or a `pageId=`/`/pages/<id>` address.
4. Pictures in `attachments/` (relative, or Data Center's
   `/download/attachments/…` addresses, full size rather than thumbnails)
   and the attachments listed under each page are stored as the caller's
   uploads (`files::store_bytes`); attachments the text does not show
   become file blocks at the end of the page. The response counts files
   that could not be stored (missing, or over the upload limit).

The ZIP reading, limits and the final step (all docs made, then the pages
added to the tree in one folder update) are the Notion import's. The HTML
export has no comments and no page restrictions; the XML export does.
The import is in the audit log (`workspace.imported`, `source: confluence`).

### XML exports

A ZIP with an `entities.xml` in its top folder is an XML export
(`crates/doctree-server/src/api/confluence_xml.rs`; the app checks for it the
same way). `entities.xml` is Confluence's database as Hibernate objects. It
is read as a stream (`quick-xml`), and only these classes are kept: Page,
BodyContent, Comment, Attachment, ConfluenceUserImpl, InternalUser,
ContentPermissionSet, ContentPermission, ContentProperty and Space.

1. Pages: only current ones (no old versions, drafts or deleted pages).
   Children are ordered by `position`, then title. With more than one space,
   each space gets a page with its pages under it.
2. Bodies are in the storage format (XHTML with `ac:`/`ri:` elements). It
   goes through the HTML import's converter, plus the storage elements:
   links to pages (by title), users, attachments; pictures; emoticons; task
   lists; layouts; and the macros (code, panels, expand, toc, status, jira,
   view-file). Live macros (children, recently updated, …) are left out.
   Others keep their body.
3. Attachments are at `attachments/<page>/<attachment>/<version>`: that
   version's file, or the newest one there.
4. Comments become threads. A reply joins its first comment's thread.
   - Inline comments: the text inside the `ac:inline-comment-marker` with
     the thread's `inline-marker-ref` gets the thread's anchor. The marker
     is turned into private-use characters while converting, then taken out
     with its place noted (`take_markers`). The doc is written with UTF-16
     offsets so that `sticky_index` gives the same Yjs relative positions
     the app makes.
   - Other comments, and inline ones whose marker is gone (Confluence takes
     resolved ones out of the text), are on a "Comments" heading added at
     the end of the page.
   - A comment by a member (matched by email) is theirs. Otherwise it is the
     importer's, starting "Name wrote:". Threads marked `resolved` or
     `dangling` are resolved. Comments are made in order, one transaction
     each, so their times keep that order; Confluence's dates are not kept.
5. Restrictions: a page with a View list is restricted (through the
   permissions endpoint, outer pages first; an inner one inherits when a
   page above it is restricted). People on it may edit if the page has no
   Edit list or they are on it, else view. People are matched by email, and
   guests are left off; groups are matched by name. A page with only an Edit
   list stays open, since a restricted page cannot be open to all for
   viewing.

The response counts comments and restricted pages, and lists the people and
groups it could not match (`people_not_found`); the app shows them so they
can be invited.

## Workspace backups

`crates/doctree-server/src/backup.rs`. A backup is a ZIP:

- `manifest.json`: the format and version, the workspace (id, name, icon),
  who made it and when, the docs (id, kind, private) and the files (id, name,
  type, size).
- `docs/<id>`: each doc's state as one Yjs update (the stored state merged
  with its updates that are not compacted yet).
- `files/<id>`: each stored file, as uploaded.
- `records.json` (version 2 on): the rest, as Postgres writes it
  (`doctree_db::backup_records`, `json_agg`): the people (id, email, name,
  bot), members and their roles, page grants, comment threads and comments,
  saved versions (their states in `versions/<id>`), published pages,
  reminders, and synced blocks' homes, for the docs in the backup. Version 3
  adds groups (with their members, which a restore leaves out), restricted
  pages with their lists, and each doc's restricted page.

API tokens, webhooks (their secrets), the AI key (sealed with the server's
key), pending invitations, the inbox and the audit log stay behind.

Only the owner makes one. It has every doc they may open: everyone's pages,
and their own private pages, but not other members' private pages. The ZIP is
written to a temporary file and streamed out.

Restoring (`POST /api/v1/workspaces/restore`, signed-in people only, not API
tokens) keeps every id. Ids are written inside the docs (the page tree, links,
rows, file links), so a restore makes the workspace again rather than a copy.
It is refused (409) while the workspace, or any of its docs or files, is on
the server. The upload goes to a temporary file (8 GB at most). Everything is
read and checked before anything is written. Files are stored first, then the
workspace, its docs and files go in one transaction; if that fails, the stored
files are removed. The person restoring becomes the owner. The backup's private
pages come back only for whoever made it. Search and backlinks are rebuilt
from the docs in the background.

The records go in the same transaction (`doctree_db::restore_records`, with
`json_populate_recordset`), for the docs restored. A restore makes nobody a
member and makes no account: adding people to a workspace takes their
agreement, and an account made for an email would block its owner's sign-up.
So the restore answers with the former members, and the app offers to invite
them again (guests: share pages with them again). People are matched by
email only to the person restoring, whose comments and reminders stay
theirs; other people's comments keep their text and lose their author, and
their reminders are left out. Published pages are the restorer's, at the
same address unless it is taken on this server. Saved versions come back
with their dates. Groups come back with their names and no members;
restricted pages keep their groups' entries and the restorer's, so their
docs stay restricted. Backups of versions 1 and 2 restore as before.

## Groups and restricted pages

Roles are owner, admin, member and guest. Admins (`workspaces::is_admin`)
do what owners do, except changing roles, which only the owner does.
Groups (`user_group`, `group_member`) are sets of members; owners and admins
manage them (`api/groups.rs`).

The owner hands the workspace over with `PUT /api/v1/workspaces/{id}/owner`
(`doctree_db::transfer_owner`, one transaction with the workspace row
locked): the member or admin named becomes the owner, and the old owner an
admin. API tokens cannot do it.

Removing someone (`DELETE /api/v1/workspaces/{id}/members/{user}`, or
leaving with your own id) deletes their membership with their groups,
restricted pages' entries, page grants, personal API tokens, reminders and
inbox, in one transaction (`doctree_db::remove_member`). Their pages,
comments and private pages stay. The owner cannot leave, and bots go with
their token. Their connections close with 4403: each one checks its
membership when the access-changed frame arrives. The app then shows that
they are no longer in the workspace instead of its pages, which stay on the
device.

A restricted page (`page_scope`) limits a page and its subtree. Its subtree
moves out of the folder doc it was in, into a folder doc of its own (a new
id each time), so people who may not open it never get its pages' names.
`page_scope` says where it shows: `parent_folder` (the folder doc it came
from) and `parent_id` (the page it shows under), with `position` ordering
it after that page's own children. Every doc of the subtree (pages,
databases, rows and their bodies, synced blocks made there, the folder doc
itself) carries `collab.scope_id`.

`scope_access` is the list: people or groups, each at `view`, `comment` or
`edit`. The SQL function `scope_level(scope, user)` gives a member's level:
`edit` outside any scope and for owners and admins, else the highest of
their own and their groups' entries, else none. Only a page's own list
counts, not its parents' lists: a restricted page under another one can be
opened by someone who cannot open the outer one, and shows at the top of
their tree. Unless it inherits (`page_scope.inherit`, "People also need
access to …"): then `scope_level` also takes the outer restricted page's
list (and on up while those inherit too), and the lowest level applies.

- **Server** (`access.rs`, `api/permissions.rs`). Every read checks the
  level: sync attaches, the API's tree and pages, databases, comments and
  mentions, versions, publishing, search, backlinks and Ask. Writes need
  `edit` (sync answers `read_only`), comments `comment`. Restricting and
  unrestricting move the subtree between folder docs on the server
  (`folder::copy_subtree`, `put_subtree`, `remove_subtree`), then tag the
  docs (`doctree_db::set_scope`). Pages that the app moves into or out of a
  restricted page's folder doc are tagged again when the folder update
  arrives (`sync::place_pages`), only where the mover may edit them.
- **Guests.** A guest's grants are looked up in the workspace's folder doc
  and in every restricted page's folder doc (`guests::views_by_folder`).
  Only people who can edit a restricted page share it, list its guests
  (view) or stop sharing it (edit).
- **Live changes.** Changing groups or lists publishes an empty frame on the
  workspace id. Each member's connection reads their levels again, closes
  docs they lost (`AccessChanged{can_read:false}`), says when edit rights
  change, and sends `tree_changed`. The app then fetches
  `GET /api/v1/workspaces/{id}/scopes` and opens the folder docs listed.
- **App.** `Pages` (`packages/doctree-model/src/pages.ts`) mounts each
  restricted page's folder doc under its page. Moving a restricted page
  itself is a `PATCH` of the page (its mount); the server keeps the order.
  `canEdit` and `canComment` follow the level. A page view opens a doc only
  once the page is in the tree and not refused.

## Audit log

`crates/doctree-server/src/audit.rs`, table `audit_event` (migration 0015).
Handlers call `audit::record(state, workspace, actor, action, detail)` after
the change is made. A failure to record is logged and does not fail the
request. `detail` is a small JSON object, and never holds secrets (no token
values, no AI keys). The actions are listed in `audit::ACTIONS`. Edits to page
content are not audited; versions keep those.

Owners read it with `GET /api/v1/workspaces/{id}/audit`, newest first, with
`?action=` (a prefix such as `member` or `token.created`), `?limit=` (default
50, at most 200) and `?before=` (the `next_before` of the previous page). A
background task removes events older than `DOCTREE_AUDIT_DAYS` (365) every six
hours. Events go with their workspace when it is deleted. They stay when the
actor's account is deleted, with no actor.

## Webhooks

`crates/doctree-server/src/webhooks.rs`, tables `webhook` and
`webhook_delivery` (migration 0016). The API is under
`/api/v1/workspaces/{id}/webhooks`, for owners only (a session or a personal
token).

Events:

- Every audit log action (`member.joined`, `page.published`, …), with
  `{actor, detail}`.
- `comment.created`, for pages anyone in the workspace may open.
- `content.changed`: `{doc, kind, by}`. The socket and the API note each
  stored update in memory (`Webhooks::changed`). This costs nothing for
  workspaces without a webhook. Every 10 seconds, the edits gathered become
  one event per doc. Private docs are dropped.
- `webhook.ping`, from "Send a test".

A webhook takes every event, or the names or prefixes it lists (`member`,
`content.changed`).

An event about a page (`data.doc`, `data.page` or `data.detail.page`) goes
only to webhooks whose maker may open that page now: not another member's
private page, and a restricted page only if the maker is on its list (or an
owner or admin). A webhook whose maker has left gets no such events.
`doctree_db::queue_deliveries` checks this per webhook when it queues.

Each event for each webhook is a `webhook_delivery` row. The worker claims due
rows with `FOR UPDATE SKIP LOCKED`, and moves `next_at` two minutes ahead
while it sends them. Each request is a POST of
`{id, event, workspace_id, created_at, data}` with these headers:

- `Doctree-Event`.
- `Doctree-Delivery`.
- `Doctree-Signature: t=<unix seconds>,v1=<hex HMAC-SHA256 of "t.body">`,
  signed with the webhook's secret (`whsec_…`, shown once).

A 2xx answer is delivered. Anything else is tried again after 30 s, 2 min,
10 min, 1 h and 6 h, then given up on. Twenty deliveries given up on in a row
turn the webhook off; turning it on again resets the count. Redirects are not
followed. Unless `DOCTREE_WEBHOOKS_ALLOW_PRIVATE` is set, every address of the
host must be public, and the request goes to the address that was checked (as
for link previews). Finished deliveries are kept for 30 days.

The secret is stored as it is, because it is needed to sign. Whoever can read
the database can sign requests as this server.
