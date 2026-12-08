-- A workspace's own AI provider and key ("bring your own key"). Without a
-- row, the workspace uses the server's AI, if it has one. The key is
-- encrypted by the server (see doctree-server's vault.rs); key_hint is its
-- last four characters, to show which key is saved.
CREATE TABLE workspace_ai (
    workspace_id  uuid PRIMARY KEY REFERENCES workspace (id) ON DELETE CASCADE,
    provider      text NOT NULL CHECK (provider IN ('anthropic', 'openai', 'gemini')),
    model         text NOT NULL,
    key_sealed    bytea NOT NULL,
    key_hint      text NOT NULL,
    updated_by    uuid REFERENCES app_user (id) ON DELETE SET NULL,
    updated_at    timestamptz NOT NULL DEFAULT now()
);
