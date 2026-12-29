-- One row per install reported by the installer scripts.
-- The IP and the hostname are what the owner asked for: "who downloaded it and
-- from which machine". /stats never exposes them; /downloads needs the token.
DROP TABLE IF EXISTS installs;
DROP TABLE IF EXISTS downloads;

CREATE TABLE IF NOT EXISTS downloads (
  id       INTEGER PRIMARY KEY AUTOINCREMENT,
  ts       INTEGER NOT NULL,
  app      TEXT NOT NULL,
  version  TEXT NOT NULL,
  os       TEXT NOT NULL,
  asset    TEXT NOT NULL DEFAULT '',
  arch     TEXT NOT NULL DEFAULT '',
  hostname TEXT NOT NULL DEFAULT '',
  username TEXT NOT NULL DEFAULT '',
  ip       TEXT NOT NULL DEFAULT '',
  country  TEXT NOT NULL DEFAULT '',
  city     TEXT NOT NULL DEFAULT '',
  asn      INTEGER NOT NULL DEFAULT 0,
  org      TEXT NOT NULL DEFAULT '',
  kind     TEXT NOT NULL DEFAULT '',
  reasons  TEXT NOT NULL DEFAULT ''
);

CREATE INDEX IF NOT EXISTS idx_downloads_app_ts ON downloads (app, ts);
