-- PortWatch Lab database (Cloudflare D1, bound to the Pages project as LAB_DB).
-- Run once in the Cloudflare dashboard: Workers & Pages → D1 → portwatch-lab → Console, paste, Execute.
-- Safe to re-run. Kept off Supabase on purpose: that free-plan database is already at its limits.

CREATE TABLE IF NOT EXISTS users (
  id TEXT PRIMARY KEY,                 -- Fluxer user id
  name TEXT NOT NULL,
  joined_at INTEGER,                   -- when they joined the PortWatch Lab server (ms), from the guild member
  first_seen INTEGER NOT NULL,
  points INTEGER NOT NULL DEFAULT 0,
  level INTEGER NOT NULL DEFAULT 0,    -- lab-engine.js LEVELS
  reliability REAL NOT NULL DEFAULT 1, -- written back by the aggregation run
  untrusted INTEGER NOT NULL DEFAULT 0,-- set by staff: their reports count 0, silently
  staff INTEGER NOT NULL DEFAULT 0,    -- set by the owner: Trusted Tester at least, reports count fully from day one
  updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS rigs (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  user_id TEXT NOT NULL REFERENCES users(id),
  label TEXT NOT NULL,
  gpu TEXT NOT NULL, gpu_vram REAL NOT NULL, cpu TEXT NOT NULL, ram REAL NOT NULL, os TEXT,
  created_at INTEGER NOT NULL,
  UNIQUE (user_id, label)
);

CREATE TABLE IF NOT EXISTS builds (
  id TEXT PRIMARY KEY,                 -- slug; the same as the effort id in tracker.json when there is one
  name TEXT NOT NULL,
  repo TEXT,                           -- owner/name on GitHub, never a download link
  source TEXT,                         -- where to get a build with no public repo, as text (the API adds it to older tables)
  effort_id TEXT,
  exe_name TEXT,                       -- the game process name a frame-time log should show
  status TEXT NOT NULL DEFAULT 'nominated' CHECK (status IN ('nominated', 'testing', 'held', 'rejected', 'retired')),
  nominated_by TEXT,
  reason TEXT,
  created_at INTEGER NOT NULL,
  testing_at INTEGER
);

CREATE TABLE IF NOT EXISTS endorsements (
  build_id TEXT NOT NULL REFERENCES builds(id),
  user_id TEXT NOT NULL REFERENCES users(id),
  at INTEGER NOT NULL,
  PRIMARY KEY (build_id, user_id)
);

CREATE TABLE IF NOT EXISTS reports (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  user_id TEXT NOT NULL REFERENCES users(id),
  build_id TEXT NOT NULL REFERENCES builds(id),
  rig_id INTEGER NOT NULL REFERENCES rigs(id),
  rt TEXT NOT NULL DEFAULT 'off' CHECK (rt IN ('on', 'off')), -- ray tracing: on and off are separate modes
  version TEXT,                        -- commit or release the tester ran
  at INTEGER NOT NULL,                  -- latest send
  first_at INTEGER,                    -- first send, kept on resends; the daily limit counts this (the API adds it to older tables)
  data TEXT NOT NULL,                 -- the report as JSON, with a copy of the rig at the time
  evidence INTEGER NOT NULL DEFAULT 0, -- 0 none, 1 screenshot checked by the API, 2 frame-time log, 3 checked by staff
  points INTEGER NOT NULL DEFAULT 0,
  bonus INTEGER NOT NULL DEFAULT 0,    -- accuracy bonus, paid once by the aggregation run until 2026-12-01 (no longer paid)
  flagged INTEGER NOT NULL DEFAULT 0,  -- unused since 2026-12-01 (reports no longer lose points for standing out);
                                       -- the scoring run's first write-back lifts any still set, points and all
  UNIQUE (user_id, build_id, rig_id, rt) -- a new report from the same PC and RT mode replaces the old one
);
CREATE INDEX IF NOT EXISTS reports_build ON reports (build_id, at);
CREATE INDEX IF NOT EXISTS reports_user ON reports (user_id);

-- Trusted Testers' flags on a build (fake, copy, lure, not-gta, dead). The API also creates this table on
-- first use, since it came after the first schema run. 2 points put a build not on PortWatch on hold.
CREATE TABLE IF NOT EXISTS flags (build_id TEXT NOT NULL, user_id TEXT NOT NULL,
  reason TEXT NOT NULL, note TEXT, at INTEGER NOT NULL, PRIMARY KEY (build_id, user_id));

-- Levels staff granted by hand (!grant): the tester keeps at least this level whatever their stats say.
-- Also created by the API on first use.
CREATE TABLE IF NOT EXISTS grants (user_id TEXT PRIMARY KEY, level INTEGER NOT NULL, reason TEXT, at INTEGER NOT NULL);

-- The bot's warnings (automod or !warn). Every third in 30 days mutes. Also created by the API on first use.
CREATE TABLE IF NOT EXISTS warnings (id INTEGER PRIMARY KEY AUTOINCREMENT, user_id TEXT NOT NULL, reason TEXT NOT NULL, by TEXT, at INTEGER NOT NULL);

-- The Lab's ban list (!labban, and bans on the Fluxer server passed on by the bot): no forms at all, no
-- sign-in, and they're marked untrusted. Also created by the API on first use.
CREATE TABLE IF NOT EXISTS bans (user_id TEXT PRIMARY KEY, reason TEXT, by TEXT, at INTEGER NOT NULL);

-- Words and phrases the bot removes from the server (!banword warns, !censor only removes; !unbanword). A * at the
-- start or end also catches the word inside longer ones. Since 2026-12-02; the API also creates this table on first use.
CREATE TABLE IF NOT EXISTS banned_words (word TEXT PRIMARY KEY, warn INTEGER NOT NULL DEFAULT 1, by TEXT, at INTEGER NOT NULL);

-- Role changes waiting to be sent to Fluxer (its API allows about 2 a second).
CREATE TABLE IF NOT EXISTS role_queue (user_id TEXT PRIMARY KEY, level INTEGER NOT NULL, at INTEGER NOT NULL);

-- Flood limits: key = what + who, n = count in the current window.
CREATE TABLE IF NOT EXISTS rate (key TEXT PRIMARY KEY, n INTEGER NOT NULL, reset_at INTEGER NOT NULL);

-- Screenshots already used as evidence, so one screenshot can't back two reports.
CREATE TABLE IF NOT EXISTS evidence_used (message_id TEXT PRIMARY KEY, report_key TEXT NOT NULL);

-- Fingerprints of frame-time logs (framePrints in lab-hardware.js), so one recording backs one report: not a
-- second build, PC or RT mode, and not another account's. report_key = user|build|rig|rt. Since 2026-12-01; the
-- API also creates this table on first use.
CREATE TABLE IF NOT EXISTS log_prints (print TEXT PRIMARY KEY, report_key TEXT NOT NULL, at INTEGER NOT NULL);
CREATE INDEX IF NOT EXISTS log_prints_report ON log_prints (report_key);
