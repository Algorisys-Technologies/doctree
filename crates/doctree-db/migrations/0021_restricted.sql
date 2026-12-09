-- Restricted pages: a page (a space, or any page) whose subtree only the
-- people and groups on its list may open. The subtree lives in a folder doc of
-- its own, so nobody else learns its pages' names; each of its docs carries
-- the restricted page's id in `collab.scope_id`. Owners and admins may open
-- every restricted page; a page's list alone says who else may (not its
-- parents' lists).
CREATE TYPE access_level AS ENUM ('view', 'comment', 'edit');

CREATE TABLE page_scope (
    page_id      uuid PRIMARY KEY,         -- the restricted page, the root of its subtree
    workspace_id uuid NOT NULL REFERENCES workspace(id) ON DELETE CASCADE,
    folder_oid   uuid NOT NULL UNIQUE,     -- its folder doc
    parent_folder uuid NOT NULL,           -- the folder doc it was taken from (the workspace's, or another restricted page's)
    parent_id    uuid,                     -- the page it shows under; NULL: the top of that folder
    position     double precision NOT NULL DEFAULT 0, -- order among that page's children
    created_by   uuid REFERENCES app_user(id) ON DELETE SET NULL,
    created_at   timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX page_scope_ws_idx ON page_scope (workspace_id);

CREATE TABLE scope_access (
    scope_id uuid NOT NULL REFERENCES page_scope(page_id) ON DELETE CASCADE,
    user_id  uuid REFERENCES app_user(id) ON DELETE CASCADE,
    group_id uuid REFERENCES user_group(id) ON DELETE CASCADE,
    level    access_level NOT NULL,
    CHECK ((user_id IS NULL) <> (group_id IS NULL))
);
CREATE UNIQUE INDEX scope_access_user_idx ON scope_access (scope_id, user_id) WHERE user_id IS NOT NULL;
CREATE UNIQUE INDEX scope_access_group_idx ON scope_access (scope_id, group_id) WHERE group_id IS NOT NULL;

-- A scope is not dropped while docs are in it: unrestricting moves them out first.
ALTER TABLE collab ADD COLUMN scope_id uuid REFERENCES page_scope(page_id);
CREATE INDEX collab_scope_idx ON collab (scope_id) WHERE scope_id IS NOT NULL;

-- What `usr` may do with docs of `scope`: NULL (nothing), view, comment or
-- edit. Outside any scope: edit (private pages and guests are checked apart).
CREATE FUNCTION scope_level(scope uuid, usr uuid) RETURNS access_level
LANGUAGE sql STABLE AS $$
    SELECT CASE
        WHEN scope IS NULL THEN 'edit'::access_level
        WHEN EXISTS (
            SELECT 1 FROM page_scope ps
            JOIN workspace_member m ON m.workspace_id = ps.workspace_id AND m.user_id = usr
            WHERE ps.page_id = scope AND m.role IN ('owner', 'admin')
        ) THEN 'edit'::access_level
        ELSE (
            SELECT max(sa.level) FROM scope_access sa
            LEFT JOIN group_member gm ON gm.group_id = sa.group_id
            JOIN page_scope ps ON ps.page_id = sa.scope_id
            JOIN workspace_member m ON m.workspace_id = ps.workspace_id AND m.user_id = usr AND m.role <> 'guest'
            WHERE sa.scope_id = scope AND (sa.user_id = usr OR gm.user_id = usr)
        )
    END
$$;
