-- Webhooks: a workspace's owner has its events sent to a URL.
CREATE TABLE webhook (
    id           uuid PRIMARY KEY,
    workspace_id uuid NOT NULL REFERENCES workspace(id) ON DELETE CASCADE,
    url          text NOT NULL,
    -- Signs each request (HMAC-SHA256). Kept to sign; shown once.
    secret       text NOT NULL,
    -- Event names or prefixes ("member", "content.changed"); empty: every event.
    events       text[] NOT NULL DEFAULT '{}',
    active       boolean NOT NULL DEFAULT true,
    -- Deliveries given up on in a row; at 20 the webhook turns itself off.
    failures     int NOT NULL DEFAULT 0,
    created_by   uuid REFERENCES app_user(id) ON DELETE SET NULL,
    created_at   timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX webhook_ws_idx ON webhook(workspace_id);

CREATE TABLE webhook_delivery (
    id          uuid PRIMARY KEY,
    webhook_id  uuid NOT NULL REFERENCES webhook(id) ON DELETE CASCADE,
    event       text NOT NULL,
    payload     text NOT NULL,
    attempts    int NOT NULL DEFAULT 0,
    -- When to try (again); a worker sending it moves this ahead while it does.
    next_at     timestamptz NOT NULL DEFAULT now(),
    -- Delivered, or given up on.
    done_at     timestamptz,
    delivered   boolean NOT NULL DEFAULT false,
    status      int,
    error       text,
    created_at  timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX webhook_delivery_due_idx ON webhook_delivery(next_at) WHERE done_at IS NULL;
CREATE INDEX webhook_delivery_hook_idx ON webhook_delivery(webhook_id, created_at DESC);
