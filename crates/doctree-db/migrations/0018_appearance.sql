-- Light, dark, or as the system is: the person's choice, on every device.
ALTER TABLE app_user ADD COLUMN appearance text NOT NULL DEFAULT 'system'
    CHECK (appearance IN ('system', 'light', 'dark'));
