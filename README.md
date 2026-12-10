# Doctree

A local-first workspace for pages, documents and databases. It runs on the
web, the desktop and mobile.

![The block editor, with a link to another page, a callout, to-dos and the page tree](docs/screenshots/editor.png)

> **Status:** Phases 1 to 4 done (pages, sync and collaboration, databases,
> search, publishing, templates, mobile, version history); Phase 5
> (collaboration) under way: comments, mentions, the inbox, and links between
> pages with backlinks are done. AI comes last (Phase 6): writer
> actions and "Ask your workspace" exist already. See
> [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) for the design and the phases,
> [docs/HLD.md](docs/HLD.md) and [docs/LLD.md](docs/LLD.md) for the high- and
> low-level design, and [docs/ERD.md](docs/ERD.md) for the data model.

## Features

### Pages and the editor

- A block editor: text, three heading levels, bulleted and numbered lists,
  to-dos, toggles, quotes, callouts, code blocks, dividers, tables, columns,
  images, file attachments, and equations (block and inline, written in TeX and
  drawn with KaTeX).
- A table of contents block that lists the page's headings and stays up to date.
- Synced blocks: blocks that stay the same on every page you paste them
  into. Edit any copy and all of them change. "Unsync" turns one copy into
  ordinary blocks. A block made on a private page is private too.
- Bookmarks: a card with the linked page's title, description and picture.
  The server reads these. It only fetches public http(s) addresses.
- Embeds: YouTube, Vimeo, Loom, Figma, CodePen, Spotify, Google Docs and
  Google Maps, in a sandboxed frame. Other links become bookmarks.
- Type `/` for the block menu. Markdown shortcuts work as you type
  (`#`, `-`, `1.`, `[]`).
- Drag blocks by their handle to move them. Tab and Shift+Tab nest them.
- A page tree in the sidebar: nest, move, rename and delete pages. Deleted
  pages go to the trash, and you can restore them.
- Pages inside pages: "/Page" adds a child page as a block. Deleting the block
  puts the page in the trash, and undo brings it back.
- Links between pages: type `[[` or use "/Link to page". Each page lists its
  backlinks.
- Version history for every page.
- Duplicate a page, save it as a template, or start a new page from one.
- Markdown export and import. The sidebar's import also takes CSV files.
- Notion import: pick a Notion export (Markdown & CSV, as a .zip) in the
  sidebar's import. Pages keep their nesting, pictures and links between
  them. Databases keep their rows and the rows' pages. Other apps can do the
  same through the API (`POST /api/v1/workspaces/{id}/import/notion`).
- Confluence import: export a space as HTML or XML (Space settings → Export
  space) and pick the .zip in the sidebar's import. Pages keep their tree,
  text, tables, code, panels, expands, task lists, pictures and attachments,
  and links between them become page mentions. An XML export also brings
  comments (inline ones on the text they were on, resolved ones resolved)
  and page restrictions, matched to this workspace's members by email and to
  groups by name. The server does the work, so it is also in the API
  (`POST /api/v1/workspaces/{id}/import/confluence`).
- HTML export, and "Print or save as PDF" through the browser's print dialog.
  The HTML is one file, with pictures inside. The API exports documents too
  (`GET /api/v1/workspaces/{id}/pages/{page}/export?format=html|markdown`).

| Block menu | Quick find and full-text search |
| --- | --- |
| ![The slash menu with text, heading and list blocks](docs/screenshots/slash-menu.png) | ![Quick find, with title matches and matches in the page text](docs/screenshots/quick-find.png) |

### Databases

- Grid, board, calendar, gallery, list and timeline views. Each database can
  have several views, each with its own filters and sorts. Grids can group
  rows by a select field. Galleries show cards topped by a picture. Timelines
  draw rows from a start date to an end date: drag a bar to move it, or its
  ends to change one date.
- Field types: text, number, select, multi-select, checkbox, date, link,
  checklist, files and media, person, relation, rollup, formula, created time,
  last edited, created by and last edited by.
- Open any row as a full page.
- Put a database inside a document (inline databases).
- Large databases stay fast: grids and boards draw only the rows in view, and
  rows sync in batches.
- CSV import and export. Export a view as it shows (its fields, filters and
  sorts). Import into a database, choosing the field for each column, or import
  a CSV file from the sidebar as a new database. Field types come from the
  values: numbers, dates, checkboxes, links, and choices.

![A database grid with select, date, person and checklist fields](docs/screenshots/database-grid.png)

| Board view | Calendar view |
| --- | --- |
| ![The same database as a board, grouped by status](docs/screenshots/database-board.png) | ![The same database on a calendar, by due date](docs/screenshots/database-calendar.png) |

### Working together

- Real-time collaboration with remote cursors. Two people can edit the same
  page at the same time without losing changes.
- Comments on selected text, with replies and @mentions.
- An inbox for mentions and replies. Mentions are also sent by email.
- Reminders: about a page at a time you pick, or about a row a while before
  one of its dates. A row's reminder follows its date when the date moves.
  Reminders arrive in the inbox and by email.
- Workspaces with members, and email invitations. The owner can make members
  admins, who manage the workspace with them: invitations, the audit log,
  backups, webhooks, bots and AI settings
  (`PATCH /api/v1/workspaces/{id}/members/{user}`).
- Groups of members, such as teams. Owners and admins make them.
- Remove people from a workspace (owners anyone, admins members and guests),
  or leave one yourself, from Share. Their open pages close at once.
- Hand a workspace over to another member: choose "Owner…" as their role in
  Share. You become an admin.
- Restricted pages: limit a page and everything under it (a whole space, or
  any page) to people and groups, who can view, comment or edit. Others do
  not see it at all. Owners and admins can always open it. A restricted page
  inside another one can also require access to the outer one. Use
  "Permissions…" in the page menu
  (`PUT /api/v1/workspaces/{id}/pages/{page}/permissions`).
- Share one page with a guest, without giving them the whole workspace. On a
  restricted page, only people who can edit it share it.
- Private pages that only their owner can open.
- Publish a page to the web with a public link.

![A comment thread on selected text, with a reply](docs/screenshots/comments.png)

### Local-first and offline

- Every edit is saved on the device first (IndexedDB on the web, SQLite on
  the desktop and mobile), then synced.
- Doctree works offline. Edits sync when the connection comes back, and so do
  pictures and files added meanwhile.
- Browser tabs share one connection and stay in step with each other.
- You can also use Doctree on one device only, without an account.

### Everywhere

- Web app, desktop app (Tauri 2), and Android and iOS builds.
- A layout for phones and narrow windows. Below 720px the sidebar becomes an
  overlay.
- Quick find: Ctrl/Cmd+P or Ctrl/Cmd+K opens any page by its title, and
  searches the text of every page.
- Light and dark: "Appearance" in the sidebar. It follows the system by
  default. Signed in, your choice follows you to every device; apps can read
  and set it at `/api/v1/me/preferences`.

| Phone | Phone, with the sidebar open |
| --- | --- |
| <img src="docs/screenshots/mobile-page.png" alt="A page on a phone" width="300"> | <img src="docs/screenshots/mobile-sidebar.png" alt="The page tree on a phone" width="300"> |

### Accounts

- Sign in with email and password, or with a magic link sent by email.
- Change your name and password in your profile.
- Images and files go to a folder on the server, or to S3-compatible storage.
- Backups: a workspace's owner downloads one ZIP with its pages, databases,
  files, comments, saved versions, published pages and reminders (workspace
  menu, or `GET /api/v1/workspaces/{id}/backup`). "Restore from a backup…"
  makes the workspace again on a server that does not have it, for example
  after moving servers, and offers to invite its members again. Other
  members' private pages are not in the owner's backup.
- Audit log: owners see who invited and joined, shared and published pages,
  changed privacy, made or deleted API tokens, deleted pages for good, changed
  the AI settings, and made backups (workspace menu, or
  `GET /api/v1/workspaces/{id}/audit`). Events are kept for a year
  (`DOCTREE_AUDIT_DAYS`).

### API

- Every workspace has a REST API at `/api/v1`, described by OpenAPI at
  `/api/v1/openapi.json`: pages as Markdown, databases with their rows and
  computed cells, the page tree, members and search.
- Make tokens in Settings → API tokens: personal tokens act as you; bots are
  members of their own. Read-only or read and write.
- What the API writes shows at once to everyone who has the page open.
- Webhooks (workspace menu, owners): Doctree POSTs the workspace's events to
  a URL as signed JSON. Events include pages and rows edited, comments, members
  joining, pages shared or published, and API tokens. Failed deliveries are
  tried again for about 7 hours. Edits to private pages are not sent.

### AI (optional)

- Writer actions in the editor: select text and choose "Ask AI".
- "Ask your workspace": ask a question and get an answer from your pages.
- Works with Claude, OpenAI or Gemini. The server holds the key, so the apps
  never see it. Each workspace can also bring its own key.
- AI is off when no key is set.

## Stack

- **Server:** Rust, axum + tokio, sqlx, PostgreSQL (`crates/`)
- **Collaboration:** Yjs in the clients, `yrs` on the server, one WebSocket per workspace
- **UI:** SolidJS + zen-ui (`apps/web`)
- **Desktop and mobile:** Tauri 2 around the same UI (`apps/desktop`)
- **Block editor:** a standalone, reusable package (`packages/block-editor-*`), meant to
  move into zen-ui later

## Layout

```
crates/doctree-server         HTTP + realtime server
crates/doctree-collab         yrs merge / diff / compaction
crates/doctree-db             Postgres access + migrations
crates/doctree-proto          sync protocol (protobuf)
apps/web                    Solid app (also what Tauri loads)
apps/desktop/src-tauri      Tauri 2 shell
packages/doctree-model        folder / document / database / row doc schemas
packages/doctree-sync         sync engine + storage adapters
packages/block-editor-core  editor engine (no Doctree imports)
packages/block-editor-solid editor Solid binding (no Doctree imports)
```

## Develop

Needs Rust (stable), [bun](https://bun.sh), Docker, and the
[Tauri prerequisites](https://v2.tauri.app/start/prerequisites/) for the desktop app.

```sh
bun install
docker compose up -d                 # Postgres on 127.0.0.1:54329, Mailpit (dev email) on :1025
                                     # every email the server sends lands in http://localhost:8025
                                     # uploads go to ./data/files (see .env.example for S3)
cp .env.example .env

set -a; . ./.env; set +a             # the server reads its settings from the environment
cargo run -p doctree-server          # API on http://127.0.0.1:8730
bun run dev                          # web UI on http://localhost:5173 (proxies /api to the server)
bun run dev:desktop                  # the same UI in the Tauri desktop shell

cargo test --workspace               # Rust tests (the end-to-end ones need DATABASE_URL)
bun run check && bun run test        # TypeScript types + tests
```

The server applies database migrations (`crates/doctree-db/migrations`) when it
starts, so there is nothing to run by hand: after pulling, restart
`cargo run -p doctree-server`. The tests migrate their database the same way.

## Host it on a VPS

One server (a DigitalOcean droplet, a Contabo VPS) runs everything: the API,
the web app and, by default, the uploaded files.

```sh
bun install && bun run build                 # the web app, into apps/web/dist
cargo build --release -p doctree-server      # target/release/doctree-server
```

Run `doctree-server` with the settings from `.env.example`. Set at least
`DATABASE_URL`, `DOCTREE_JWT_SECRET`, `DOCTREE_APP_URL` and
`DOCTREE_WEB_DIR=apps/web/dist`. Put a reverse proxy with TLS (Caddy, nginx)
in front of port 8730. Let it pass WebSockets, and let it take uploads as large
as `DOCTREE_MAX_UPLOAD_MB` (in nginx: `client_max_body_size 100m;`).

Files go to one of two places, set by `DOCTREE_FILE_STORE`:

- `local` (the default): a folder on the server, `DOCTREE_FILES_DIR`. Back it up
  with the database.
- `s3`: a bucket in DigitalOcean Spaces, Contabo Object Storage, Cloudflare R2,
  Backblaze B2, MinIO or AWS. Set `DOCTREE_S3_BUCKET`, `DOCTREE_S3_ENDPOINT`,
  `DOCTREE_S3_REGION` and the access keys. Files still go through the server,
  which checks who may read them, so the bucket stays private.

### Upgrading

Stop the server, put the new build in place, and start it again. It updates the
database on start: back the database up first.

Notes for each upgrade:

- **December 2026 (Confluence import):**
  - Confluence imports take uploads of up to 512 MB. Raise the reverse
    proxy's limit for `/api/v1/workspaces/*/import/confluence` to match.

- **December 2026 (owners, guests and webhooks on restricted pages):**
  - One database migration, applied on start: restricted pages may also
    require access to the restricted page above them (off for pages
    restricted before).
  - Webhooks no longer hear of pages their maker cannot open.

- **December 2026 (admins, groups, restricted pages):**
  - Three database migrations, applied on start: the admin role, groups,
    and restricted pages with their lists.
  - Owners can make members admins. Admins can do what only owners could
    before (invitations, the audit log, backups, webhooks, bots, AI
    settings), except changing roles.
  - Backups now carry groups and restricted pages. A restore brings groups
    back empty: put people back in them once they have joined again.
    Older backups still restore.

- **December 2026 (API, backups, Notion import):**
  - Two database migrations, applied on start: synced blocks' home pages, and
    each account's appearance (light or dark).
  - Notion imports take uploads of up to 256 MB. Raise the reverse proxy's
    limit for `/api/v1/workspaces/*/import/notion` to match.
  - Backups now carry comments, saved versions, published pages and
    reminders. Older backups still restore.
- **December 2026 (editor blocks and files):**
  - The database gets a new column for file names. This happens on start, with
    nothing to do by hand.
  - Uploads may now be up to 100 MB (`DOCTREE_MAX_UPLOAD_MB`). Raise the reverse
    proxy's limit to match; nginx refuses anything over 1 MB by default
    (`client_max_body_size 100m;`).
  - Files that nothing uses any more are deleted after 30 days
    (`DOCTREE_FILE_GRACE_DAYS`).
  - Optional: set `DOCTREE_FILE_STORE` (`local` or `s3`). A server with only
    `DOCTREE_S3_BUCKET` set keeps using S3 as before.

### Backups

Back up the database and the files (the `data/files` folder or the S3 bucket)
as you would for any server. A workspace's owner or an admin can also download a backup of
the workspace alone, and restore it on another server. Restoring takes uploads
of up to 8 GB; raise the reverse proxy's limit for
`/api/v1/workspaces/restore` to match.

### Webhooks

Webhooks call public addresses only. On a private network, set
`DOCTREE_WEBHOOKS_ALLOW_PRIVATE=1` to let them call addresses there too. A
webhook hears of a restricted page only while the person who made it can
open that page.

## Licence

Doctree is licensed under the [GNU AGPL v3.0 or later](LICENSE).

- zen-ui comes from the same author as Doctree, who uses it here under their
  own terms.
- TODO: `packages/block-editor-*` are marked UNLICENSED until their licence is
  chosen (they are written from our own design only, so they can join zen-ui).
