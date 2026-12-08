# Doctree high-level design (HLD)

This document describes the system as a whole: its parts, where they run,
how they talk, and the main decisions. [LLD.md](LLD.md) goes into the
modules, and [ERD.md](ERD.md) into the data. [ARCHITECTURE.md](ARCHITECTURE.md)
is the running design record, with the phases.

## 1. What Doctree is

A local-first workspace for pages, documents and databases, for teams. It
runs in the browser, as a desktop app (Windows, macOS, Linux) and as a
mobile app (Android, iOS).

Goals:

- **Local first.** Everything opens and can be edited offline. Edits sync when
  a connection returns, and edits made at the same time merge without
  conflicts.
- **Real-time collaboration.** Several people edit the same page or database
  at once and see each other's cursors.
- **Sharing with care.** Workspace members, guests who see only the pages
  shared with them, private pages, and pages published to the web.
- **One code base** for web, desktop and mobile.
- **Self-hostable.** One Rust server, PostgreSQL, any SMTP server and any
  S3-compatible store (or a local folder).

Out of scope for now: more than one server process (see section 7), OAuth
sign-in, and push notifications.

## 2. Context

```mermaid
flowchart LR
    member([Member]) -->|web, desktop, mobile| app[Doctree app]
    guest([Guest]) -->|web| app
    reader([Anyone with a link]) -->|web| pub[Published page]
    app <-->|HTTPS + WebSocket| server[Doctree server]
    pub -->|HTTPS| server
    server --> pg[(PostgreSQL)]
    server --> store[(Object store: folder or S3)]
    server -->|SMTP| mail[Mail server]
    server -->|HTTPS| claude[AI: Claude, OpenAI or Gemini]
    mail -->|links| member
    mail -->|invitations| guest
```

| Actor or system | Role |
|---|---|
| Member | Sees every page of the workspace except other members' private pages. Can invite people and share pages. |
| Guest | Sees only the pages shared with them (and the pages under those), for viewing or editing. Can comment on them. |
| Reader | Anyone with the link to a published page. No account needed. |
| Mail server | Sends magic links, invitations and mention emails. |
| AI provider (Claude, OpenAI or Gemini) | Writer actions and "Ask your workspace" (Phase 6, optional: off without an API key). |

## 3. Containers

```mermaid
flowchart TB
    subgraph client["Client: web, Tauri desktop, Tauri mobile"]
        ui["Solid UI (apps/web)<br/>zen-ui components"]
        editor["Block editor<br/>(packages/block-editor-*)<br/>ProseMirror + y-prosemirror"]
        model["Data model<br/>(packages/doctree-model)<br/>folder, database, row"]
        sync["Sync engine<br/>(packages/doctree-sync)"]
        local[("Local store<br/>IndexedDB (web)<br/>SQLite via Tauri (apps)")]
        ui --> editor
        ui --> model
        editor --> sync
        model --> sync
        sync --> local
    end

    subgraph server["Doctree server (crates/doctree-server, Rust, axum + tokio)"]
        rest["REST API<br/>auth, workspaces, guests, files,<br/>search, publish, versions, comments, AI"]
        ws["Sync socket<br/>one WebSocket per workspace"]
        hub["Hub<br/>in-process broadcast"]
        compactor["Background tasks<br/>compaction, versions, search index"]
        collab["doctree-collab (yrs)<br/>merge, guests' views, text"]
        dbcrate["doctree-db (sqlx)"]
        rest --> dbcrate
        ws --> hub
        ws --> dbcrate
        ws --> collab
        rest --> collab
        compactor --> collab
        compactor --> dbcrate
    end

    sync <-->|"protobuf frames over WebSocket"| ws
    ui -->|"JSON over HTTPS"| rest
    dbcrate --> pg[(PostgreSQL 16)]
    rest --> objects[(Object store)]
    rest --> smtp[SMTP]
    rest --> anthropic[AI provider]
```

| Container | Technology | Responsibility |
|---|---|---|
| Solid UI | SolidJS, Vite, zen-ui | Screens: sidebar, pages, databases, sharing, comments, inbox, search, AI panels. |
| Block editor | ProseMirror, y-prosemirror | Rich-text blocks, slash menu, drag and drop, bubble toolbar. It has no Doctree imports, so it can move into zen-ui. |
| Data model | TypeScript on Yjs | Typed access to the folder, database and row docs: pages, trash, fields, views, filters, formulas. |
| Sync engine | TypeScript | Saves every doc locally first, then syncs it over the socket. Keeps unsent edits across restarts, reconnects with backoff, and shares one socket between tabs. |
| Local store | IndexedDB, SQLite | The device's copy of every doc it has opened. |
| Tauri shell | Rust, Tauri 2 | Desktop and mobile wrapper. Provides the SQLite store. |
| Server | Rust, axum, tokio | Accounts and access, the sync socket, the REST API and background tasks. |
| doctree-collab | yrs | Server-side Yjs: compaction, guests' views, page text, published pages. |
| doctree-db | sqlx | Every SQL statement, plus migrations. |
| PostgreSQL | 16 (pgvector image) | All durable server data. |
| Object store | `object_store` crate | Uploaded images: a local folder, or S3 and compatible stores. |

## 4. Main flows

### 4.1 Editing and sync

```mermaid
sequenceDiagram
    participant A as Device A
    participant S as Server
    participant P as PostgreSQL
    participant B as Device B
    A->>A: edit, saved to the local store first
    A->>S: Update{oid, bytes}
    S->>S: check access (member, guest grant, private owner)
    S->>P: append to collab_update
    S-->>A: Ack{seq}
    S-->>B: Update (relayed through the hub)
    Note over S,P: later, the compactor folds the log into collab.state
```

When a device reconnects, it attaches each doc again with its state vector.
The server sends what the device is missing, then asks for what the server
is missing. The same exchange covers first load, offline edits and new devices.

### 4.2 Sign-in and access

- Email with password (argon2id), or a magic link by email.
- Access tokens are JWTs that last 15 minutes. Refresh tokens rotate on every
  use and last 30 days.
- The socket's first frame carries the token, so tokens never appear in URLs.
- Every request and every doc a socket attaches checks the role
  (`owner`/`member`/`guest`), the page grants (for guests) and `collab.owner_id`
  (for private pages).

### 4.3 Comments and mentions

```mermaid
sequenceDiagram
    participant U as Commenter
    participant S as Server
    participant P as PostgreSQL
    participant M as Mentioned person
    U->>U: select text, encode two Yjs relative positions
    U->>S: POST comments {anchors, quote, body, mentions}
    S->>S: may the commenter open the page? keep mentions who may
    S->>P: comment_thread + comment + notification rows
    S-->>M: email with a link to the thread
    M->>S: GET inbox (badge, list)
    M->>S: open the page, GET comments
    M->>M: resolve the anchors against the local Yjs doc, highlight the text
```

Comments never change the page's Yjs doc. That is why guests who may only
view a page can still comment on it.

### 4.4 Other flows

- **Search:** the compactor's index pass stores each changed page's plain text
  in `collab_text`. Search is PostgreSQL full-text search, filtered by what
  the user may open.
- **Publishing:** a page gets a random slug. Readers fetch a server-rendered
  JSON copy of it, and its pictures, without an account.
- **Version history:** the compactor saves a page's state at most every 10
  minutes while it changes. A restore is an ordinary edit, made after saving
  the current state.
- **AI (Phase 6):** the server calls Claude, OpenAI or Gemini with its own
  key, through one provider-neutral layer (`llm`). A workspace's owner can
  instead set the workspace's own provider and key; it is checked, stored
  encrypted and never shown again. Ask your
  workspace runs a tool loop (search, read a page) that sees only what the
  user may see.

## 5. Deployment

```mermaid
flowchart LR
    subgraph host["One host or container"]
        srv["doctree-server<br/>(also serves the web build)"]
    end
    browser["Browsers"] -->|HTTPS, via a reverse proxy| srv
    apps["Desktop and mobile apps"] -->|HTTPS| srv
    srv --> pg[(PostgreSQL)]
    srv --> s3[(S3 or a local folder)]
    srv --> smtp[SMTP]
```

- Configuration comes from the environment: `DATABASE_URL`,
  `DOCTREE_JWT_SECRET`, `DOCTREE_APP_URL`, `DOCTREE_SMTP_URL`,
  `DOCTREE_FILE_STORE` (a folder on the server, or an S3-compatible bucket),
  `DOCTREE_MAX_UPLOAD_MB`, and optionally an AI key
  (`ANTHROPIC_API_KEY`, `OPENAI_API_KEY` or `GEMINI_API_KEY`). See `.env.example`.
- Migrations run when the server starts.
- In development, `docker compose up -d` starts PostgreSQL and Mailpit.
- CI builds and tests the server and the web app, and builds Android and iOS
  apps on demand and on version tags.

## 6. Quality attributes

| Concern | How it is handled |
|---|---|
| Offline use | Every doc is saved on the device first. Unsent edits are kept in a list and synced on reconnect, even for pages that are closed. |
| Consistency | Yjs CRDTs merge concurrent edits. The server stores updates before it acknowledges them. The compactor deletes exactly the updates it merged, and readers load the log before the state. |
| Security | Tokens are kept only as hashes. Email links are single-use and carry the token in the URL fragment. Uploads are checked by their bytes (no SVG) and served with `nosniff` and a sandboxing CSP. There are rate limits for sign-in, email, invitations, uploads, comments and AI. |
| Privacy | Guests never receive the folder doc. Private docs are refused to everyone but their owner. Comments, search and the inbox all check page access. |
| Performance | One socket per workspace. Compacted state plus a short log. Big grids draw only the rows in view. |
| Portability | One TypeScript UI and sync engine on every platform. Only the local store differs. |

## 7. Limits and next steps

- **One server process.** Fan-out between sockets is an in-process broadcast.
  Running more than one process needs `LISTEN/NOTIFY` or Redis, and shared
  rate limits.
- **Comment pushes carry no content.** The socket says what changed; the app
  then fetches it over REST. Simple and safe (REST checks access), at the
  cost of one extra request per change.
- **Large databases** open every row doc, in batches: about 3 seconds for
  3,000 rows on a new device. Far bigger databases will need the server-side
  `row_cell` cache, so views can be filtered and paged on the server.
- **Backlinks lag a little.** They are read by the indexer, so a new link
  shows on the other page once the page is quiet and indexed (about one to
  two minutes).
- Still to do in Phase 5, later: OAuth sign-in. AI comes last (Phase 6).
