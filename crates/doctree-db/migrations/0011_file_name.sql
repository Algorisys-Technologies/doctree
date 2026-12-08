-- Files other than images keep the name they were uploaded with.
ALTER TABLE file_object ADD COLUMN name text NOT NULL DEFAULT '';
