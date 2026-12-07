-- The plain text of each page, for full-text search. Kept by the compactor.
CREATE TABLE collab_text (
    oid          uuid PRIMARY KEY REFERENCES collab(oid) ON DELETE CASCADE,
    workspace_id uuid NOT NULL REFERENCES workspace(id) ON DELETE CASCADE,
    body         text NOT NULL,
    -- 'simple': no stemming, so every language is matched the same way.
    tsv          tsvector GENERATED ALWAYS AS (to_tsvector('simple', body)) STORED,
    updated_at   timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX collab_text_tsv_idx ON collab_text USING gin (tsv);
CREATE INDEX collab_text_workspace_idx ON collab_text (workspace_id);
