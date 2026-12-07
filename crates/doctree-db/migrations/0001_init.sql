-- Doctree initial schema. See docs/ARCHITECTURE.md.

CREATE TABLE app_user (
    id            uuid PRIMARY KEY,
    email         text NOT NULL UNIQUE,
    name          text NOT NULL DEFAULT '',
    password_hash text,                      -- null for magic-link / OAuth-only users
    created_at    timestamptz NOT NULL DEFAULT now(),
    updated_at    timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE refresh_token (
    token_hash text PRIMARY KEY,             -- sha-256 of the token, never the token itself
    user_id    uuid NOT NULL REFERENCES app_user(id) ON DELETE CASCADE,
    expires_at timestamptz NOT NULL,
    revoked_at timestamptz,
    created_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX refresh_token_user_idx ON refresh_token(user_id);

CREATE TABLE workspace (
    id         uuid PRIMARY KEY,
    name       text NOT NULL,
    icon       text NOT NULL DEFAULT '',
    owner_id   uuid NOT NULL REFERENCES app_user(id),
    folder_oid uuid NOT NULL,                -- the workspace's folder doc
    created_at timestamptz NOT NULL DEFAULT now(),
    deleted_at timestamptz
);

CREATE TYPE member_role AS ENUM ('owner', 'member', 'guest');

CREATE TABLE workspace_member (
    workspace_id uuid NOT NULL REFERENCES workspace(id) ON DELETE CASCADE,
    user_id      uuid NOT NULL REFERENCES app_user(id) ON DELETE CASCADE,
    role         member_role NOT NULL,
    joined_at    timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (workspace_id, user_id)
);
CREATE INDEX workspace_member_user_idx ON workspace_member(user_id);

-- Per-page grants for guests (members see every non-private page).
CREATE TABLE page_grant (
    workspace_id uuid NOT NULL REFERENCES workspace(id) ON DELETE CASCADE,
    page_id      uuid NOT NULL,
    user_id      uuid NOT NULL REFERENCES app_user(id) ON DELETE CASCADE,
    can_write    boolean NOT NULL DEFAULT false,
    PRIMARY KEY (workspace_id, page_id, user_id)
);

CREATE TYPE collab_kind AS ENUM ('folder', 'user', 'document', 'database', 'row');

-- One row per Yjs doc: the compacted state. Not partitioned, on purpose.
CREATE TABLE collab (
    oid          uuid PRIMARY KEY,
    workspace_id uuid NOT NULL REFERENCES workspace(id) ON DELETE CASCADE,
    kind         collab_kind NOT NULL,
    state        bytea NOT NULL,             -- full state as one Yjs v1 update
    state_vector bytea NOT NULL,
    compacted_seq bigint NOT NULL DEFAULT 0, -- last collab_update.seq merged into state
    created_at   timestamptz NOT NULL DEFAULT now(),
    updated_at   timestamptz NOT NULL DEFAULT now(),
    deleted_at   timestamptz
);
CREATE INDEX collab_workspace_idx ON collab(workspace_id);

-- Append-only log of updates not yet compacted. `seq` is the workspace-wide
-- resume cursor clients use (bigserial is global, so it is monotonic per workspace too).
CREATE TABLE collab_update (
    seq          bigserial PRIMARY KEY,
    workspace_id uuid NOT NULL REFERENCES workspace(id) ON DELETE CASCADE,
    oid          uuid NOT NULL,
    update       bytea NOT NULL,
    author_id    uuid REFERENCES app_user(id) ON DELETE SET NULL,
    created_at   timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX collab_update_ws_seq_idx ON collab_update(workspace_id, seq);
CREATE INDEX collab_update_oid_idx ON collab_update(oid, seq);

-- User files (bytes live in S3/MinIO).
CREATE TABLE file_object (
    id           uuid PRIMARY KEY,
    workspace_id uuid NOT NULL REFERENCES workspace(id) ON DELETE CASCADE,
    owner_id     uuid REFERENCES app_user(id) ON DELETE SET NULL,
    object_key   text NOT NULL UNIQUE,
    content_type text NOT NULL,
    size_bytes   bigint NOT NULL,
    created_at   timestamptz NOT NULL DEFAULT now()
);
