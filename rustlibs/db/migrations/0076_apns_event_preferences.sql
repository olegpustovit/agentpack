ALTER TABLE push_subscriptions ADD COLUMN event_mask INTEGER NOT NULL DEFAULT 3 CHECK (event_mask BETWEEN 0 AND 3);
