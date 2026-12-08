-- Links between pages: a page's mentions of other pages, read out of its doc
-- by the indexer along with its text. One row per (page, page it links to).
CREATE TABLE page_link (
    from_oid     uuid NOT NULL REFERENCES collab (oid) ON DELETE CASCADE,
    workspace_id uuid NOT NULL REFERENCES workspace (id) ON DELETE CASCADE,
    to_page      uuid NOT NULL,
    PRIMARY KEY (from_oid, to_page)
);
CREATE INDEX page_link_to ON page_link (workspace_id, to_page);

-- Read every page again so the links of existing pages are found.
UPDATE collab_text SET updated_at = '-infinity';
