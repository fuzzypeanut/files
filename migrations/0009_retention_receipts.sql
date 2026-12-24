-- Start the replay window for pre-upgrade receipts at migration time.
ALTER TABLE retention_request ADD COLUMN created_at timestamptz NOT NULL DEFAULT now();
CREATE INDEX retention_request_expiry ON retention_request (created_at);
