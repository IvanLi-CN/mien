-- 一次性查看器令牌（PRD-FR-035）。
--
-- 只存 SHA-256：库被读走也不能重放。`used_at` 由消费时的单条 UPDATE 写入，
-- 并发下只有一个调用能拿到受害行。
CREATE TABLE viewer_tickets (
  ticket_hash TEXT PRIMARY KEY,
  profile_id TEXT NOT NULL,
  expires_at TEXT NOT NULL,
  used_at TEXT,
  created_at TEXT NOT NULL
);

CREATE INDEX idx_viewer_tickets_expiry ON viewer_tickets(expires_at);
