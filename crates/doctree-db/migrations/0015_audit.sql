-- Who did what to a workspace: members, sharing, publishing, tokens, backups.
-- Edits to pages are not here (versions have those).
CREATE TABLE audit_event (
    id           bigserial PRIMARY KEY,
    workspace_id uuid NOT NULL REFERENCES workspace(id) ON DELETE CASCADE,
    -- Who did it; null for the server itself, or someone since deleted.
    actor_id     uuid REFERENCES app_user(id) ON DELETE SET NULL,
    action       text NOT NULL,
    detail       jsonb NOT NULL DEFAULT '{}',
    created_at   timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX audit_event_ws_idx ON audit_event(workspace_id, id DESC);
CREATE INDEX audit_event_age_idx ON audit_event(created_at);
