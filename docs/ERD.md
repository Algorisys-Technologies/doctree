# Doctree data model (ERD)

Doctree keeps data in two places:

1. **PostgreSQL** (`crates/doctree-db/migrations`): accounts, workspaces,
   access, the Yjs docs as bytes, files, search text, published pages,
   versions, comments and the inbox.
2. **Yjs docs**, stored as bytes in `collab.state` and `collab_update.update`.
   Pages, databases and rows live there. The server reads them only to build
   guests' views, search text, published pages and versions.

This file shows both. See [ARCHITECTURE.md](ARCHITECTURE.md) for the reasons,
[HLD.md](HLD.md) for the system and [LLD.md](LLD.md) for the modules.

## PostgreSQL tables

```mermaid
erDiagram
    app_user ||--o{ refresh_token : "signs in with"
    app_user ||--o{ workspace : "owns"
    app_user ||--o{ workspace_member : "is"
    workspace ||--o{ workspace_member : "has"
    workspace ||--o{ page_grant : "shares pages by"
    app_user ||--o{ page_grant : "is granted"
    workspace ||--o{ email_token : "invites with"
    app_user |o--o{ email_token : "invited by"
    workspace ||--o{ collab : "holds"
    app_user |o--o{ collab : "owns (private)"
    collab ||--o{ collab_update : "pending updates"
    app_user |o--o{ collab_update : "authored"
    collab ||--o{ collab_version : "versions"
    collab ||--o| collab_text : "search text"
    collab ||--o| published_page : "published as"
    app_user ||--o{ published_page : "published by"
    workspace ||--o{ file_object : "stores"
    app_user |o--o{ file_object : "uploaded"
    collab ||--o{ comment_thread : "commented on"
    workspace ||--o{ comment_thread : "has"
    app_user |o--o{ comment_thread : "started / resolved"
    comment_thread ||--o{ comment : "contains"
    app_user |o--o{ comment : "wrote"
    app_user ||--o{ notification : "receives"
    comment_thread ||--o{ notification : "about"
    comment ||--o{ notification : "about"
    app_user |o--o{ notification : "caused by"
    collab ||--o{ page_link : "links from"
    workspace ||--o{ page_link : "has"
    workspace ||--o| workspace_ai : "uses its own AI by"
    workspace ||--o{ user_group : "has"
    user_group ||--o{ group_member : "holds"
    app_user ||--o{ group_member : "is in"
    workspace ||--o{ page_scope : "restricts pages by"
    page_scope ||--o{ scope_access : "lists"
    user_group |o--o{ scope_access : "is listed"
    app_user |o--o{ scope_access : "is listed"
    page_scope |o--o{ collab : "holds (restricted)"

    app_user {
        uuid id PK
        text email UK "unique on lower(email)"
        text name
        text password_hash "null: magic-link only"
        timestamptz email_verified_at
        timestamptz created_at
        timestamptz updated_at
    }
    refresh_token {
        text token_hash PK "SHA-256, never the token"
        uuid user_id FK
        timestamptz expires_at
        timestamptz revoked_at
        timestamptz created_at
    }
    workspace {
        uuid id PK "also the folder doc's id"
        text name
        text icon
        uuid owner_id FK
        uuid folder_oid
        timestamptz created_at
        timestamptz deleted_at
    }
    workspace_member {
        uuid workspace_id PK, FK
        uuid user_id PK, FK
        member_role role "owner | member | guest"
        timestamptz joined_at
    }
    page_grant {
        uuid workspace_id PK, FK
        uuid page_id PK "a page in the folder doc"
        uuid user_id PK, FK
        boolean can_write
    }
    email_token {
        text token_hash PK "SHA-256"
        email_token_purpose purpose "verify_email | magic_link | invite"
        text email
        uuid workspace_id FK "invites"
        uuid invited_by FK "invites"
        uuid page_id "page invites"
        boolean can_write "page invites"
        timestamptz expires_at
        timestamptz used_at
        timestamptz created_at
    }
    collab {
        uuid oid PK "the Yjs doc's id"
        uuid workspace_id FK
        collab_kind kind "folder | user | document | database | row | block"
        bytea state "compacted Yjs v1 update"
        bytea state_vector
        bigint compacted_seq
        uuid owner_id FK "set: private to this user"
        uuid scope_id FK "set: in this restricted page's subtree"
        timestamptz created_at
        timestamptz updated_at
        timestamptz deleted_at "tombstone"
    }
    collab_update {
        bigserial seq PK "workspace-wide order"
        uuid workspace_id FK
        uuid oid
        bytea update "Yjs v1 update"
        uuid author_id FK
        timestamptz created_at
    }
    collab_version {
        bigserial id PK
        uuid oid FK
        uuid workspace_id FK
        bytea state
        timestamptz created_at
    }
    collab_text {
        uuid oid PK, FK
        uuid workspace_id FK
        text body
        tsvector tsv "generated, 'simple' config"
        timestamptz updated_at
    }
    user_group {
        uuid id PK
        uuid workspace_id FK
        text name "unique on lower(name) per workspace"
        uuid created_by FK
        timestamptz created_at
    }
    group_member {
        uuid group_id PK, FK
        uuid user_id PK, FK
    }
    page_scope {
        uuid page_id PK "the restricted page"
        uuid workspace_id FK
        uuid folder_oid UK "its subtree's folder doc"
        uuid parent_folder "the folder doc it shows in"
        uuid parent_id "the page it shows under"
        float position
        uuid created_by FK
        timestamptz created_at
    }
    scope_access {
        uuid scope_id FK
        uuid user_id FK "or"
        uuid group_id FK
        access_level level "view, comment, edit"
    }
    published_page {
        uuid oid PK, FK
        uuid workspace_id FK
        text slug UK
        uuid published_by FK
        timestamptz published_at
    }
    file_object {
        uuid id PK
        uuid workspace_id FK
        uuid owner_id FK
        text object_key UK "key in the object store"
        text content_type
        bigint size_bytes
        timestamptz created_at
    }
    comment_thread {
        uuid id PK
        uuid workspace_id FK
        uuid oid FK "the page"
        bytea anchor_start "Yjs relative position"
        bytea anchor_end "Yjs relative position"
        text quote
        uuid created_by FK
        timestamptz created_at
        timestamptz resolved_at
        uuid resolved_by FK
    }
    comment {
        uuid id PK
        uuid thread_id FK
        uuid author_id FK
        text body
        uuid_array mentions "user ids"
        timestamptz created_at
        timestamptz edited_at
    }
    page_link {
        uuid from_oid PK, FK "the linking page"
        uuid workspace_id FK
        uuid to_page PK "the page linked to"
    }
    workspace_ai {
        uuid workspace_id PK, FK
        text provider "anthropic, openai or gemini"
        text model
        bytea key_sealed "the API key, encrypted"
        text key_hint "its last four characters"
        uuid updated_by FK
        timestamptz updated_at
    }
    notification {
        bigserial id PK
        uuid user_id FK
        uuid workspace_id FK
        text kind "mention | reply"
        uuid oid "the page"
        uuid thread_id FK
        uuid comment_id FK
        uuid actor_id FK
        timestamptz created_at
        timestamptz read_at
    }
```

### Notes on the tables

| Table | Written by | Notes |
|---|---|---|
| `app_user`, `refresh_token`, `email_token` | `auth.rs`, `workspaces.rs`, `guests.rs` | Tokens are stored only as SHA-256 hashes. A refresh token rotates on every use. |
| `workspace`, `workspace_member` | sign-up, invitations, removal | The owner's role cannot be changed by an invitation (`upsert_member`). Removing a member also deletes their groups' and restricted pages' entries, grants, personal tokens, reminders and inbox (`remove_member`). |
| `page_grant` | page invitations | A grant covers the page and everything under it in the folder tree. Sharing again for editing upgrades a grant and never downgrades it. |
| `collab` | the sync socket, the compactor | One row per Yjs doc. `state` plus the pending `collab_update` rows give the full doc. `owner_id` marks private docs. Deleting a page for good leaves a tombstone. |
| `collab_update` | the sync socket | Append-only until the compactor folds it into `collab.state`. The compactor deletes exactly the rows it merged. |
| `collab_version` | the compactor, `POST …/versions` | At most one every 10 minutes while a page changes. The latest 50 are kept per page. |
| `collab_text` | the compactor's index pass | The plain text of pages, for full-text search. |
| `workspace_ai` | the owner, in AI settings | A workspace's own AI provider, model and key. The key is sealed with XChaCha20-Poly1305 under a key derived from `DOCTREE_SECRET_KEY` (else `DOCTREE_JWT_SECRET`), bound to the workspace id. No row: the server's AI. |
| `page_link` | the compactor's index pass | A page's links to other pages (its `mention` nodes). `to_page` has no foreign key: a link may name a page that was deleted. |
| `published_page` | publish | The slug is random. Readers use it without an account. |
| `user_group`, `group_member` | owners and admins (`api/groups.rs`) | Members only, not guests. A change makes open connections check their access again. |
| `page_scope`, `scope_access` | `api/permissions.rs` | A restricted page and its list. `collab.scope_id` tags every doc of its subtree; `scope_level(scope, user)` says what a member may do. Unrestricting moves the docs out before the row goes. |
| `file_object` | uploads | The bytes are in the object store (a local folder or S3). |
| `comment_thread`, `comment` | `comments.rs` | Anchors are opaque to the server. A thread is deleted with its last comment. |
| `api_token` | Settings → API tokens (`tokens.rs`) | Stored only as a SHA-256 hash. A personal token acts as its maker; a bot token acts as its own `app_user` (`bot = true`), a member of the workspace, removed with the token. |
| `reminder` | the reminders API (`api/reminders.rs`), the reminder worker | A page's reminder has a fixed `remind_at`. A row's follows a date cell: the worker reads the date again whenever the row changes (`checked_at`), in the person's IANA `time_zone`. `fired_at` is set in the same transaction that takes it, so it fires once. |
| `notification` | `comments.rs`, the reminder worker | Entries for pages the person can no longer open are hidden when the inbox is read. |

Foreign keys mostly cascade from `workspace` and `collab`. Rows that only
point at a person (`author_id`, `actor_id`, `created_by`, …) become `NULL`
when the person is deleted, so their comments and updates stay.

## Yjs docs (inside `collab.state`)

```mermaid
erDiagram
    FOLDER ||--o{ PAGE_ENTRY : "pages"
    FOLDER ||--o{ CHILD_LIST : "children (order)"
    FOLDER ||--o{ TRASH_ENTRY : "trash"
    PAGE_ENTRY ||--o| DOCUMENT : "kind = document"
    PAGE_ENTRY ||--o| DATABASE : "kind = database"
    DATABASE ||--o{ FIELD : "fields"
    DATABASE ||--o{ VIEW : "views"
    DATABASE ||--o{ ROW : "rows"
    ROW ||--o| DOCUMENT : "body = uuidv5(rowId, 'body')"
    USER_DOC }o--|| FOLDER : "per user, per workspace"

    FOLDER {
        id oid "workspace id, or uuidv5('private:user', workspace)"
    }
    PAGE_ENTRY {
        string name
        string icon
        string kind "space | document | database"
        number createdAt
        string createdBy
        bool template
    }
    CHILD_LIST {
        string parentId
        array pageIds "order of the children"
    }
    TRASH_ENTRY {
        number deletedAt
        string deletedBy
    }
    DOCUMENT {
        XmlFragment content "flat list of blocks, each with id and indent"
        Map meta
    }
    DATABASE {
        Map fields
        Map rows "rowId to createdAt, createdBy"
        Map views
    }
    FIELD {
        string name
        string type "text | number | select | relation | formula | ..."
        Map options "per type"
    }
    VIEW {
        string name
        string layout "grid | board | calendar"
        array rowOrder
        array fieldOrder
        json filters
        json sorts
        string groupBy
    }
    ROW {
        Map cells "fieldId to value"
        Map meta "editedAt, editedBy, icon"
    }
    USER_DOC {
        Map prefs "kind reserved, not used yet"
    }
```

Each box is one Yjs doc (`FOLDER`, `DOCUMENT`, `DATABASE`, `ROW`, `USER_DOC`)
or a map inside one (`PAGE_ENTRY`, `CHILD_LIST`, `TRASH_ENTRY`, `FIELD`, `VIEW`).
Every doc is one `collab` row, whose `kind` says which it is. The `user` kind
is reserved for per-person state (favorites, recent pages), which is not
built yet. Inline databases are document blocks (`embed`) that point at a
child database page.
