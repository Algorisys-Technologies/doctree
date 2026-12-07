# Flowy

A local-first workspace for pages, documents and databases. It runs on the web, the
desktop and mobile.

> **Status:** Phase 0 (skeleton). See [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) for the
> design and the phases.

## Stack

- **Server:** Rust, axum + tokio, sqlx, PostgreSQL (`crates/`)
- **Collaboration:** Yjs in the clients, `yrs` on the server, one WebSocket per workspace
- **UI:** SolidJS + zen-ui (`apps/web`)
- **Desktop and mobile:** Tauri 2 around the same UI (`apps/desktop`)
- **Block editor:** a standalone, reusable package (`packages/block-editor-*`), meant to
  move into zen-ui later

## Layout

```
crates/flowy-server         HTTP + realtime server
crates/flowy-collab         yrs merge / diff / compaction
crates/flowy-db             Postgres access + migrations
crates/flowy-proto          sync protocol (protobuf)
apps/web                    Solid app (also what Tauri loads)
apps/desktop/src-tauri      Tauri 2 shell
packages/flowy-model        folder / document / database / row doc schemas
packages/flowy-sync         sync engine + storage adapters
packages/block-editor-core  editor engine (no Flowy imports)
packages/block-editor-solid editor Solid binding (no Flowy imports)
```

## Develop

Needs Rust (stable), [bun](https://bun.sh), Docker, and the
[Tauri prerequisites](https://v2.tauri.app/start/prerequisites/) for the desktop app.

```sh
bun install
docker compose up -d                 # Postgres on 127.0.0.1:54329
cp .env.example .env

bun run dev                          # web UI on http://localhost:5173
bun run dev:desktop                  # the same UI in the Tauri desktop shell
DATABASE_URL=postgres://flowy:flowy@127.0.0.1:54329/flowy cargo run -p flowy-server

cargo test --workspace               # Rust tests
bun run check && bun test packages   # TypeScript types + tests
```

## Licence

Flowy is licensed under the [GNU AGPL v3.0 or later](LICENSE).

TODO: decide the licences that combine here before distributing Flowy:
- zen-ui is PolyForm-Noncommercial-1.0.0, which does not combine cleanly with AGPL.
- `packages/block-editor-*` are marked UNLICENSED until their licence is chosen
  (they are written from our own design only, so they can join zen-ui).
