-- Guests: people who see only the pages shared with them (page_grant).
-- An invitation may share one page instead of the whole workspace.
ALTER TABLE email_token
    ADD COLUMN page_id   uuid,
    ADD COLUMN can_write boolean NOT NULL DEFAULT false;

CREATE INDEX page_grant_user_idx ON page_grant (workspace_id, user_id);
