-- When a member's quota was last reserved. The worker corrects a reservation that nothing has claimed since.
ALTER TABLE usage ADD COLUMN reserved_at timestamptz NOT NULL DEFAULT clock_timestamp();
