-- Pages published to the web: anyone with the link may read them.
CREATE TABLE published_page (
    oid          uuid PRIMARY KEY REFERENCES collab(oid) ON DELETE CASCADE,
    workspace_id uuid NOT NULL REFERENCES workspace(id) ON DELETE CASCADE,
    slug         text NOT NULL UNIQUE,
    published_by uuid NOT NULL REFERENCES app_user(id) ON DELETE CASCADE,
    published_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX published_page_workspace_idx ON published_page (workspace_id);
