-- One row per installation that opted in. No IP address, no hostname, no email.
CREATE TABLE IF NOT EXISTS installs (
  install_id TEXT PRIMARY KEY,
  first_seen INTEGER NOT NULL,
  last_seen  INTEGER NOT NULL,
  version    TEXT NOT NULL,
  os         TEXT NOT NULL,
  pings      INTEGER NOT NULL DEFAULT 1
);

CREATE INDEX IF NOT EXISTS idx_installs_last_seen ON installs (last_seen);
