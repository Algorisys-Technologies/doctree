-- A restricted page may also need its readers to be able to open the
-- restricted page above it (Confluence's rule). Off by default: only a page's
-- own list counts (as before).
ALTER TABLE page_scope ADD COLUMN inherit boolean NOT NULL DEFAULT false;

-- What `usr` may do through `scope`'s own list (or its groups'): NULL,
-- view, comment or edit. Owners and admins are handled by `scope_level`.
CREATE FUNCTION scope_own_level(scope uuid, usr uuid) RETURNS access_level
LANGUAGE sql STABLE AS $$
    SELECT max(sa.level) FROM scope_access sa
    LEFT JOIN group_member gm ON gm.group_id = sa.group_id
    JOIN page_scope ps ON ps.page_id = sa.scope_id
    JOIN workspace_member m ON m.workspace_id = ps.workspace_id AND m.user_id = usr AND m.role <> 'guest'
    WHERE sa.scope_id = scope AND (sa.user_id = usr OR gm.user_id = usr)
$$;

-- What `usr` may do with docs of `scope`: NULL (nothing), view, comment or
-- edit. Outside any scope: edit (private pages and guests are checked apart).
-- Owners and admins: edit. Others: the page's own list; where it inherits,
-- also the restricted page above it (and so on up while those inherit), and
-- the lowest of those levels.
CREATE OR REPLACE FUNCTION scope_level(scope uuid, usr uuid) RETURNS access_level
LANGUAGE sql STABLE AS $$
    SELECT CASE
        WHEN scope IS NULL THEN 'edit'::access_level
        WHEN EXISTS (
            SELECT 1 FROM page_scope ps
            JOIN workspace_member m ON m.workspace_id = ps.workspace_id AND m.user_id = usr
            WHERE ps.page_id = scope AND m.role IN ('owner', 'admin')
        ) THEN 'edit'::access_level
        ELSE (
            WITH RECURSIVE chain (page_id, inherit, parent_folder, depth) AS (
                SELECT page_id, inherit, parent_folder, 0 FROM page_scope WHERE page_id = scope
                UNION ALL
                SELECT p.page_id, p.inherit, p.parent_folder, c.depth + 1
                FROM chain c JOIN page_scope p ON p.folder_oid = c.parent_folder
                WHERE c.inherit AND c.depth < 64
            ),
            levels AS (SELECT scope_own_level(page_id, usr) AS level FROM chain)
            SELECT CASE WHEN bool_or(level IS NULL) THEN NULL ELSE min(level) END FROM levels
        )
    END
$$;
