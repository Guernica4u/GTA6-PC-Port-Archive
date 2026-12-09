// The PortWatch Lab API on the Hetzner VPS (since 2026-12-09, when Cloudflare blocked the site).
//
// It runs the Cloudflare Pages Functions in functions/api/ unchanged, under Node 22:
//   env.LAB_DB          SQLite through node:sqlite, shaped like Cloudflare D1 (server/d1-sqlite.mjs)
//   caches.default      a small in-memory cache (the Functions use it for lists, stats and samples)
//   env.ASSETS          the built site folder, for /data/tracker.json and /data/community.json
//   ctx.waitUntil       runs the promise in the background
// nginx proxies /api/* here. The VPS's update timer copies this commit's server/, functions/ and assets/js/
// to /srv/portwatch/lab-current and restarts the service when they change.
//
// Settings come from the environment (systemd EnvironmentFile /etc/portwatch-lab.env, readable by root only),
// under the same names as on Cloudflare (see the top of functions/api/lab/[[path]].js), plus:
//   LAB_DB_PATH   the SQLite file (default /srv/lab/data/lab.db)
//   SITE_ROOT     the built site (default /srv/portwatch/current)
//   PORT          default 8787, on 127.0.0.1 only
import http from 'node:http';
import path from 'node:path';
import { readFile } from 'node:fs/promises';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { openD1 } from './d1-sqlite.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const lab = await import(pathToFileURL(path.join(here, '..', 'functions', 'api', 'lab', '[[path]].js')).href);
const live = await import(pathToFileURL(path.join(here, '..', 'functions', 'api', 'live.js')).href);

const PORT = Number(process.env.PORT) || 8787;
const SITE_ROOT = path.resolve(process.env.SITE_ROOT || '/srv/portwatch/current');
const MAX_BODY = 1 << 20; // the Lab's forms are small JSON
const db = openD1(process.env.LAB_DB_PATH || '/srv/lab/data/lab.db');

// ---------- caches.default ----------
// Keeps what the Functions put for as long as its Cache-Control max-age says, up to 2,000 entries.
const store = new Map();
const keyOf = (k) => (typeof k === 'string' ? k : k.url);
globalThis.caches = {
  default: {
    async match(key) {
      const k = keyOf(key);
      const e = store.get(k);
      if (!e) return undefined;
      if (e.until < Date.now()) { store.delete(k); return undefined; }
      return new Response(e.body, { status: e.status, headers: e.headers });
    },
    async put(key, res) {
      const cc = res.headers.get('Cache-Control') || '';
      const m = cc.match(/s-maxage=(\d+)/i) || cc.match(/max-age=(\d+)/i);
      if (!m || /no-store|private/i.test(cc) || !Number(m[1])) return;
      const body = Buffer.from(await res.arrayBuffer());
      if (store.size >= 2000) store.delete(store.keys().next().value);
      store.set(keyOf(key), { status: res.status, headers: [...res.headers], body, until: Date.now() + Number(m[1]) * 1000 });
    },
    async delete(key) { return store.delete(keyOf(key)); },
  },
};

// ---------- env.ASSETS ----------
const TYPES = { '.json': 'application/json; charset=utf-8', '.html': 'text/html; charset=utf-8', '.js': 'text/javascript; charset=utf-8', '.css': 'text/css; charset=utf-8', '.xml': 'application/xml' };
const ASSETS = {
  async fetch(input) {
    const url = new URL(typeof input === 'string' ? input : input.url);
    let p;
    try { p = decodeURIComponent(url.pathname); } catch { return new Response('Bad path', { status: 400 }); }
    if (p.endsWith('/')) p += 'index.html';
    const file = path.join(SITE_ROOT, path.normalize(p));
    if (!file.startsWith(SITE_ROOT + path.sep)) return new Response('Not found', { status: 404 });
    try {
      return new Response(await readFile(file), { headers: { 'Content-Type': TYPES[path.extname(file)] || 'application/octet-stream' } });
    } catch {
      return new Response('Not found', { status: 404 });
    }
  },
};

const env = { ...process.env, LAB_DB: db, ASSETS };
const notFound = () => new Response(JSON.stringify({ error: 'Not found' }), { status: 404, headers: { 'Content-Type': 'application/json; charset=utf-8', 'Cache-Control': 'no-store' } });

async function send(res, response, head) {
  const h = {};
  response.headers.forEach((v, k) => { if (k !== 'set-cookie') h[k] = v; });
  const cookies = response.headers.getSetCookie();
  if (cookies.length) h['set-cookie'] = cookies;
  const body = response.body ? Buffer.from(await response.arrayBuffer()) : null;
  if (body) h['content-length'] = body.length;
  res.writeHead(response.status, h);
  res.end(head ? undefined : body);
}

const server = http.createServer(async (req, res) => {
  try {
    const url = new URL(req.url, 'https://portwatch-vi.xyz');
    const headers = new Headers();
    for (const [k, v] of Object.entries(req.headers)) {
      if (Array.isArray(v)) v.forEach((x) => headers.append(k, x));
      else if (v != null) headers.set(k, v);
    }
    headers.set('CF-Connecting-IP', req.headers['x-real-ip'] || req.socket.remoteAddress || '');

    let body;
    if (req.method !== 'GET' && req.method !== 'HEAD') {
      const chunks = [];
      let size = 0;
      for await (const c of req) {
        size += c.length;
        if (size > MAX_BODY) { await send(res, new Response('{"error":"That is too big."}', { status: 413, headers: { 'Content-Type': 'application/json' } })); return; }
        chunks.push(c);
      }
      body = Buffer.concat(chunks);
    }

    const context = {
      request: new Request(url, { method: req.method, headers, body }),
      env,
      params: {},
      data: {},
      waitUntil: (p) => { Promise.resolve(p).catch((err) => console.error('background task failed:', err?.message || err)); },
      passThroughOnException() {},
      next: async () => notFound(),
    };

    let response;
    if (url.pathname === '/api/live') {
      response = req.method === 'GET' || req.method === 'HEAD' ? await live.onRequestGet(context) : notFound();
    } else if (url.pathname === '/api/lab' || url.pathname.startsWith('/api/lab/')) {
      context.params.path = url.pathname.slice('/api/lab/'.length).split('/').filter(Boolean).map((s) => { try { return decodeURIComponent(s); } catch { return s; } });
      response = await lab.onRequest(context);
    } else {
      response = notFound();
    }
    await send(res, response, req.method === 'HEAD');
  } catch (err) {
    console.error('request failed:', req.method, req.url, err?.stack || err);
    if (!res.headersSent) res.writeHead(500, { 'Content-Type': 'application/json; charset=utf-8', 'Cache-Control': 'no-store' });
    res.end('{"error":"Something went wrong on our side."}');
  }
});

server.keepAliveTimeout = 65_000; // longer than nginx's upstream keepalive
server.headersTimeout = 10_000;
server.requestTimeout = 30_000;
server.listen(PORT, '127.0.0.1', 4096, () => console.log(`PortWatch Lab API on 127.0.0.1:${PORT}, database ${process.env.LAB_DB_PATH || '/srv/lab/data/lab.db'}`));

function stop() {
  server.close();
  try { db.close(); } catch { /* already closed */ }
  process.exit(0);
}
process.on('SIGTERM', stop);
process.on('SIGINT', stop);
