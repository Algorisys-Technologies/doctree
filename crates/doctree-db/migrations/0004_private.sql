-- Private docs: a member's own pages (their private folder, and the pages and
-- database rows in it). Only the owner may open them. NULL: the workspace's.
ALTER TABLE collab ADD COLUMN owner_id uuid REFERENCES app_user(id) ON DELETE CASCADE;
CREATE INDEX collab_owner_idx ON collab(owner_id) WHERE owner_id IS NOT NULL;
