-- PortWatch Lab database schema, from the live server on 2026-12-09 (23 tables). No data.
-- A new, empty Lab database: node -e "new (require('node:sqlite').DatabaseSync)('/srv/lab/data/lab.db').exec(require('fs').readFileSync('lab-schema.sql','utf8'))"
CREATE TABLE banned_words (word TEXT PRIMARY KEY, warn INTEGER NOT NULL DEFAULT 1,
    by TEXT, at INTEGER NOT NULL);
CREATE TABLE bans (user_id TEXT PRIMARY KEY, reason TEXT, by TEXT, at INTEGER NOT NULL);
CREATE TABLE builds (id TEXT PRIMARY KEY, name TEXT NOT NULL, repo TEXT, effort_id TEXT, exe_name TEXT, status TEXT NOT NULL DEFAULT 'nominated' CHECK (status IN ('nominated', 'testing', 'held', 'rejected', 'retired')), nominated_by TEXT, reason TEXT, created_at INTEGER NOT NULL, testing_at INTEGER, source TEXT);
CREATE TABLE endorsements (build_id TEXT NOT NULL REFERENCES builds(id), user_id TEXT NOT NULL REFERENCES users(id), at INTEGER NOT NULL, PRIMARY KEY (build_id, user_id));
CREATE TABLE evidence_used (message_id TEXT PRIMARY KEY, report_key TEXT NOT NULL);
CREATE TABLE flags (build_id TEXT NOT NULL, user_id TEXT NOT NULL,
    reason TEXT NOT NULL, note TEXT, at INTEGER NOT NULL, PRIMARY KEY (build_id, user_id));
CREATE TABLE grants (user_id TEXT PRIMARY KEY, level INTEGER NOT NULL,
    reason TEXT, at INTEGER NOT NULL);
CREATE TABLE log_prints (print TEXT PRIMARY KEY, report_key TEXT NOT NULL, at INTEGER NOT NULL);
CREATE TABLE mod_also (mod_id TEXT NOT NULL, category TEXT NOT NULL, PRIMARY KEY (mod_id, category));
CREATE TABLE mod_claims (mod_id TEXT NOT NULL, build_id TEXT NOT NULL, at INTEGER NOT NULL, PRIMARY KEY (mod_id, build_id));
CREATE TABLE mod_devs (mod_id TEXT NOT NULL, user_id TEXT NOT NULL, name TEXT, avatar TEXT,
      color INTEGER, comment TEXT, comment_at INTEGER, at INTEGER NOT NULL, PRIMARY KEY (mod_id, user_id));
CREATE TABLE mod_endorsements (mod_id TEXT NOT NULL, user_id TEXT NOT NULL, at INTEGER NOT NULL, PRIMARY KEY (mod_id, user_id));
CREATE TABLE mod_flags (mod_id TEXT NOT NULL, user_id TEXT NOT NULL, reason TEXT NOT NULL,
      note TEXT, at INTEGER NOT NULL, PRIMARY KEY (mod_id, user_id));
CREATE TABLE mod_likes (mod_id TEXT NOT NULL, user_id TEXT NOT NULL, at INTEGER NOT NULL, PRIMARY KEY (mod_id, user_id));
CREATE TABLE mod_points (mod_id TEXT NOT NULL, user_id TEXT NOT NULL, build_id TEXT NOT NULL,
      points INTEGER NOT NULL, at INTEGER NOT NULL, PRIMARY KEY (mod_id, user_id, build_id));
CREATE TABLE mod_works (mod_id TEXT NOT NULL, user_id TEXT NOT NULL, build_id TEXT NOT NULL,
      works INTEGER NOT NULL, at INTEGER NOT NULL, PRIMARY KEY (mod_id, user_id, build_id));
CREATE TABLE mods (id TEXT PRIMARY KEY, name TEXT NOT NULL, repo TEXT NOT NULL,
      category TEXT NOT NULL, licence TEXT, status TEXT NOT NULL DEFAULT 'nominated', nominated_by TEXT, reason TEXT,
      created_at INTEGER NOT NULL, listed_at INTEGER);
CREATE TABLE rate (key TEXT PRIMARY KEY, n INTEGER NOT NULL, reset_at INTEGER NOT NULL);
CREATE TABLE reports (id INTEGER PRIMARY KEY AUTOINCREMENT, user_id TEXT NOT NULL REFERENCES users(id), build_id TEXT NOT NULL REFERENCES builds(id), rig_id INTEGER NOT NULL REFERENCES rigs(id), rt TEXT NOT NULL DEFAULT 'off' CHECK (rt IN ('on', 'off')), version TEXT, at INTEGER NOT NULL, data TEXT NOT NULL, evidence INTEGER NOT NULL DEFAULT 0, points INTEGER NOT NULL DEFAULT 0, bonus INTEGER NOT NULL DEFAULT 0, flagged INTEGER NOT NULL DEFAULT 0, first_at INTEGER, UNIQUE (user_id, build_id, rig_id, rt));
CREATE TABLE rigs (id INTEGER PRIMARY KEY AUTOINCREMENT, user_id TEXT NOT NULL REFERENCES users(id), label TEXT NOT NULL, gpu TEXT NOT NULL, gpu_vram REAL NOT NULL, cpu TEXT NOT NULL, ram REAL NOT NULL, os TEXT, created_at INTEGER NOT NULL, UNIQUE (user_id, label));
CREATE TABLE role_queue (user_id TEXT PRIMARY KEY, level INTEGER NOT NULL, at INTEGER NOT NULL);
CREATE TABLE users (id TEXT PRIMARY KEY, name TEXT NOT NULL, joined_at INTEGER, first_seen INTEGER NOT NULL, points INTEGER NOT NULL DEFAULT 0, level INTEGER NOT NULL DEFAULT 0, reliability REAL NOT NULL DEFAULT 1, untrusted INTEGER NOT NULL DEFAULT 0, staff INTEGER NOT NULL DEFAULT 0, updated_at INTEGER NOT NULL);
CREATE TABLE warnings (id INTEGER PRIMARY KEY AUTOINCREMENT,
    user_id TEXT NOT NULL, reason TEXT NOT NULL, by TEXT, at INTEGER NOT NULL);
CREATE INDEX log_prints_report ON log_prints (report_key);
CREATE UNIQUE INDEX mods_repo ON mods (lower(repo));
CREATE INDEX reports_build ON reports (build_id, at);
CREATE INDEX reports_user ON reports (user_id);
