-- The public API (/api/v1). Other apps call it with a token instead of signing in.
--
-- A personal token acts as the person who made it, in one workspace, and
-- stops working if they leave it. A bot token acts as a bot: a user that
-- cannot sign in, made a member of the workspace by its owner, so its edits
-- carry a name and the usual access checks apply (it sees no private pages).

ALTER TABLE app_user ADD COLUMN bot boolean NOT NULL DEFAULT false;

CREATE TYPE api_token_kind AS ENUM ('personal', 'bot');

CREATE TABLE api_token (
    id           uuid PRIMARY KEY,
    token_hash   text NOT NULL UNIQUE,                                  -- sha-256, never the token
    workspace_id uuid NOT NULL REFERENCES workspace(id) ON DELETE CASCADE,
    user_id      uuid NOT NULL REFERENCES app_user(id) ON DELETE CASCADE, -- who it acts as
    kind         api_token_kind NOT NULL,
    name         text NOT NULL,
    can_write    boolean NOT NULL,
    created_by   uuid REFERENCES app_user(id) ON DELETE SET NULL,
    created_at   timestamptz NOT NULL DEFAULT now(),
    last_used_at timestamptz
);
CREATE INDEX api_token_workspace_idx ON api_token(workspace_id);
