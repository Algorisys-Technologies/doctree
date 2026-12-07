-- Email: verified addresses, magic links, confirmation links and invitations.

-- Set when someone proves they read this address (a link we emailed).
ALTER TABLE app_user ADD COLUMN email_verified_at timestamptz;
-- Emails are stored lowercased; this keeps it so whatever the caller does.
CREATE UNIQUE INDEX app_user_email_lower_idx ON app_user (lower(email));

CREATE TYPE email_token_purpose AS ENUM ('verify_email', 'magic_link', 'invite');

-- Single-use tokens sent by email. Only the SHA-256 of the token is stored.
CREATE TABLE email_token (
    token_hash   text PRIMARY KEY,
    purpose      email_token_purpose NOT NULL,
    email        text NOT NULL,                                       -- lowercased
    workspace_id uuid REFERENCES workspace(id) ON DELETE CASCADE,     -- invites
    invited_by   uuid REFERENCES app_user(id) ON DELETE SET NULL,     -- invites
    expires_at   timestamptz NOT NULL,
    used_at      timestamptz,
    created_at   timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX email_token_invites_idx ON email_token (workspace_id) WHERE purpose = 'invite';
