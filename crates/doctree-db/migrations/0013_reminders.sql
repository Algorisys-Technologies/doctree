-- Reminders: a person's note to be told about a page at a time, or about a
-- row a while before the date in one of its date cells. The server re-reads
-- the date when the row changes, so moving the date moves the reminder.
CREATE TABLE reminder (
    id             uuid PRIMARY KEY,
    workspace_id   uuid NOT NULL REFERENCES workspace(id) ON DELETE CASCADE,
    user_id        uuid NOT NULL REFERENCES app_user(id) ON DELETE CASCADE,
    page_id        uuid NOT NULL,          -- the page to open: the page itself, or a row's database
    oid            uuid NOT NULL,          -- the page, or the row
    field_id       text,                   -- a date field of the row; NULL: at `remind_at`
    before_minutes integer NOT NULL DEFAULT 0,
    at_minute      integer NOT NULL DEFAULT 540, -- for dates without a time: minutes after local midnight
    time_zone      text NOT NULL,          -- IANA name, for local times
    note           text NOT NULL DEFAULT '',
    remind_at      timestamptz,            -- NULL: the date is empty
    checked_at     timestamptz NOT NULL DEFAULT now(),
    fired_at       timestamptz,
    created_at     timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX reminder_due_idx ON reminder (remind_at) WHERE fired_at IS NULL;
CREATE INDEX reminder_oid_idx ON reminder (oid);
CREATE INDEX reminder_user_idx ON reminder (workspace_id, user_id);

ALTER TABLE notification
    ALTER COLUMN thread_id DROP NOT NULL,
    ALTER COLUMN comment_id DROP NOT NULL,
    ADD COLUMN reminder_id uuid REFERENCES reminder(id) ON DELETE CASCADE;
