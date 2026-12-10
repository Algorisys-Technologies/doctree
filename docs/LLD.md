# Doctree low-level design (LLD)

This document describes the modules, interfaces and algorithms. It sits under
[HLD.md](HLD.md), and the tables are in [ERD.md](ERD.md). Paths are relative
to the repository root.

## 1. Module map

```mermaid
flowchart LR
    subgraph rust["Rust (cargo workspace)"]
        server["doctree-server<br/>axum handlers, socket, tasks"]
        collab["doctree-collab<br/>yrs helpers"]
        db["doctree-db<br/>sqlx queries, migrations"]
        proto["doctree-proto<br/>prost types"]
        tauri["apps/desktop/src-tauri<br/>SQLite store commands"]
        server --> collab
        server --> db
        server --> proto
    end
    subgraph ts["TypeScript (bun workspace)"]
        web["apps/web<br/>Solid app"]
        bes["block-editor-solid"]
        bec["block-editor-core"]
        model["doctree-model"]
        sync["doctree-sync"]
        web --> bes --> bec
        web --> model
        web --> sync
        sync --> model
    end
    web -. "Tauri commands" .-> tauri
    sync -. "WebSocket (protobuf)" .-> server
    web -. "REST (JSON)" .-> server
```

### 1.1 Server: `crates/doctree-server/src`

| Module | Responsibility | Key items |
|---|---|---|
| `lib.rs` | Router and shared state | `AppState { db, keys, hub, mailer, limits, files, ai }`, `router()` |
| `main.rs` | Start-up from the environment | Runs migrations, starts `compactor::spawn`, binds `DOCTREE_BIND` |
| `auth.rs` | Accounts and tokens | `sign_up`, `sign_in`, `refresh`, magic links, `AuthUser` extractor, `allow_mail`, `too_many` |
| `workspaces.rs` | Workspaces, members, invitations, deleting docs | `require_role`, `invite`, `accept_invite`, `delete_docs` |
| `guests.rs` | Page sharing | `require_member`, `guest_view`, `guest_access`, `access_changed` |
| `private.rs` | Private pages | `private_folder_id`, `may_open`, `set_privacy` |
| `sync.rs` | The WebSocket | `upgrade`, `handshake`, `serve`, `Conn::{attach, update, awareness, recheck_guest}` |
| `hub.rs` | Fan-out between sockets | `Hub::{subscribe, publish, leave}` (one `broadcast` channel per workspace) |
| `compactor.rs` | Background tasks | `run_once` (compaction and versions), then `search::index_pass` |
| `search.rs` | Full-text search, and links between pages | `search`, `to_tsquery`, `to_tsquery_any`, `index_pass`, `backlinks` |
| `publish.rs` | Public pages | `publish`, `unpublish`, `read`, `file` |
| `versions.rs` | Version history | `list`, `get`, `save` |
| `comments.rs` | Comments and the inbox | `may_open_page`, `list`, `create`, `reply`, `resolve`, `edit`, `delete`, `inbox`, `mark_read` |
| `files.rs` | Uploads | `upload` (image types judged from the bytes), `download`, `store_from_env` |
| `mail.rs` | Email | `Mailer::{from_env, memory, link, send}`: SMTP, log, or an in-memory outbox for tests |
| `ratelimit.rs` | Sliding-window limits | `RateLimiter::allow(key, max, window)` |
| `ai.rs`, `ask.rs` | AI (Phase 6) | Writer actions, and Ask your workspace with its tool loop |
| `ai_settings.rs`, `vault.rs` | Bring your own key | A workspace's provider, model and sealed key; `llm_for` picks the workspace's AI or the server's |
| `llm/` | AI providers | One turn type for all providers; `anthropic.rs`, `openai.rs`, `gemini.rs` build requests and read events; `sse.rs` splits event streams |
| `error.rs` | Errors | `ApiError { status, code, message }`, JSON body `{error, message}` |

### 1.2 Other crates

- **`doctree-collab`** (yrs): `compact`, `diff`, `sync_reply`, `validate_update`,
  `folder_seed`, `shared_view` (a guest's tree from the folder doc and their
  grants), `database_rows`, `page_meta`, `live_pages`, `plain_text`,
  `page_json` (ProseMirror JSON for published pages and versions).
- **`doctree-db`**: one function per statement or short transaction. Queries
  are checked at run time (no database needed to build). SQL built with
  `format!` from constants only is wrapped in `AssertSqlSafe`.
- **`doctree-proto`**: the protobuf types generated from `proto/sync.proto`.

### 1.3 Client packages

| Package | Responsibility | Key items |
|---|---|---|
| `packages/doctree-model` | Typed views over Yjs docs | `Folder`, `Pages` (workspace folder plus private folder), `Database`, `Row`, `readCell`, `matchesFilter`, `compileFormula`, `copyDoc`, `CollabKind` |
| `packages/doctree-sync` | Local storage and sync | `SyncClient`, `openDoc` (persistence), `IdbDocStore`, `LocalDirtyStore`, `TabChannel`, `electLeader`, the protobuf codec in `proto.ts` |
| `packages/block-editor-core` | The editor engine (no Doctree imports) | `createBlockEditor`, the schema, commands, `structure.ts` (tree from a flat list), the slash menu, files, embeds, Markdown, `yjsAdapter`/`jsonAdapter` |
| `packages/block-editor-solid` | The editor's Solid UI | `BlockEditor` (handles, menus), `FormatToolbar` (bubble), `SlashMenu` |
| `apps/web` | The app | `workspace.ts` (`openCloudWorkspace`, `openLocalWorkspace`), `api.ts` (`Session`), `route.ts`, views, `database/`, `comments/`, `ai/` |

## 2. REST API

Every path is under `/api`. All routes except auth, `/ai` and `/public` need
`Authorization: Bearer <access token>`. Errors are `{ "error": code, "message": text }`.

| Method and path | Who | Purpose |
|---|---|---|
| `POST /auth/signup`, `/auth/login`, `/auth/refresh`, `/auth/logout` | anyone | Password accounts and token rotation |
| `POST /auth/magic`, `/auth/link` | anyone | Email a sign-in link, and follow it |
| `POST /invites/accept` | anyone with an invitation | Join a workspace, or a page as a guest |
| `GET/PATCH /me`, `POST /me/password` | signed in | Profile and workspaces |
| `POST /workspaces` | signed in | New workspace |
| `GET /workspaces/{id}/members` | members | Member list |
| `GET/POST/DELETE /workspaces/{id}/invites` | members | Workspace invitations |
| `POST /workspaces/{id}/docs/delete` | members | Delete docs for good (tombstones) |
| `POST /workspaces/{id}/docs/privacy` | members | Make docs private, or the workspace's again |
| `GET /workspaces/{id}/shared` | guests | The tree shared with them |
| `GET/DELETE /workspaces/{id}/pages/{page}/access`, `POST …/invites` | members | Page sharing |
| `GET /workspaces/{id}/search?q=` | members | Full-text search |
| `GET /workspaces/{id}/docs/{oid}/backlinks` | anyone who can open the page | Pages linking to it, among those the caller may open |
| `GET/POST /workspaces/{id}/docs/{oid}/versions`, `GET …/versions/{v}` | members | Version history |
| `GET/POST /workspaces/{id}/docs/{oid}/comments` | anyone who can open the page | List threads, start one |
| `POST/PATCH /workspaces/{id}/comments/{thread}` | same | Reply; resolve or reopen |
| `PATCH/DELETE /workspaces/{id}/comments/{thread}/{comment}` | the comment's author | Edit, delete |
| `GET /workspaces/{id}/inbox[?count=true]`, `POST …/inbox/read` | members and guests | The inbox |
| `GET /workspaces/{id}/published`, `POST/DELETE …/pages/{page}/publish` | members | Publishing |
| `GET /public/{slug}`, `GET /public/{slug}/files/{file}` | anyone | Reading a published page |
| `POST /workspaces/{id}/files`, `GET …/files/{file}` | upload: members, and guests who may edit some page; download: members and guests | Images |
| `GET /ai`, `POST /workspaces/{id}/ai/write`, `POST …/ai/ask` | members | AI (streamed) |
| `GET /workspaces/{id}/sync` | members and guests | WebSocket upgrade |

## 3. Sync protocol

Frames are `Envelope { oneof body }` (`crates/doctree-proto/proto/sync.proto`):
`Hello`, `SyncRequest`, `SyncBatch` (several SyncRequests), `Update`, `Ack`,
`Awareness`, `AccessChanged`, `Notice`, `Detach`, and `Changed` (server to
client: a page's comments, or the reader's inbox, changed; fetch them again).

```mermaid
sequenceDiagram
    participant C as SyncClient
    participant S as sync.rs Conn
    C->>S: WebSocket upgrade
    C->>S: Hello{access_token}
    alt bad token / not a member
        S-->>C: close 4401 / 4403
    else ok
        S-->>C: Notice{code: "ready"}
    end
    C->>S: SyncRequest{oid, kind, state_vector}
    S->>S: attach: kind and workspace checks, private owner, guest access
    S-->>C: Update{missing for the client}
    S-->>C: SyncRequest{server's state vector}
    C->>S: Update{missing for the server}
    loop editing
        C->>S: Update{oid, bytes}
        S->>S: validate_update, write access?
        S-->>C: Ack{oid, seq}
        S-->>C: (to other sockets) Update{seq}
        C->>S: Awareness (cursors, relayed, never stored)
    end
    C->>S: Detach{oid}
```

### 3.1 Server connection (`sync.rs`)

`serve` runs one `select!` loop per socket over:

1. incoming frames, handled by `Conn::handle`;
2. hub events for the workspace (relayed when the socket has that doc
   attached and did not send it; an empty frame on the workspace's id means
   "folder or access changed", so guests recheck);
3. a ticker that recomputes a guest's access at most once a second
   (`recheck_guest`), sending `AccessChanged` and `tree_changed`.

`attach` checks, in order:

- the kind and id (only the workspace's id can be its folder; the private
  folder id is only its owner's);
- that the doc belongs to this workspace (the first attach creates the
  `collab` row);
- `private::may_open(owner_id, user)`;
- for guests, that the oid is in `guest_access`.

`attach_many` answers a `SyncBatch` (at most 1000 requests). Docs that exist
are read together (`doctree_db::docs_for_sync`: the pending updates, then the
heads), checked as above, and answered in one blocking task. New docs and
folders go through `attach` one by one. Opening a doc never writes:
`ensure_collab` reads the row first and inserts only when it is missing.

`update` checks `validate_update`, write access (a guest's `can_write`), and
for private databases makes new rows private (`own_new_rows`). Then it
appends the update, sends `Ack` and publishes to the hub.

A socket that falls behind the broadcast is closed with 4409. The client
reconnects and catches up through the state-vector exchange.

### 3.2 Client (`packages/doctree-sync`)

- `openDoc(store, oid)` loads the local copy, saves every update, and
  compacts the local log after a number of updates.
- `SyncClient` holds the socket, attaches docs, sends updates, and waits for
  `Ack`. Sync requests wait up to 5 ms to go out together as `SyncBatch`
  frames of up to 500; a doc's edits wait for its exchange, which carries
  them. After the exchange, `redundant.ts` (`addsNothing`) skips sending an
  update that holds only deletions the server already sent. The dirty list (`LocalDirtyStore`) remembers docs with unacknowledged
  edits, and they are attached again on every reconnect.
- The socket is dropped when the browser goes offline, or when an update
  stays unacknowledged for 15 seconds. Reconnects use jittered exponential
  backoff.
- `TabChannel` and `electLeader`: one tab holds the socket, and the other
  tabs relay through it over BroadcastChannel.

## 4. Background tasks (`compactor.rs`)

Every 30 seconds:

1. `compaction_candidates`: docs with 100 or more pending updates, or quiet
   for 60 seconds.
2. For each, in one transaction: `lock_for_compaction`, `doctree_collab::compact(state, updates)`,
   `finish_compaction` (new state, then delete exactly the merged `seq`s), and
   for pages `save_version` when the last version is more than 10 minutes old
   (the latest 50 are kept).
3. `search::index_pass`: pages whose text is stale are read with
   `page_content`; their text goes to `collab_text` and the pages they link
   to replace their rows in `page_link`, in one transaction.

Readers call `pending_updates` before `collab_head`. A compaction between the
two only produces duplicate updates, which Yjs ignores.

## 5. Access decisions

| Check | Members and owners | Guests |
|---|---|---|
| Workspace's folder doc | yes | never (they get `/shared` instead) |
| A member's private folder, private docs | owner only | never |
| A restricted page's folder doc and docs (`scope_level`) | owners and admins; members on its list (own or group entry) | as granted (only its editors grant it) |
| A page or database doc | yes | if in `guest_access` (grants, pages under them, and a shared database's rows and their bodies) |
| Write | yes (restricted: `edit`) | if the grant has `can_write` |
| Comments on a page (`comments::may_open_page`) | if `may_open` | if in `guest_access` (view is enough) |
| Search, versions, publishing, members, invitations | yes | no |
| Inbox | their own entries, for pages they can still open | same |

## 6. Editor and comments (client)

### 6.1 Editor plugins

The order is set in `createBlockEditor`: the app's plugins (`props.plugins`,
for example comments), then slash, mentions (when the app passes `mentions`), files, input rules, keymaps,
**y-prosemirror sync and undo**, ids, decorations, drop cursor, gap cursor.

Because the app's plugins come before the sync plugin, a plugin's `apply`
cannot read the new state's sync state. `comments/plugin.ts` uses the
previous state's binding (it is the same object).

### 6.1.1 Links between pages (`mentions.ts`, `apps/web/src/links`)

- Schema: an inline atom `mention { kind, id, label }`; `leafText` is the
  label, so copying and the server's text read it.
- `mentionPlugin` tracks `[[` and the query like the slash plugin; the Solid
  binding draws `MentionMenu` and calls `MentionOptions.search`.
- `MentionView` draws `describe(kind, id)` (the current name and icon, or
  "missing"); `PageView` calls `refreshMentions()` when the folder changes.
- The server's `page_content` collects each `mention` with `kind = "page"`
  (at most 1000 per page, each once).

### 6.2 Comment anchors

```mermaid
flowchart LR
    sel["Selection from..to"] -->|absolutePositionToRelativePosition| rel["Y.RelativePosition x2"]
    rel -->|encodeRelativePosition, hex| api["POST comments"]
    api --> pg[("comment_thread.anchor_*")]
    pg -->|GET comments| hex["hex"]
    hex -->|decodeRelativePosition, relativePositionToAbsolutePosition| range["from..to now"]
    range --> deco["Decoration.inline<br/>.dt-comment"]
```

- `anchors.ts`: `anchorOf(state, from, to)` and `resolveAnchor(state, anchor, doc)`.
  It returns null when the text is gone (`to <= from`).
- `plugin.ts`: plugin state is a `DecorationSet`. It is rebuilt from the
  anchors on a `refreshComments` transaction or a remote/undo transaction
  (y-prosemirror's `isChangeOrigin`). Local edits map the set instead,
  because Yjs receives a local edit only after the view applies it. A click
  on a highlight activates its thread.
- `store.ts` (`createCommentStore`): loads `GET comments` on open, when the
  server says the page's comments changed, after every action, and every
  minute while the tab is visible (a fallback). It holds the
  panel's state (`open`, `active`, `draft`). Activating a thread marks its
  inbox entries read.
- `Composer.tsx` and `mentions.ts`: `mentionQuery` finds an `@word` before the
  caret. Choosing a person inserts `@Name `. `mentionsIn` sends the ids whose
  `@Name` is still in the text.
- `CommentsPanel.tsx`: open threads in text order, then threads whose text
  is gone, then resolved threads on demand. Editing and deleting are offered
  on one's own comments.
- `live.ts`: `workspace.ts` turns `Changed` frames (its own, or relayed by
  the leader tab) into window events; `onCommentsChanged` and the
  `dt-inbox-changed` event make the store and the badge fetch again.
- `Inbox.tsx`: `useUnread` fetches `?count=true` when told the inbox changed,
  on window focus, and every two minutes as a fallback. `InboxPanel` lists the entries. Opening one goes to
  `#/p/{page}?thread={id}`.
- `FormatToolbar`: in a read-only editor the bubble shows only the app's
  `extra` buttons, and follows the document's selection (`selectionchange`).

### 6.3 Creating a comment, end to end

```mermaid
sequenceDiagram
    participant UI as PageView / CommentsPanel
    participant ST as CommentStore
    participant API as comments.rs
    participant DB as doctree-db
    UI->>UI: Comment button, anchorOf(selection)
    UI->>ST: setDraft({anchor, quote}), setOpen(true)
    UI->>ST: start(body, mentions)
    ST->>API: POST /docs/{oid}/comments
    API->>API: require_page, clean_body, unhex anchors, count_comment
    API->>API: valid_mentions (may_open_page for each)
    API->>DB: create_thread + add_comment (one transaction)
    API->>DB: notify (mention entries)
    API-->>API: Mailer.send for each mention (rate limited)
    API-->>ST: {thread, comment}
    ST->>API: GET comments
    ST->>UI: refreshComments(view): highlights rebuilt
```

## 7. Routing (`apps/web/src/route.ts`)

| Hash | Route |
|---|---|
| `#/p/{page}` | a page |
| `#/p/{page}?thread={thread}` | a page with a thread open |
| `#/w/{workspace}/p/{page}[?thread=…]` | the same in another workspace (links in emails). `App` switches workspace, then removes the `/w/…` part. |
| `#/trash` | the trash |
| `#/auth/link/{token}`, `#/invite/{token}` | email links, taken out of the address bar at once |
| `#/pub/{slug}` | a published page |

## 8. Limits and constants

| What | Value | Where |
|---|---|---|
| Sign-in attempts | 10 per address per 15 min | `auth.rs` |
| Emails per recipient | 5 per hour (mention emails: 20 per hour, then inbox only) | `auth.rs`, `comments.rs` |
| Invitations | 100 per sender per day | `workspaces.rs`, `guests.rs` |
| Uploads | 300 per person per hour, 20 MB each, 5 GB per workspace | `files.rs` |
| Comments | 300 per person per hour, 10,000 characters, 20 mentions | `comments.rs` |
| AI requests | 120 per member per hour | `ai.rs` |
| AI key checks (saving AI settings) | 20 per owner per hour | `ai_settings.rs` |
| Access token, refresh token | 15 min, 30 days | `auth.rs` |
| Compaction | 100 updates, or 60 s idle, checked every 30 s | `compactor.rs` |
| Versions | 1 per 10 min while editing, latest 50 kept | `compactor.rs`, `doctree-db` |
| Comment and inbox polling (fallback to the pushes) | 60 s on an open page, 120 s for the badge | `comments/store.ts`, `comments/Inbox.tsx` |
| Sync batches | 500 requests per frame (server takes 1000), 5 ms window | `doctree-sync/client.ts`, `sync.rs` |
| Database re-render | at most every 100 ms while rows change | `database/useDatabase.ts` |

## 9. Tests

- `cargo test --workspace`: unit tests in each crate, and end-to-end tests in
  `crates/doctree-server/tests/sync.rs` against a real PostgreSQL (skipped
  without `DATABASE_URL`). They cover sign-up, sync, guests, private pages,
  search, publishing, AI with a fake Claude (and a tool round with fake OpenAI and Gemini servers), versions, comments with
  mentions and the inbox, comment pushes, backlinks, and sync batches. They share the
  database with a dev server if one is running; stop it first, or its
  compactor races the tests' own.
- `bun run check && bun run test`: TypeScript types, and tests for the
  model, sync, the editor core and the comment anchors and mentions
  (`apps/web/src/comments/comments.test.ts`).
- Large databases by hand: `bun apps/web/scripts/seed-big-db.ts 3000` makes
  an account with a 3,000-row database and prints its sign-in;
  `bun apps/web/scripts/bench-open-db.ts <email> <password> <workspace> <database>`
  times opening every row from an empty device.
