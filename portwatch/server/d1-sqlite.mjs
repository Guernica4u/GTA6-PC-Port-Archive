// A Cloudflare D1 lookalike over node:sqlite, for server/lab-server.mjs: prepare(sql).bind(...).first/all/run/raw,
// batch([...]) in one transaction, and exec(sql). Everything runs synchronously, so no two requests interleave.
//
// Like D1, whole numbers are bound as INTEGER (node:sqlite would bind every JS number as REAL, which turns
// 5 into '5.0' in a TEXT column), booleans as 1/0 and undefined as NULL.
import { DatabaseSync } from 'node:sqlite';

const RETURNS_ROWS = /^\s*(SELECT|WITH|PRAGMA|EXPLAIN|VALUES)\b|\bRETURNING\b/i;
const value = (v) => {
  if (v === undefined) return null;
  if (typeof v === 'boolean') return v ? 1n : 0n;
  if (typeof v === 'number' && Number.isInteger(v) && Number.isSafeInteger(v)) return BigInt(v);
  return v;
};
const plain = (row) => (row ? { ...row } : row);

export function openD1(file) {
  const db = new DatabaseSync(file);
  db.exec('PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA foreign_keys = ON; PRAGMA busy_timeout = 5000; PRAGMA temp_store = MEMORY; PRAGMA cache_size = -32000;');
  const prepared = new Map();
  const prep = (sql) => {
    let st = prepared.get(sql);
    if (!st) { st = db.prepare(sql); prepared.set(sql, st); }
    return st;
  };
  const meta = (t, extra = {}) => ({ duration: performance.now() - t, changes: 0, last_row_id: 0, rows_read: 0, rows_written: 0, changed_db: false, ...extra });

  // One statement, synchronously, shaped like D1's result of .all().
  function runAll(sql, args) {
    const t = performance.now();
    const st = prep(sql);
    const a = args.map(value);
    if (RETURNS_ROWS.test(sql)) {
      const results = st.all(...a).map(plain);
      const changes = /^\s*(SELECT|PRAGMA|EXPLAIN|VALUES)\b/i.test(sql) ? 0 : Number(prep('SELECT changes() AS n').get().n);
      return { success: true, results, meta: meta(t, { rows_read: results.length, changes, changed_db: changes > 0 }) };
    }
    const r = st.run(...a);
    const changes = Number(r.changes);
    return { success: true, results: [], meta: meta(t, { changes, last_row_id: Number(r.lastInsertRowid), rows_written: changes, changed_db: changes > 0 }) };
  }

  class Statement {
    constructor(sql, args = []) { this.sql = sql; this.args = args; }
    bind(...args) { return new Statement(this.sql, args); }
    async first(column) {
      if (!RETURNS_ROWS.test(this.sql)) { runAll(this.sql, this.args); return null; }
      const row = prep(this.sql).get(...this.args.map(value));
      if (!row) return null;
      if (column === undefined) return plain(row);
      if (!(column in row)) throw new Error(`D1_COLUMN_NOTFOUND: Column not found (${column})`);
      return row[column];
    }
    async all() { return runAll(this.sql, this.args); }
    async run() { return runAll(this.sql, this.args); }
    async raw(options = {}) {
      const rows = runAll(this.sql, this.args).results;
      const out = rows.map((r) => Object.values(r));
      if (options.columnNames) out.unshift(rows.length ? Object.keys(rows[0]) : []);
      return out;
    }
  }

  return {
    prepare: (sql) => new Statement(sql),
    async batch(statements) {
      db.exec('BEGIN');
      try {
        const out = statements.map((s) => runAll(s.sql, s.args));
        db.exec('COMMIT');
        return out;
      } catch (err) {
        try { db.exec('ROLLBACK'); } catch { /* already rolled back */ }
        throw err;
      }
    },
    async exec(sql) {
      const t = performance.now();
      db.exec(sql);
      return { count: sql.split(';').filter((s) => s.trim()).length, duration: performance.now() - t };
    },
    close: () => db.close(),
  };
}
