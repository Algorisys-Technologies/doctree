-- Comments on pages. A thread is tied to a range of the page's text by two
-- Yjs relative positions (encoded by the client), so it follows the text as
-- people edit, and anyone who can open the page may comment, even read-only.
CREATE TABLE comment_thread (
    id           uuid PRIMARY KEY,
    workspace_id uuid NOT NULL REFERENCES workspace(id) ON DELETE CASCADE,
    oid          uuid NOT NULL REFERENCES collab(oid) ON DELETE CASCADE,
    anchor_start bytea NOT NULL,
    anchor_end   bytea NOT NULL,
    quote        text NOT NULL,                -- the text commented on, when it was
    created_by   uuid REFERENCES app_user(id) ON DELETE SET NULL,
    created_at   timestamptz NOT NULL DEFAULT now(),
    resolved_at  timestamptz,
    resolved_by  uuid REFERENCES app_user(id) ON DELETE SET NULL
);
CREATE INDEX comment_thread_oid_idx ON comment_thread (oid, created_at);

CREATE TABLE comment (
    id         uuid PRIMARY KEY,
    thread_id  uuid NOT NULL REFERENCES comment_thread(id) ON DELETE CASCADE,
    author_id  uuid REFERENCES app_user(id) ON DELETE SET NULL,
    body       text NOT NULL,
    mentions   uuid[] NOT NULL DEFAULT '{}',
    created_at timestamptz NOT NULL DEFAULT now(),
    edited_at  timestamptz
);
CREATE INDEX comment_thread_idx ON comment (thread_id, created_at);

-- A person's inbox: mentions of them, and replies in threads they are part of.
CREATE TABLE notification (
    id           bigserial PRIMARY KEY,
    user_id      uuid NOT NULL REFERENCES app_user(id) ON DELETE CASCADE,
    workspace_id uuid NOT NULL REFERENCES workspace(id) ON DELETE CASCADE,
    kind         text NOT NULL,                 -- 'mention' or 'reply'
    oid          uuid NOT NULL,
    thread_id    uuid NOT NULL REFERENCES comment_thread(id) ON DELETE CASCADE,
    comment_id   uuid NOT NULL REFERENCES comment(id) ON DELETE CASCADE,
    actor_id     uuid REFERENCES app_user(id) ON DELETE SET NULL,
    created_at   timestamptz NOT NULL DEFAULT now(),
    read_at      timestamptz
);
CREATE INDEX notification_user_idx ON notification (user_id, workspace_id, created_at DESC);
