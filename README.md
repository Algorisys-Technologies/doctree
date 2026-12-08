# Doctree

A local-first workspace for pages, documents and databases. It runs on the
web, the desktop and mobile.

> **Status:** Phases 1 to 4 done (pages, sync and collaboration, databases,
> search, publishing, templates, mobile, version history); Phase 5
> (collaboration) under way: comments, mentions, the inbox, and links between
> pages with backlinks are done. AI comes last (Phase 6): writer
> actions and "Ask your workspace" exist already. See
> [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) for the design and the phases,
> [docs/HLD.md](docs/HLD.md) and [docs/LLD.md](docs/LLD.md) for the high- and
> low-level design, and [docs/ERD.md](docs/ERD.md) for the data model.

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
                                     # uploaded images go to ./data/files (see .env.example for S3)
cp .env.example .env

set -a; . ./.env; set +a             # the server reads its settings from the environment
cargo run -p doctree-server          # API on http://127.0.0.1:8730
bun run dev                          # web UI on http://localhost:5173 (proxies /api to the server)
bun run dev:desktop                  # the same UI in the Tauri desktop shell

cargo test --workspace               # Rust tests (the end-to-end ones need DATABASE_URL)
bun run check && bun run test        # TypeScript types + tests
```

## Licence

Doctree is licensed under the [GNU AGPL v3.0 or later](LICENSE).

- zen-ui comes from the same author as Doctree, who uses it here under their
  own terms.
- TODO: `packages/block-editor-*` are marked UNLICENSED until their licence is
  chosen (they are written from our own design only, so they can join zen-ui).
