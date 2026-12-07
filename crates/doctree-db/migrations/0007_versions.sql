-- Earlier states of pages, for version history. The compactor saves one at
-- most every few minutes while a page changes; the latest few are kept.
CREATE TABLE collab_version (
    id           bigserial PRIMARY KEY,
    oid          uuid NOT NULL REFERENCES collab(oid) ON DELETE CASCADE,
    workspace_id uuid NOT NULL REFERENCES workspace(id) ON DELETE CASCADE,
    state        bytea NOT NULL,
    created_at   timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX collab_version_oid_idx ON collab_version (oid, created_at DESC);
