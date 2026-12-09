-- Admins: members who manage the workspace with its owner (people, groups,
-- permissions, backups, the audit log). Only the owner makes or unmakes them.
ALTER TYPE member_role ADD VALUE IF NOT EXISTS 'admin' AFTER 'owner';
