-- The page a synced block was made on: the block is private when that page is.
CREATE TABLE synced_home (
    block_id     uuid PRIMARY KEY,
    page_id      uuid NOT NULL,
    workspace_id uuid NOT NULL REFERENCES workspace(id) ON DELETE CASCADE,
    created_at   timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX synced_home_page_idx ON synced_home(page_id);
