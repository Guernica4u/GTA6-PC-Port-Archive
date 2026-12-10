// PortWatch Lab API, a Cloudflare Pages Function: every /api/lab/* request lands here.
// pages.yml's `wrangler pages deploy` compiles ./functions with the site, like functions/api/live.js.
//
// Fluxer has no slash commands, buttons or forms for bots yet (docs.fluxer.com, checked 2026-11-29), so
// testers fill in a proper form on portwatch-vi.xyz/lab/ instead, after "Log in with Fluxer" (OAuth2 with
// PKCE, scope identify). The bot only links here. Everything is stored in Cloudflare D1 (binding LAB_DB),
// not in the site's Supabase, which is already at its free-plan limits.
//
// Settings (Cloudflare dashboard → the Pages project → Settings → Variables and secrets):
//   FLUXER_CLIENT_ID, FLUXER_CLIENT_SECRET   the Fluxer application (redirect URI https://portwatch-vi.xyz/api/lab/callback)
//   FLUXER_BOT_TOKEN                         the same application's bot, in the server with Manage Roles
//   FLUXER_GUILD_ID                          the PortWatch Lab server
//   LAB_ROLES                                JSON from fluxer/setup-server.ps1: {"tester":"…","trusted":"…","veteran":"…","lead":"…"}
//   LAB_EVIDENCE_CHANNEL                     the #evidence channel id
//   LAB_SESSION_SECRET                       any long random string
//   LAB_ADMIN_TOKEN                          another long random string, shared with the bot and the GitHub Action
//   optional: FLUXER_API (default https://fluxer.com/api/v1), FLUXER_AUTHORIZE_URL, LAB_INVITE_URL,
//             LAB_WEBHOOK_NOMINATIONS, LAB_WEBHOOK_TESTING, LAB_WEBHOOK_STAFF (webhook URLs for those channels)
import { checkReport, reportPoints, evidencePoints, testerPoints, modeTesters, levelFor, nextLevelGap, evidenceSizeOk, osFamily, LEVELS, POINTS, MOD_ANSWER_POINTS, MOD_ANSWERS_PAID, SETTINGS_RULE, LADDER, PICTURE_STEPS, FEATURES } from '../../../assets/js/lab-engine.js';
import { findGpu, findCpu, frameStats, framePrints, LOG_RULE } from '../../../assets/js/lab-hardware.js';
import { MOD_CATEGORY_KEYS, MOD_FLAG_REASONS, modCategory } from '../../../assets/js/mods-shared.js';

const DAY = 864e5;
const ENDORSEMENTS_NEEDED = 5; // Trusted Testers count 1, Veterans and Lab Leads 2
// report: new reports in 24 hours, counted from the reports table in submitReport by first send (a resend that
// replaces a report, such as an update to a newer version, doesn't add one, then or later). reportTry: every press of Send, a looser cap against hammering. Until 2026-11-30 the
// 20 counted every attempt, and tester kc01 was stopped after 4 saved reports.
const LIMITS = { report: [20, DAY], reportTry: [60, DAY], nominate: [3, DAY], endorse: [30, DAY], rig: [10, DAY], flag: [10, DAY],
  modNominate: [3, DAY], modLike: [120, DAY], modWorks: [60, DAY], modComment: [20, DAY],
  modSubmit: [3, DAY], modEdit: [20, DAY], modRelease: [10, DAY], modClaim: [5, DAY] };

// ---------- small helpers ----------

const json = (body, status = 200, headers = {}) => new Response(JSON.stringify(body), {
  status, headers: { 'Content-Type': 'application/json; charset=utf-8', 'Cache-Control': 'no-store', ...headers },
});
const fail = (status, error, extra = {}) => json({ error, ...extra }, status);
const enc = new TextEncoder();
const b64u = (buf) => btoa(String.fromCharCode(...new Uint8Array(buf))).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
const b64uText = (s) => b64u(enc.encode(s));
const unb64uText = (s) => new TextDecoder().decode(Uint8Array.from(atob(s.replace(/-/g, '+').replace(/_/g, '/')), (c) => c.charCodeAt(0)));
const randomToken = (n = 32) => b64u(crypto.getRandomValues(new Uint8Array(n)));

async function hmac(secret, text) {
  const key = await crypto.subtle.importKey('raw', enc.encode(secret), { name: 'HMAC', hash: 'SHA-256' }, false, ['sign']);
  return b64u(await crypto.subtle.sign('HMAC', key, enc.encode(text)));
}
function sameText(a, b) {
  if (typeof a !== 'string' || typeof b !== 'string' || a.length !== b.length) return false;
  let d = 0;
  for (let i = 0; i < a.length; i++) d |= a.charCodeAt(i) ^ b.charCodeAt(i);
  return d === 0;
}
async function seal(env, obj) { const body = b64uText(JSON.stringify(obj)); return `${body}.${await hmac(env.LAB_SESSION_SECRET, body)}`; }
async function unseal(env, token) {
  if (!token || !env.LAB_SESSION_SECRET) return null;
  const [body, sig] = token.split('.');
  if (!body || !sig || !sameText(sig, await hmac(env.LAB_SESSION_SECRET, body))) return null;
  try { const v = JSON.parse(unb64uText(body)); return v.exp > Date.now() ? v : null; } catch { return null; }
}
const cookie = (req, name) => (req.headers.get('Cookie') || '').split(/;\s*/).map((c) => c.split('=')).find(([k]) => k === name)?.slice(1).join('=') || null;
const setCookie = (name, value, maxAge) => `${name}=${value}; Path=/; Max-Age=${maxAge}; HttpOnly; Secure; SameSite=Lax`;
// Readable by the pages, so signed-out visitors don't call /me at all (assets/js/lab-session.js). Never trusted here.
const hintCookie = (on) => `pwlab_in=${on ? 1 : ''}; Path=/; Max-Age=${on ? 30 * 86400 : 0}; Secure; SameSite=Lax`;

const api = (env) => (env.FLUXER_API || 'https://fluxer.com/api/v1').replace(/\/$/, '');
async function fluxer(env, path, init = {}) {
  const res = await fetch(`${api(env)}${path}`, {
    ...init,
    headers: { Authorization: `Bot ${env.FLUXER_BOT_TOKEN}`, 'Content-Type': 'application/json', 'User-Agent': 'PortWatchLab (portwatch-vi.xyz, 1.0)', ...(init.headers || {}) },
    signal: init.signal || AbortSignal.timeout(8000),
  });
  if (res.status === 204) return { ok: true, status: 204, body: null };
  let body = null;
  try { body = await res.json(); } catch { /* empty */ }
  return { ok: res.ok, status: res.status, body };
}
async function webhook(url, content) {
  if (!url) return;
  try { await fetch(url, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ content: content.slice(0, 1900), allowed_mentions: { parse: [] } }), signal: AbortSignal.timeout(5000) }); } catch { /* the post is a courtesy */ }
}

async function limited(env, what, who) {
  const [max, windowMs] = LIMITS[what];
  const key = `${what}:${who}`;
  const now = Date.now();
  const row = await env.LAB_DB.prepare('SELECT n, reset_at FROM rate WHERE key = ?').bind(key).first();
  if (!row || row.reset_at < now) { await env.LAB_DB.prepare('INSERT OR REPLACE INTO rate (key, n, reset_at) VALUES (?, 1, ?)').bind(key, now + windowMs).run(); return false; }
  if (row.n >= max) return true;
  await env.LAB_DB.prepare('UPDATE rate SET n = n + 1 WHERE key = ?').bind(key).run();
  return false;
}

// For forms that can fail their checks: peek at the limit up front without counting, then count with limited()
// just before the write, so a rejected try (a bad URL, a short summary) doesn't use up the day. Until 2026-12-10
// mod-submit counted every click, and a developer who hadn't submitted anything was told "3 per day".
async function atLimit(env, what, who) {
  const row = await env.LAB_DB.prepare('SELECT n, reset_at FROM rate WHERE key = ?').bind(`${what}:${who}`).first();
  return Boolean(row && row.reset_at >= Date.now() && row.n >= LIMITS[what][0]);
}

// Writes from a page must come from the Lab itself, as JSON: that stops other sites posting with the tester's cookie.
function badOrigin(req, env) {
  const want = env.LAB_ORIGIN || new URL(req.url).origin;
  return req.headers.get('Origin') !== want || !(req.headers.get('Content-Type') || '').includes('application/json');
}
const isAdmin = (req, env) => Boolean(env.LAB_ADMIN_TOKEN) && sameText(req.headers.get('Authorization') || '', `Bearer ${env.LAB_ADMIN_TOKEN}`);

// ---------- users, stats and roles ----------

// Levels no longer need reliability (2026-12-01, see LEVELS in lab-engine.js); this divisor is kept for the
// dashboard's Lab tab (admin/stats), which shows reliability next to it. From 2026-11-30 to then:
// Levels judged reliability against the typical active tester (owner's call, 2026-11-30). The scoring run's
// reliability is about 1 ÷ a tester's mean squared distance from everyone else, and real reports spread more than
// the model assumes (fidelity is a judgement call; fps depends on more than the card), so the typical regular sat
// at 0.42: 62% of testers with 3+ reports failed Trusted Tester's 0.6 and lost the role on the next hourly run.
// For levels, reliability is divided by the median of non-untrusted testers with 3+ reports in the last 30 days,
// so 1.0 is a typical tester and 0.6 means clearly less accurate than most. The scores keep the raw value.
// Flagged reports count towards the 3: the scoring run flags the reports that don't hold up, so leaving them out
// dropped the least accurate testers from the group and lifted the median to 0.74 (first version, cc53986).
// The divisor stays between 0.2 and 1 (never stricter than the raw scale), and is 1 until 10 testers qualify.
const REL_REF_TTL = 10 * 60e3;
let relRef = { at: 0, value: 1 };
async function reliabilityReference(env) {
  if (Date.now() - relRef.at < REL_REF_TTL) return relRef.value;
  const rows = await env.LAB_DB.prepare(`SELECT u.reliability AS r FROM users u
      JOIN (SELECT user_id FROM reports WHERE at > ? GROUP BY user_id HAVING COUNT(*) >= 3) a ON a.user_id = u.id
    WHERE u.untrusted = 0 ORDER BY u.reliability`).bind(Date.now() - 30 * DAY).all();
  const rs = (rows.results || []).map((x) => Number(x.r)).filter(Number.isFinite);
  const median = rs.length >= 10 ? rs[Math.floor(rs.length / 2)] : 1;
  relRef = { at: Date.now(), value: Math.min(1, Math.max(0.2, median)) };
  return relRef.value;
}

async function statsFor(env, user) {
  const r = await env.LAB_DB.prepare(`SELECT COUNT(*) AS reports, COUNT(DISTINCT build_id) AS builds, SUM(CASE WHEN evidence >= 1 THEN 1 ELSE 0 END) AS evidence
    FROM reports WHERE user_id = ? AND flagged = 0`).bind(user.id).first();
  const rigs = await env.LAB_DB.prepare('SELECT COUNT(*) AS n FROM rigs WHERE user_id = ?').bind(user.id).first();
  return {
    specs: (rigs?.n || 0) > 0, builds: r?.builds || 0, reports: r?.reports || 0, evidence: r?.evidence || 0,
    days: user.joined_at ? (Date.now() - user.joined_at) / DAY : 0, points: user.points || 0,
  };
}

// Recomputes a tester's level; when it changes, queues the Fluxer role change and tries it straight away.
async function relevel(env, userId, ctx) {
  const user = await env.LAB_DB.prepare('SELECT * FROM users WHERE id = ?').bind(userId).first();
  if (!user) return null;
  const stats = await statsFor(env, user);
  // Levels come from the stats alone since reliability left them (2026-12-01). Before, reliability couldn't take
  // a level away (owner, same day) but had to be met to go up.
  const earned = levelFor(stats).level;
  // Floors that the stats can't take away: staff are Trusted Testers at least, and a level staff granted by
  // hand (!grant, or the 2026-11-30 restore for testers who had Trusted before it needed evidence) stays.
  await ensureGrants(env);
  const granted = (await env.LAB_DB.prepare('SELECT level FROM grants WHERE user_id = ?').bind(userId).first())?.level || 0;
  const level = user.untrusted ? Math.min(1, earned) : Math.max(earned, user.staff ? 2 : 0, granted);
  if (level !== user.level) {
    await env.LAB_DB.batch([
      env.LAB_DB.prepare('UPDATE users SET level = ?, updated_at = ? WHERE id = ?').bind(level, Date.now(), userId),
      env.LAB_DB.prepare('INSERT OR REPLACE INTO role_queue (user_id, level, at) VALUES (?, ?, ?)').bind(userId, level, Date.now()),
    ]);
    if (ctx) ctx.waitUntil(syncRoles(env, 4));
  }
  return { level, stats };
}

// Sends queued role changes to Fluxer: a tester holds every level role up to their own, so channel
// permissions only ever name the lowest level that may use a channel.
async function syncRoles(env, max = 8) {
  let roles;
  try { roles = JSON.parse(env.LAB_ROLES || '{}'); } catch { return { done: 0, error: 'LAB_ROLES is not valid JSON' }; }
  const queue = await env.LAB_DB.prepare('SELECT user_id, level FROM role_queue ORDER BY at LIMIT ?').bind(max).all();
  let done = 0;
  for (const { user_id: uid, level } of queue.results || []) {
    let ok = true;
    for (const L of LEVELS.slice(1)) {
      const roleId = roles[L.key];
      if (!roleId) continue;
      const res = await fluxer(env, `/guilds/${env.FLUXER_GUILD_ID}/members/${uid}/roles/${roleId}`, { method: L.level <= level ? 'PUT' : 'DELETE' });
      if (res.status === 429) return { done, waiting: true };
      if (!res.ok && res.status !== 404) ok = false;
    }
    if (ok) { await env.LAB_DB.prepare('DELETE FROM role_queue WHERE user_id = ? AND level = ?').bind(uid, level).run(); done++; }
  }
  return { done };
}

// ---------- who may send anything (owner, 2026-11-30: "make sure banned users can't submit anything") ----------
// Sessions last 30 days and used to be checked against the Fluxer server only at sign-in, so someone banned
// afterwards could keep sending. Now every form (PC, report, nomination, endorsement, flag) checks two things:
// the Lab's own ban list (the owner's !labban, and Fluxer bans the bot passes on), and that they're still a
// member of the server.
let bansReady = null;
function ensureBans(env) {
  bansReady ||= env.LAB_DB.prepare('CREATE TABLE IF NOT EXISTS bans (user_id TEXT PRIMARY KEY, reason TEXT, by TEXT, at INTEGER NOT NULL)')
    .run().catch((e) => { bansReady = null; throw e; });
  return bansReady;
}
// The ban's reason ('' if none was given), or null when they aren't banned.
async function banReason(env, uid) {
  await ensureBans(env);
  const b = await env.LAB_DB.prepare('SELECT reason FROM bans WHERE user_id = ?').bind(uid).first();
  return b ? b.reason || '' : null;
}
// Still in the Fluxer server? Asked at most every 10 minutes per user and isolate. Fluxer answers 404 for
// someone who left, was kicked or was banned. When Fluxer doesn't answer (it was slow on and off on
// 2026-11-30), the last answer stands, or they're let through: they were a member when they signed in.
const MEMBER_TTL = 10 * 60e3;
const memberMemo = new Map();
async function stillMember(env, uid) {
  const hit = memberMemo.get(uid);
  if (hit && Date.now() - hit.at < MEMBER_TTL) return hit.ok;
  let ok = null;
  try {
    const m = await fluxer(env, `/guilds/${env.FLUXER_GUILD_ID}/members/${uid}`, { signal: AbortSignal.timeout(3000) });
    if (m.ok) ok = true;
    else if (m.status === 404) ok = false;
  } catch { /* no answer */ }
  if (ok === null) return hit ? hit.ok : true;
  if (memberMemo.size > 5000) memberMemo.clear();
  memberMemo.set(uid, { ok, at: Date.now() });
  return ok;
}

async function currentUser(req, env) {
  const s = await unseal(env, cookie(req, 'pwlab'));
  if (!s) return null;
  return env.LAB_DB.prepare('SELECT * FROM users WHERE id = ?').bind(s.u).first();
}

// ---------- routes ----------

async function login(req, env) {
  const url = new URL(req.url);
  const state = randomToken(16), verifier = randomToken(48);
  const challenge = b64u(await crypto.subtle.digest('SHA-256', enc.encode(verifier)));
  // Back to the Lab, or to the mods catalogue when the sign-in started there (2026-12-08).
  const wanted = url.searchParams.get('next') || '/lab/';
  const next = /^\/(lab|mods)\/(?!\/)/.test(wanted) ? wanted : '/lab/';
  const auth = new URL(env.FLUXER_AUTHORIZE_URL || `${api(env)}/oauth2/authorize`);
  Object.entries({ response_type: 'code', client_id: env.FLUXER_CLIENT_ID, redirect_uri: `${url.origin}/api/lab/callback`, scope: 'identify', state, code_challenge: challenge, code_challenge_method: 'S256' })
    .forEach(([k, v]) => auth.searchParams.set(k, v));
  return new Response(null, { status: 302, headers: { Location: auth.toString(), 'Set-Cookie': setCookie('pwlab_oauth', await seal(env, { state, verifier, next, exp: Date.now() + 10 * 60e3 }), 600) } });
}

async function callback(req, env) {
  const url = new URL(req.url);
  const saved = await unseal(env, cookie(req, 'pwlab_oauth'));
  const back = (msg) => new Response(null, { status: 302, headers: { Location: `/lab/#error=${encodeURIComponent(msg)}`, 'Set-Cookie': setCookie('pwlab_oauth', '', 0) } });
  if (!saved || !sameText(url.searchParams.get('state') || '', saved.state)) return back('Your sign-in expired. Try again.');
  const tok = await fetch(`${api(env)}/oauth2/token`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/x-www-form-urlencoded' },
    body: new URLSearchParams({ grant_type: 'authorization_code', code: url.searchParams.get('code') || '', redirect_uri: `${url.origin}/api/lab/callback`, code_verifier: saved.verifier, client_id: env.FLUXER_CLIENT_ID, client_secret: env.FLUXER_CLIENT_SECRET }),
  }).then((r) => (r.ok ? r.json() : null)).catch(() => null);
  if (!tok?.access_token) return back('Fluxer did not accept the sign-in. Try again.');
  const me = await fetch(`${api(env)}/oauth2/userinfo`, { headers: { Authorization: `Bearer ${tok.access_token}` } }).then((r) => (r.ok ? r.json() : null)).catch(() => null);
  const uid = String(me?.id || me?.sub || '');
  if (!/^\d{5,30}$/.test(uid)) return back('Could not read your Fluxer account.');
  // Only members of the Lab server can test. Their join date sets how much their first reports count.
  const member = await fluxer(env, `/guilds/${env.FLUXER_GUILD_ID}/members/${uid}`);
  if (!member.ok) return back(`Join the PortWatch Lab server on Fluxer first${env.LAB_INVITE_URL ? `: ${env.LAB_INVITE_URL}` : ''}.`);
  if ((await banReason(env, uid)) !== null) return back('You\'re banned from the PortWatch Lab.');
  const joined = Date.parse(member.body?.joined_at) || Date.now();
  const name = String(me.global_name || me.username || me.preferred_username || 'Tester').slice(0, 40);
  const now = Date.now();
  await env.LAB_DB.prepare(`INSERT INTO users (id, name, joined_at, first_seen, updated_at) VALUES (?, ?, ?, ?, ?)
    ON CONFLICT(id) DO UPDATE SET name = excluded.name, joined_at = MIN(COALESCE(users.joined_at, excluded.joined_at), excluded.joined_at), updated_at = excluded.updated_at`).bind(uid, name, joined, now, now).run();
  const session = await seal(env, { u: uid, exp: now + 30 * DAY });
  const headers = new Headers({ Location: saved.next || '/lab/' });
  headers.append('Set-Cookie', setCookie('pwlab', session, 30 * 86400));
  headers.append('Set-Cookie', hintCookie(true));
  headers.append('Set-Cookie', setCookie('pwlab_oauth', '', 0));
  return new Response(null, { status: 302, headers });
}

async function me(req, env) {
  const user = await currentUser(req, env);
  if (!user) return json({ signedIn: false }, 200, cookie(req, 'pwlab_in') ? { 'Set-Cookie': hintCookie(false) } : {});
  const rigs = await env.LAB_DB.prepare('SELECT id, label, gpu, gpu_vram, cpu, ram, os FROM rigs WHERE user_id = ? ORDER BY id').bind(user.id).all();
  const reports = await env.LAB_DB.prepare(`SELECT r.id, r.build_id, b.name AS build_name, r.at, r.evidence, r.points, r.bonus FROM reports r JOIN builds b ON b.id = r.build_id
    WHERE r.user_id = ? ORDER BY r.at DESC LIMIT 50`).bind(user.id).all();
  const stats = await statsFor(env, user);
  // What they've endorsed and flagged, so the builds list shows "Take back" and "Flagged" on those.
  await Promise.all([ensureFlags(env), ensureMods(env)]);
  const [endorsed, flagged, modEndorsed, modLiked, modWorks, modFlagged, modDev, tested, myMods, myClaims] = await env.LAB_DB.batch([
    env.LAB_DB.prepare('SELECT build_id FROM endorsements WHERE user_id = ?').bind(user.id),
    env.LAB_DB.prepare('SELECT build_id FROM flags WHERE user_id = ?').bind(user.id),
    // The mods catalogue's own marks (mods/): endorsed, liked, "worked on this port" answers, flagged.
    env.LAB_DB.prepare('SELECT mod_id FROM mod_endorsements WHERE user_id = ?').bind(user.id),
    env.LAB_DB.prepare('SELECT mod_id FROM mod_likes WHERE user_id = ?').bind(user.id),
    env.LAB_DB.prepare('SELECT mod_id, build_id, works FROM mod_works WHERE user_id = ?').bind(user.id),
    env.LAB_DB.prepare('SELECT mod_id FROM mod_flags WHERE user_id = ?').bind(user.id),
    env.LAB_DB.prepare('SELECT mod_id, comment FROM mod_devs WHERE user_id = ?').bind(user.id),
    // Every build they've reported on (reports above stops at 50), so the builds list can grey those out.
    env.LAB_DB.prepare('SELECT DISTINCT build_id FROM reports WHERE user_id = ?').bind(user.id),
    // Mods owned by this user in mod_devs (submitted or claimed — never legacy nominators).
    env.LAB_DB.prepare(`SELECT m.id, m.name, m.repo, m.category, m.licence, m.status, m.created_at, m.listed_at,
        mt.summary, mt.body, mt.repo_url, mt.forge, mt.icon_url, mt.banner_url, mt.gallery_json, mt.review_note, mt.updated_at
      FROM mods m LEFT JOIN mod_meta mt ON mt.mod_id = m.id
      WHERE EXISTS (SELECT 1 FROM mod_devs d WHERE d.mod_id = m.id AND d.user_id = ?)
      ORDER BY m.created_at DESC LIMIT 100`).bind(user.id),
    env.LAB_DB.prepare('SELECT id, mod_id, status, token, note, created_at FROM mod_owner_claims WHERE user_id = ? ORDER BY created_at DESC LIMIT 50').bind(user.id),
  ]);
  const ids = (r) => (r.results || []).map((x) => x.mod_id);
  return json({
    signedIn: true,
    banned: await banReason(env, user.id), // null, or the reason ('' if none): the page says they can't send
    endorsed: (endorsed.results || []).map((r) => r.build_id), flagged: (flagged.results || []).map((r) => r.build_id),
    tested: (tested.results || []).map((r) => r.build_id),
    mods: { endorsed: ids(modEndorsed), liked: ids(modLiked), flagged: ids(modFlagged),
      works: (modWorks.results || []).map((w) => ({ mod: w.mod_id, build: w.build_id, works: Boolean(w.works) })),
      dev: (modDev.results || []).map((d) => ({ mod: d.mod_id, comment: d.comment || '' })),
      mine: (myMods.results || []).map((m) => ({
        id: m.id, name: m.name, repo: m.repo, repoUrl: m.repo_url || `https://github.com/${m.repo}`, forge: m.forge || 'github',
        category: m.category, licence: m.licence || '', status: m.status, summary: m.summary || '', body: m.body || '',
        iconUrl: m.icon_url || '', bannerUrl: m.banner_url || '', gallery: (() => { try { return JSON.parse(m.gallery_json || '[]'); } catch { return []; } })(), reviewNote: m.review_note || '',
        createdAt: m.created_at, listedAt: m.listed_at, updatedAt: m.updated_at || m.created_at,
      })),
      claims: (myClaims.results || []).map((c) => ({ id: c.id, mod: c.mod_id, status: c.status, token: c.token || '', note: c.note || '', createdAt: c.created_at })) },
    user: { id: user.id, name: user.name, points: user.points, level: LEVELS[user.level], joinedAt: user.joined_at },
    next: nextLevelGap(stats, user.level), stats,
    rigs: rigs.results || [], reports: reports.results || [], rule: SETTINGS_RULE,
  }, 200, { 'Set-Cookie': hintCookie(true) });
}

async function saveRig(req, env, user, ctx) {
  const b = await req.json().catch(() => ({}));
  if (b.delete) {
    const used = await env.LAB_DB.prepare('SELECT COUNT(*) AS n FROM reports WHERE rig_id = ?').bind(b.delete).first();
    if (used?.n) return fail(400, 'This PC has reports, so it stays. Add a new one instead.');
    await env.LAB_DB.prepare('DELETE FROM rigs WHERE id = ? AND user_id = ?').bind(b.delete, user.id).run();
    return json({ ok: true });
  }
  const gpu = findGpu(b.gpu), cpu = findCpu(b.cpu);
  if (!gpu) return fail(400, 'Pick your graphics card from the list.');
  if (!cpu) return fail(400, 'Pick your processor from the list.');
  const ram = Number(b.ram);
  if (![8, 12, 16, 24, 32, 48, 64, 96, 128].includes(ram)) return fail(400, 'Pick how much RAM your PC has.');
  const label = String(b.label || 'My PC').trim().slice(0, 30) || 'My PC';
  const count = await env.LAB_DB.prepare('SELECT COUNT(*) AS n FROM rigs WHERE user_id = ?').bind(user.id).first();
  const existing = await env.LAB_DB.prepare('SELECT id FROM rigs WHERE user_id = ? AND label = ?').bind(user.id, label).first();
  if (!existing && (count?.n || 0) >= 3) return fail(400, 'You can add up to 3 PCs.');
  if (await limited(env, 'rig', user.id)) return fail(429, 'Too many changes today. Try again tomorrow.');
  // A PC that already has reports keeps its specs: changing them would rewrite old reports. Add a new one instead.
  if (existing) {
    const used = await env.LAB_DB.prepare('SELECT COUNT(*) AS n FROM reports WHERE rig_id = ?').bind(existing.id).first();
    if (used?.n) return fail(400, 'This PC already has reports, so its specs are locked. Add it again under a new name if you upgraded.');
  }
  await env.LAB_DB.prepare(`INSERT INTO rigs (user_id, label, gpu, gpu_vram, cpu, ram, os, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?)
    ON CONFLICT(user_id, label) DO UPDATE SET gpu = excluded.gpu, gpu_vram = excluded.gpu_vram, cpu = excluded.cpu, ram = excluded.ram, os = excluded.os`)
    .bind(user.id, label, gpu.name, gpu.vram, cpu.name, ram, ['Windows 11', 'Windows 10', 'Linux'].includes(b.os) ? b.os : 'Other', Date.now()).run();
  // With ctx, a level change (saving a first PC makes a Tester) sends the Fluxer role straight away
  // instead of waiting for the bot's or the scoring run's pass over the queue.
  return json({ ok: true, level: (await relevel(env, user.id, ctx))?.level });
}

// Where testers get a build that has no public repository (2026-11-30: Whiplash's builds are torrents in
// the team's own Fluxer server). Free text set by the admin "build" action; the column is added on first use.
let sourceReady = null;
function ensureSource(env) {
  sourceReady ||= env.LAB_DB.prepare('ALTER TABLE builds ADD COLUMN source TEXT').run()
    .catch((e) => { if (!/duplicate column/i.test(String(e?.message || e))) { sourceReady = null; throw e; } });
  return sourceReady;
}

// ---------- the public lists, kept at the edge ----------
// /builds and /mods are read by every visitor, and each read used to go to the database. On 2026-12-08 a flood of
// ~100 requests a second on /mods overloaded it and about half the Lab's calls failed. Now each Cloudflare location
// keeps a copy for a minute. The copy is held for an hour, so if the database fails the last one is still served.
// A change made through the API drops the copies at that location (dropLists), so whoever made it sees it at once.
const LIST_TTL = 60e3;
const listKey = (req, path) => new Request(new URL(`/api/lab/_list/${path}`, req.url).toString());
async function cachedList(req, env, ctx, path, make) {
  const cache = globalThis.caches?.default;
  const key = listKey(req, path);
  const reply = (body, source) => new Response(body, { headers: { 'Content-Type': 'application/json; charset=utf-8', 'Cache-Control': 'public, max-age=60', 'X-Lab-Cache': source } });
  let old = null;
  try { old = (cache && await cache.match(key)) || null; } catch { /* a cache problem must not stop the answer */ }
  const at = Date.now();
  if (old && at - Number(old.headers.get('X-Lab-At')) < LIST_TTL) return reply(old.body, 'cache');
  let body;
  try { body = await (await make(req, env)).text(); } catch (err) {
    if (old) return reply(old.body, 'old');
    throw err;
  }
  if (cache) ctx.waitUntil(cache.put(key, new Response(body, { headers: { 'Content-Type': 'application/json; charset=utf-8', 'Cache-Control': 'public, max-age=3600', 'X-Lab-At': String(at) } })).catch(() => {}));
  return reply(body, 'fresh');
}
async function dropLists(req, res) {
  const cache = globalThis.caches?.default;
  if (cache && res.ok) await Promise.all(['builds', 'mods'].map((p) => cache.delete(listKey(req, p)))).catch(() => {});
  return res;
}

// endorse_points is what opens a build (endorse()): Veterans and up count 2, untrusted testers nothing. The Lab
// page fills one square per point; endorsements is the plain head count.
async function builds(req, env) {
  await ensureSource(env);
  const rows = await env.LAB_DB.prepare(`SELECT b.id, b.name, b.repo, b.source, b.effort_id, b.status, b.created_at, b.testing_at,
      (SELECT COUNT(*) FROM endorsements e WHERE e.build_id = b.id) AS endorsements,
      (SELECT COALESCE(SUM(CASE WHEN u.level >= 3 THEN 2 ELSE 1 END), 0) FROM endorsements e JOIN users u ON u.id = e.user_id WHERE e.build_id = b.id AND u.untrusted = 0) AS endorse_points,
      (SELECT COUNT(DISTINCT r.user_id) FROM reports r WHERE r.build_id = b.id) AS testers
    FROM builds b WHERE b.status IN ('nominated', 'testing', 'held', 'retired') ORDER BY b.status = 'testing' DESC, b.created_at DESC LIMIT 200`).all();
  return json({ builds: rows.results || [], endorsementsNeeded: ENDORSEMENTS_NEEDED }, 200, { 'Cache-Control': 'public, max-age=60' });
}

// Checks a screenshot posted in #evidence: the tester's own message, with a 4K image (3840×2160, the
// output of the 1440p-upscaled-to-4K rule), posted
// while the build was being tested, and not used for another report.
async function checkScreenshot(env, link, user, build, key) {
  const ids = String(link || '').match(/(\d{5,30})\/(\d{5,30})\/?(?:[?#].*)?$/);
  if (!ids) return { ok: false, why: 'That doesn\'t look like a link to a Fluxer message. In #evidence, use "Copy message link".' };
  const [, channelId, messageId] = ids;
  if (channelId !== env.LAB_EVIDENCE_CHANNEL) return { ok: false, why: 'The screenshot must be posted in #evidence.' };
  const used = await env.LAB_DB.prepare('SELECT report_key FROM evidence_used WHERE message_id = ?').bind(messageId).first();
  if (used && used.report_key !== key) return { ok: false, why: 'That screenshot already backs another report.' };
  const msg = await fluxer(env, `/channels/${channelId}/messages/${messageId}`);
  if (!msg.ok) return { ok: false, why: 'Could not find that message. Is it still in #evidence?' };
  if (String(msg.body?.author?.id) !== user.id) return { ok: false, why: 'That screenshot was posted by someone else.' };
  const img = (msg.body?.attachments || []).find((a) => /^image\//.test(a.content_type || '') || /\.(png|jpe?g|webp)$/i.test(a.filename || ''));
  if (!img) return { ok: false, why: 'That message has no screenshot attached.' };
  const size = img.width && img.height ? `${img.width}x${img.height}` : null;
  if (img.width && img.height && !evidenceSizeOk(img.width, img.height)) return { ok: false, size, why: `The screenshot is ${img.width}×${img.height}, so the game wasn't outputting 4K (that's usually your screen's size). On a 1440p or 1080p screen, turn on DSR (NVIDIA) or VSR (AMD), set Windows itself to 3840×2160 (Settings → System → Display), and take the screenshot with Win+PrtScn: see "No 4K screen?" at the top of the report form.` };
  const at = Date.parse(msg.body?.timestamp || '') || 0;
  if (build.testing_at && at && at < build.testing_at - DAY) return { ok: false, size, why: 'That screenshot is older than this build\'s testing round.' };
  return { ok: true, size, messageId };
}

// Frame-time logs are checked here, from their frames (owner's call, 2026-12-01, after a tester pointed out that
// the Lab paid for matching the public stats). The page sends each frame's time; this works the average, 1% low,
// length and generated-frame share out again (frameStats) and keeps fingerprints of the frames (framePrints, table
// log_prints), so one recording backs one report: not a second build, PC or RT mode, and not another account's.
// Until then the page sent its own summary and this took it on trust. Returns { log, times } for a log that
// counts, or { log: null, why } for one that doesn't (the report is still saved, with its typed numbers).
function readLog(raw, build) {
  if (!raw || typeof raw !== 'object') return { log: null };
  if (!Array.isArray(raw.times)) return { log: null, why: 'this page is from before logs were checked on our server, so the frames weren\'t sent. Reload the page (Ctrl+F5) and send the report again with the log.' };
  const kindsIn = typeof raw.kinds === 'string' ? raw.kinds : '';
  const times = [];
  let kinds = '';
  for (let i = 0; i < raw.times.length && times.length < LOG_RULE.maxFrames; i++) {
    const v = Number(raw.times[i]);
    if (Number.isFinite(v) && v > 0 && v < 5000) { times.push(Math.round(v * 100) / 100); kinds += /^[ag]$/.test(kindsIn[i] || '') ? kindsIn[i] : '?'; }
  }
  const st = frameStats(times, kinds);
  if (!st || st.frames < LOG_RULE.minFrames || st.seconds < LOG_RULE.minSeconds) {
    return { log: null, why: `it has ${(st?.frames || 0).toLocaleString('en')} frames over ${st?.seconds || 0} seconds, and a log needs ${LOG_RULE.minFrames} frames and ${LOG_RULE.minSeconds} seconds of play.` };
  }
  const app = String(raw.app || '').slice(0, 80);
  if (build.exe_name && !app.toLowerCase().includes(String(build.exe_name).toLowerCase())) {
    return { log: null, why: `it was recorded from "${app || 'an unnamed program'}", not from this build's game process (${build.exe_name}).` };
  }
  return { log: { ...st, app, checked: true }, times };
}
let printsReady = null;
function ensureLogPrints(env) {
  printsReady ||= env.LAB_DB.prepare('CREATE TABLE IF NOT EXISTS log_prints (print TEXT PRIMARY KEY, report_key TEXT NOT NULL, at INTEGER NOT NULL)').run()
    .then(() => env.LAB_DB.prepare('CREATE INDEX IF NOT EXISTS log_prints_report ON log_prints (report_key)').run())
    .catch((e) => { printsReady = null; throw e; });
  return printsReady;
}
// When a report was first sent (ms). `at` moves to the latest send, so without this a report updated to a newer
// version of the build counted against the daily limit again. Since 2026-12-07; the column is added on first use,
// and older rows (null) fall back to `at`.
let firstAtReady = null;
function ensureFirstAt(env) {
  firstAtReady ||= env.LAB_DB.prepare('ALTER TABLE reports ADD COLUMN first_at INTEGER').run()
    .catch((e) => { if (!/duplicate column/i.test(String(e?.message || e))) { firstAtReady = null; throw e; } });
  return firstAtReady;
}
// A report's key in log_prints: one per tester, build, PC and RT mode, like the reports table's own.
const logKey = (userId, buildId, rigId, rt) => `${userId}|${buildId}|${rigId}|${rt}`;

async function submitReport(req, env, user, ctx) {
  const b = await req.json().catch(() => null);
  if (!b) return fail(400, 'Could not read the report.');
  const build = await env.LAB_DB.prepare("SELECT * FROM builds WHERE id = ? AND status = 'testing'").bind(String(b.build || '')).first();
  if (!build) return fail(400, 'That build is not open for testing.');
  const rig = await env.LAB_DB.prepare('SELECT * FROM rigs WHERE id = ? AND user_id = ?').bind(Number(b.rig), user.id).first();
  if (!rig) return fail(400, 'Pick one of your PCs, or add your specs first.');
  if (await limited(env, 'reportTry', user.id)) return fail(429, `That's ${LIMITS.reportTry[0]} tries at sending a report in a day. Wait a while and try again.`);
  const n = (v) => (v === '' || v == null ? null : Number(v));
  const sentLog = readLog(b.log, build);
  const report = {
    user: user.id, build: build.id, at: Date.now(), buildCreatedAt: build.created_at, exeName: build.exe_name,
    // `os` since 2026-12-01, for the Windows / Linux labels (labSystems in lab-engine.js).
    rig: { gpu: rig.gpu, gpuVram: rig.gpu_vram, cpu: rig.cpu, ram: rig.ram, os: rig.os || null },
    native1440: b.native1440 === true, upscaler: b.upscaler || 'none', frameGen: b.frameGen || 'none', rt: b.rt === 'on' || b.rt === 'off' ? b.rt : null,
    reached: String(b.reached || ''), minutes: n(b.minutes), crashes: n(b.crashes),
    fps: { avg: n(b.fps?.avg), low: n(b.fps?.low), max: n(b.fps?.max) },
    vramUsed: n(b.vramUsed), vramOut: b.vramOut === true, ramUsed: n(b.ramUsed), ramOut: b.ramOut === true,
    picture: n(b.picture), features: Object.fromEntries(Object.entries(b.features || {}).filter(([, v]) => [0, 0.5, 1].includes(v)).slice(0, 20)),
    version: String(b.version || '').slice(0, 60), note: String(b.note || '').slice(0, 500),
    log: sentLog.log,
  };
  let check = checkReport(report);
  if (!check.ok) return fail(400, 'This report can\'t be accepted.', { issues: check.issues });
  // A recording that already backs another report (anyone's) doesn't count again: the report keeps its typed numbers.
  await ensureLogPrints(env);
  const key = logKey(user.id, build.id, rig.id, report.rt);
  let prints = [], logWhy = sentLog.why || null;
  if (report.log) {
    prints = await framePrints(sentLog.times);
    const other = prints.length && await env.LAB_DB.prepare(`SELECT report_key FROM log_prints WHERE print IN (${prints.map(() => '?').join(',')}) AND report_key != ? LIMIT 1`).bind(...prints, key).first();
    if (other) logWhy = 'that recording, or part of it, already backs another report. One log backs one report: record a new one for this build, PC and RT mode.';
    else if (!prints.length) logWhy = 'its frame times barely change, so it can\'t be told apart from a made-up log.';
    if (logWhy) { report.log = null; prints = []; check = checkReport(report); }
  }
  if (logWhy) report.logRefused = logWhy;
  // The daily limit counts new reports: the tester's reports first sent in the last 24 hours, leaving out the one
  // this send would replace (same build, PC and RT mode). Correcting a report or updating it to a newer version
  // never uses one up, then or later, since a resend keeps the report's first_at.
  await ensureFirstAt(env);
  const [maxReports, reportWindow] = LIMITS.report;
  const recent = await env.LAB_DB.prepare('SELECT COUNT(*) AS n FROM reports WHERE user_id = ? AND COALESCE(first_at, at) > ? AND NOT (build_id = ? AND rig_id = ? AND rt = ?)')
    .bind(user.id, Date.now() - reportWindow, build.id, rig.id, report.rt).first();
  if ((recent?.n || 0) >= maxReports) return fail(429, `That's ${maxReports} new reports in the last 24 hours. Come back tomorrow; you can still update or correct one you've sent.`);
  // Evidence: a frame-time log checked above and/or a screenshot in #evidence the API checks itself.
  let evidence = report.log ? 2 : 0, shot = null;
  const warnings = check.issues.filter((i) => !i.hard).map((i) => i.t);
  if (logWhy) warnings.push(`Frame-time log not counted: ${logWhy}`);
  if (b.screenshot) {
    shot = await checkScreenshot(env, b.screenshot, user, build, `${user.id}|${build.id}|${report.rt}`);
    if (shot.ok) evidence = Math.max(evidence, 1); else warnings.push(`Screenshot not counted: ${shot.why}`);
    // Kept with the report so staff can see why screenshots fail (testers said they "struggle to register").
    report.shot = { ok: shot.ok, why: shot.ok ? null : shot.why, size: shot.size || null };
  }
  // A plain report's points fall as the build's testers in this RT mode rise (testerPoints: 20 while it needs
  // testers, 5 at 100, never under 2), counted as the site counts them (community.json, from the last scoring
  // run), so the points shown on the build's card are what testers get. If that can't be read, the testers in
  // this mode on record. A report that replaces one keeps the plain points the first one earned: correcting a
  // report after the build got busy mustn't cost points, and re-sending never earned more.
  const old = await env.LAB_DB.prepare('SELECT id, points, bonus, at, evidence, flagged FROM reports WHERE user_id = ? AND build_id = ? AND rig_id = ? AND rt = ?').bind(user.id, build.id, rig.id, report.rt).first();
  let base;
  // A report flagged before 2026-12-01 may still have its points zeroed until the next scoring run gives them back: those take the curve.
  if (old && old.points > 0) base = Math.max(POINTS.floor, old.points - evidencePoints(old.evidence));
  else {
    const community = await env.ASSETS.fetch(new Request(new URL('/data/community.json', req.url))).then((r) => (r.ok ? r.json() : null)).catch(() => null);
    let testers;
    if (community?.builds) testers = modeTesters(community.builds[build.id], report.rt);
    else testers = (await env.LAB_DB.prepare('SELECT COUNT(DISTINCT user_id) AS n FROM reports WHERE build_id = ? AND rt = ?').bind(build.id, report.rt).first())?.n || 0;
    base = testerPoints(testers);
  }
  const points = reportPoints({ evidence, base });
  const stmts = [
    // first_at is set once; a resend keeps it (an older row without one gets its previous `at`).
    env.LAB_DB.prepare(`INSERT INTO reports (user_id, build_id, rig_id, rt, version, at, first_at, data, evidence, points) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
      ON CONFLICT(user_id, build_id, rig_id, rt) DO UPDATE SET first_at = COALESCE(reports.first_at, reports.at), version = excluded.version, at = excluded.at, data = excluded.data, evidence = excluded.evidence, points = excluded.points, bonus = 0, flagged = 0`)
      .bind(user.id, build.id, rig.id, report.rt, report.version, report.at, report.at, JSON.stringify(report), evidence, points),
    // A replaced report gives back its old points first, so resubmitting doesn't farm points (a flagged one's are
    // already off the total until the next scoring run gives them back). The new one starts unflagged.
    env.LAB_DB.prepare('UPDATE users SET points = points - ? + ?, updated_at = ? WHERE id = ?').bind(old && !old.flagged ? old.points + old.bonus : 0, points, Date.now(), user.id),
  ];
  if (shot?.ok) stmts.push(env.LAB_DB.prepare('INSERT OR REPLACE INTO evidence_used (message_id, report_key) VALUES (?, ?)').bind(shot.messageId, `${user.id}|${build.id}|${report.rt}`));
  // The report's fingerprints are replaced: a resend without the log frees the recording again.
  stmts.push(env.LAB_DB.prepare('DELETE FROM log_prints WHERE report_key = ?').bind(key));
  for (const p of prints) stmts.push(env.LAB_DB.prepare('INSERT OR IGNORE INTO log_prints (print, report_key, at) VALUES (?, ?, ?)').bind(p, key, report.at));
  await env.LAB_DB.batch(stmts);
  const lv = await relevel(env, user.id, ctx);
  return json({ ok: true, points, evidence, warnings, level: LEVELS[lv?.level ?? 0], replaced: Boolean(old) });
}

const slug = (s) => String(s).toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-|-$/g, '').slice(0, 40);

// Looks a repository up on GitHub: { full_name, private, archived, size }, null when there's no public one,
// or { down: true }. Without a token, API calls from Cloudflare share GitHub's 60-an-hour limit with every
// other site on the same addresses and are often refused (the first real nomination, 2026-11-30, hit this),
// so then the public page is asked instead: it answers 200 only for a public repository. GITHUB_TOKEN
// (optional, a fine-grained token with no permissions) gives the Lab its own limit.
async function githubRepo(env, repo) {
  const headers = { 'User-Agent': 'PortWatchLab', Accept: 'application/vnd.github+json', ...(env.GITHUB_TOKEN ? { Authorization: `Bearer ${env.GITHUB_TOKEN}` } : {}) };
  const res = await fetch(`https://api.github.com/repos/${repo}`, { headers, signal: AbortSignal.timeout(6000) }).catch(() => null);
  if (res?.ok) return res.json();
  if (res?.status === 404) return null;
  const page = await fetch(`https://github.com/${repo}`, { method: 'HEAD', headers: { 'User-Agent': 'PortWatchLab' }, signal: AbortSignal.timeout(6000) }).catch(() => null);
  if (page?.ok) return { full_name: decodeURIComponent(new URL(page.url).pathname).replace(/^\/|\/$/g, '') || repo, private: false, archived: false, size: null };
  if (page?.status === 404) return null;
  return { down: true };
}

async function nominate(req, env, user, ctx) {
  if (user.level < 2) return fail(403, 'Nominating needs the Trusted Tester level: test 3 builds and earn 50 points first (screenshots and logs earn extra).');
  const b = await req.json().catch(() => ({}));
  const repo = String(b.repo || '').trim().replace(/^https?:\/\/github\.com\//i, '').replace(/\.git$|\/$/g, '');
  if (!/^[A-Za-z0-9_.-]{1,39}\/[A-Za-z0-9_.-]{1,100}$/.test(repo)) return fail(400, 'Give the build\'s public GitHub repository, like owner/name. No download links.');
  const reason = String(b.reason || '').trim().slice(0, 500);
  if (reason.length < 20) return fail(400, 'Say in a sentence or two why it deserves testing.');
  const dupe = await env.LAB_DB.prepare('SELECT id, status FROM builds WHERE lower(repo) = lower(?)').bind(repo).first();
  if (dupe) return fail(400, `Already ${dupe.status === 'rejected' ? 'turned down' : 'on the list'} as "${dupe.id}".`);
  // PortWatch's own lists: tracked efforts go straight to testing; copies, spam and download lures are refused.
  let tracker = null;
  try { tracker = await env.ASSETS.fetch(new Request(new URL('/data/tracker.json', req.url))).then((r) => r.json()); } catch { /* checked again by the owner */ }
  const lower = repo.toLowerCase();
  const effort = tracker?.efforts?.find((e) => typeof e.repo === 'string' && e.repo.toLowerCase() === lower && !e.nuked);
  // The scout's automatic "off-topic" skip only means the README never names the game or the console, which
  // some real builds avoid on purpose (VIctory-xmem, VKtory, 2026-12-01), so it doesn't block a nomination.
  // Copies, thin repositories and everything ruled out by hand still do.
  const autoOffTopic = (i) => i.auto && /^off-topic/i.test(String(i.reason || ''));
  const banned = tracker && ((tracker.ignored || []).some((i) => String(i.repo).toLowerCase() === lower && !autoOffTopic(i))
    || (tracker.flagged || []).some((g) => (g.members || []).some((m) => String(m).toLowerCase() === lower)));
  if (banned) return fail(400, 'PortWatch has already ruled this repository out (a copy, spam or a download lure).');
  const gh = await githubRepo(env, repo);
  if (gh?.down) return fail(503, 'GitHub isn\'t answering the Lab right now. Try again in a few minutes.');
  if (!gh || gh.private) return fail(400, 'There\'s no public GitHub repository at that address.');
  if (gh.archived) return fail(400, 'That repository is archived.');
  if (gh.size != null && gh.size < 50) return fail(400, 'That repository has almost no code.');
  // The shown name is the repository's own name, not free text: the first day brought a joke build named
  // to offend (2026-11-30). Staff can rename a build with !open.
  const name = String(gh.full_name || repo).split('/')[1].slice(0, 40);
  const id = effort?.id || slug(name) || slug(repo);
  const now = Date.now();
  // Only nominations that went through count towards the day's limit, so a refused try costs nothing.
  const today = await env.LAB_DB.prepare('SELECT COUNT(*) AS n FROM builds WHERE nominated_by = ? AND created_at > ?').bind(user.id, now - LIMITS.nominate[1]).first();
  if ((today?.n || 0) >= LIMITS.nominate[0]) return fail(429, `That's ${LIMITS.nominate[0]} nominations today.`);
  await env.LAB_DB.prepare(`INSERT INTO builds (id, name, repo, effort_id, exe_name, status, nominated_by, reason, created_at, testing_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)`)
    .bind(id, effort?.name || name, gh.full_name, effort?.id || null, String(b.exeName || '').slice(0, 60) || null, effort ? 'testing' : 'nominated', user.id, reason, now, effort ? now : null).run();
  ctx.waitUntil(webhook(effort ? env.LAB_WEBHOOK_TESTING : env.LAB_WEBHOOK_NOMINATIONS, effort
    ? `🧪 **${effort.name}** is open for testing (already on PortWatch). Report at <https://portwatch-vi.xyz/lab/#report/${id}>`
    : `📥 New nomination: **${name}** (github.com/${gh.full_name}) by ${user.name}.\nTrusted Testers can endorse it at <https://portwatch-vi.xyz/lab/#builds>. It opens for testing at ${ENDORSEMENTS_NEEDED} endorsement points.`));
  return json({ ok: true, id, status: effort ? 'testing' : 'nominated' });
}

async function endorse(req, env, user, ctx) {
  if (user.level < 2) return fail(403, 'Endorsing needs the Trusted Tester level.');
  const b = await req.json().catch(() => ({}));
  const build = await env.LAB_DB.prepare("SELECT * FROM builds WHERE id = ? AND status = 'nominated'").bind(String(b.build || '')).first();
  if (!build) return fail(400, 'That build isn\'t waiting for endorsements.');
  if (build.nominated_by === user.id) return fail(400, 'You can\'t endorse your own nomination.');
  if (await limited(env, 'endorse', user.id)) return fail(429, 'Too many endorsements today.');
  await env.LAB_DB.prepare('INSERT OR IGNORE INTO endorsements (build_id, user_id, at) VALUES (?, ?, ?)').bind(build.id, user.id, Date.now()).run();
  const sum = await env.LAB_DB.prepare('SELECT COALESCE(SUM(CASE WHEN u.level >= 3 THEN 2 ELSE 1 END), 0) AS pts FROM endorsements e JOIN users u ON u.id = e.user_id WHERE e.build_id = ? AND u.untrusted = 0').bind(build.id).first();
  let status = 'nominated';
  if ((sum?.pts || 0) >= ENDORSEMENTS_NEEDED) {
    status = 'testing';
    await env.LAB_DB.prepare("UPDATE builds SET status = 'testing', testing_at = ? WHERE id = ?").bind(Date.now(), build.id).run();
    ctx.waitUntil(webhook(env.LAB_WEBHOOK_TESTING, `🧪 **${build.name}** is open for testing. Remember: 1440p upscaled to 4K, no frame generation. Report at <https://portwatch-vi.xyz/lab/#report/${build.id}>`));
  }
  return json({ ok: true, points: sum?.pts || 0, needed: ENDORSEMENTS_NEEDED, status });
}

// Taking an endorsement back, while the build is still waiting.
async function unendorse(req, env, user) {
  const b = await req.json().catch(() => ({}));
  const build = await env.LAB_DB.prepare("SELECT id FROM builds WHERE id = ? AND status = 'nominated'").bind(String(b.build || '')).first();
  if (!build) return fail(400, 'That build isn\'t waiting for endorsements any more.');
  const r = await env.LAB_DB.prepare('DELETE FROM endorsements WHERE build_id = ? AND user_id = ?').bind(build.id, user.id).run();
  if (!r.meta?.changes) return fail(400, 'You haven\'t endorsed it.');
  return json({ ok: true });
}

// ---------- flags: Trusted Testers pointing staff at a bad build ----------
// Added 2026-11-30 after a tester asked for a way to "dislike" builds. Flags never cancel endorsements
// (a group of fans could then keep a rival build shut for good). They carry a reason and go to staff in
// #mod-log. A flag never changes a build's status: until 2026-12-08 two flag points put a build on hold, and
// testers used that to take down ten builds at once. Only staff hold builds (!hold). Nominations only, like
// the button on the page.
const FLAG_REASONS = {
  fake: 'Fake or a joke', copy: 'A copy of another build', lure: 'Malware or a download lure',
  'not-gta': 'Not a GTA VI build', dead: 'Abandoned or broken repository',
};
const STAFF_CHANNEL = (env) => env.LAB_STAFF_CHANNEL || '1576685598259810306'; // #mod-log

// Levels granted by staff: user_id → the lowest level they keep, whatever their stats say. Made on first
// use like flags, since it came after the first schema run.
let grantsReady = null;
function ensureGrants(env) {
  grantsReady ||= env.LAB_DB.prepare(`CREATE TABLE IF NOT EXISTS grants (user_id TEXT PRIMARY KEY, level INTEGER NOT NULL,
    reason TEXT, at INTEGER NOT NULL)`).run().catch((e) => { grantsReady = null; throw e; });
  return grantsReady;
}

// Warnings the bot hands out (automod or a staff !warn), kept here so they survive bot restarts. Every
// third one in WARN_DAYS days mutes the member (the bot does the muting). Made on first use.
const WARN_DAYS = 30;
let warningsReady = null;
function ensureWarnings(env) {
  warningsReady ||= env.LAB_DB.prepare(`CREATE TABLE IF NOT EXISTS warnings (id INTEGER PRIMARY KEY AUTOINCREMENT,
    user_id TEXT NOT NULL, reason TEXT NOT NULL, by TEXT, at INTEGER NOT NULL)`).run().catch((e) => { warningsReady = null; throw e; });
  return warningsReady;
}

// Words and phrases the bot removes from the Fluxer server, added by staff with !banword or !censor (owner's ask,
// 2026-12-02). warn = 1 counts as a warning, 0 only removes the message. A leading or trailing * lets the word
// sit inside a longer one ("cheat*" also catches "cheater"); without it only the whole word is caught. The bot
// does the matching (fluxer/bot.mjs, wordPattern); this only stores the list. Made on first use.
const BANNED_MAX = 500;
let bannedReady = null;
function ensureBannedWords(env) {
  bannedReady ||= env.LAB_DB.prepare(`CREATE TABLE IF NOT EXISTS banned_words (word TEXT PRIMARY KEY, warn INTEGER NOT NULL DEFAULT 1,
    by TEXT, at INTEGER NOT NULL)`).run().catch((e) => { bannedReady = null; throw e; });
  return bannedReady;
}
// Lower case, accents and full-width letters folded, spaces squeezed, so "Cáfe" and "café " are one entry.
const bannedKey = (s) => String(s ?? '').normalize('NFKD').replace(/\p{M}/gu, '').toLowerCase().replace(/\s+/g, ' ').trim();

// The flags table came after the first schema run, so the API makes it on first use, once per isolate.
let flagsReady = null;
function ensureFlags(env) {
  flagsReady ||= env.LAB_DB.prepare(`CREATE TABLE IF NOT EXISTS flags (build_id TEXT NOT NULL, user_id TEXT NOT NULL,
    reason TEXT NOT NULL, note TEXT, at INTEGER NOT NULL, PRIMARY KEY (build_id, user_id))`).run().catch((e) => { flagsReady = null; throw e; });
  return flagsReady;
}

async function flagBuild(req, env, user, ctx) {
  if (user.level < 2 || user.untrusted) return fail(403, 'Flagging needs the Trusted Tester level.');
  const b = await req.json().catch(() => ({}));
  const reason = String(b.reason || '');
  if (!Object.hasOwn(FLAG_REASONS, reason)) return fail(400, 'Pick why you\'re flagging it.');
  const note = String(b.note || '').trim().slice(0, 300);
  const build = await env.LAB_DB.prepare("SELECT * FROM builds WHERE id = ? AND status = 'nominated'").bind(String(b.build || '')).first();
  if (!build) return fail(400, 'Only nominations can be flagged.');
  if (build.nominated_by === user.id) return fail(400, 'That\'s your own nomination.');
  if (await limited(env, 'flag', user.id)) return fail(429, 'That\'s enough flags for today.');
  await ensureFlags(env);
  await env.LAB_DB.prepare('INSERT OR REPLACE INTO flags (build_id, user_id, reason, note, at) VALUES (?, ?, ?, ?, ?)').bind(build.id, user.id, reason, note || null, Date.now()).run();
  const sum = await env.LAB_DB.prepare('SELECT COALESCE(SUM(CASE WHEN u.level >= 3 THEN 2 ELSE 1 END), 0) AS pts FROM flags f JOIN users u ON u.id = f.user_id WHERE f.build_id = ? AND u.untrusted = 0').bind(build.id).first();
  const pts = sum?.pts || 0;
  const text = `🚩 **${user.name}** (id ${user.id}) flagged **${build.name}** (${String(build.repo || "").split("/").length === 3 ? build.repo : `github.com/${build.repo}`}): ${FLAG_REASONS[reason]}.${note ? ` "${note}"` : ''} ${pts} flag point${pts === 1 ? '' : 's'}.`
    + ` Nothing changed on the site: \`!hold ${build.id}\` or \`!reject ${build.id}\` if staff agree.`;
  ctx.waitUntil(fluxer(env, `/channels/${STAFF_CHANNEL(env)}/messages`, { method: 'POST', body: JSON.stringify({ content: text.slice(0, 1900), allowed_mentions: { parse: [] } }) }).catch(() => {}));
  return json({ ok: true, points: pts, held: false });
}

// ---------- mods catalogue (mods/ and the homepage's Mods shelf) ----------
// Owner's ask, 2026-12-08: a catalogue of open source mods with the builds' nomination system. Trusted Testers
// nominate a public GitHub repository in a category, ENDORSEMENTS_NEEDED points list it, and from then on any
// Tester can like it and say whether it worked on a build that's open in the Lab. Kept apart from `builds`, so
// scoring, exports, the stats and the bot's build commands never see a mod. Repo details (description, stars,
// last commit, licence) come from scripts/update-mods.mjs, which writes data/mods.json every 2 hours; the API
// only keeps what testers do. Tables are made on first use, once per isolate, like flags.
let modsReady = null;
function ensureMods(env) {
  modsReady ||= env.LAB_DB.batch([
    env.LAB_DB.prepare(`CREATE TABLE IF NOT EXISTS mods (id TEXT PRIMARY KEY, name TEXT NOT NULL, repo TEXT NOT NULL,
      category TEXT NOT NULL, licence TEXT, status TEXT NOT NULL DEFAULT 'nominated', nominated_by TEXT, reason TEXT,
      created_at INTEGER NOT NULL, listed_at INTEGER)`),
    env.LAB_DB.prepare('CREATE UNIQUE INDEX IF NOT EXISTS mods_repo ON mods (lower(repo))'),
    env.LAB_DB.prepare('CREATE TABLE IF NOT EXISTS mod_endorsements (mod_id TEXT NOT NULL, user_id TEXT NOT NULL, at INTEGER NOT NULL, PRIMARY KEY (mod_id, user_id))'),
    env.LAB_DB.prepare('CREATE TABLE IF NOT EXISTS mod_likes (mod_id TEXT NOT NULL, user_id TEXT NOT NULL, at INTEGER NOT NULL, PRIMARY KEY (mod_id, user_id))'),
    // One answer per tester, mod and build; a tester can change it. works: 1 worked, 0 didn't.
    env.LAB_DB.prepare(`CREATE TABLE IF NOT EXISTS mod_works (mod_id TEXT NOT NULL, user_id TEXT NOT NULL, build_id TEXT NOT NULL,
      works INTEGER NOT NULL, at INTEGER NOT NULL, PRIMARY KEY (mod_id, user_id, build_id))`),
    env.LAB_DB.prepare(`CREATE TABLE IF NOT EXISTS mod_flags (mod_id TEXT NOT NULL, user_id TEXT NOT NULL, reason TEXT NOT NULL,
      note TEXT, at INTEGER NOT NULL, PRIMARY KEY (mod_id, user_id))`),
    // Builds a mod's developer says it works on (its README), set by staff. Each counts as one "worked" answer
    // (owner, 2026-12-08), so on its own it shows as an early outline until testers answer too.
    env.LAB_DB.prepare('CREATE TABLE IF NOT EXISTS mod_claims (mod_id TEXT NOT NULL, build_id TEXT NOT NULL, at INTEGER NOT NULL, PRIMARY KEY (mod_id, build_id))'),
    // Extra categories beside a mod's main one, set by staff (a menu with co-op is in Multiplayer too).
    env.LAB_DB.prepare('CREATE TABLE IF NOT EXISTS mod_also (mod_id TEXT NOT NULL, category TEXT NOT NULL, PRIMARY KEY (mod_id, category))'),
    // Points paid for "did it work?" answers, one row per tester, mod and build, kept when the answer is taken back
    // so answering again never pays twice.
    env.LAB_DB.prepare(`CREATE TABLE IF NOT EXISTS mod_points (mod_id TEXT NOT NULL, user_id TEXT NOT NULL, build_id TEXT NOT NULL,
      points INTEGER NOT NULL, at INTEGER NOT NULL, PRIMARY KEY (mod_id, user_id, build_id))`),
    // A mod's own developers, linked by staff (!moddev) after a Mod Dev claim, with their Fluxer name and avatar as
    // of the last link or comment, and one comment each that shows on the mod's open card (owner's ask, 2026-12-08).
    env.LAB_DB.prepare(`CREATE TABLE IF NOT EXISTS mod_devs (mod_id TEXT NOT NULL, user_id TEXT NOT NULL, name TEXT, avatar TEXT,
      color INTEGER, comment TEXT, comment_at INTEGER, at INTEGER NOT NULL, PRIMARY KEY (mod_id, user_id))`),
    // Rich Modrinth-style metadata (offsite images, gallery, full markdown description, multi-forge repo URL, review feedback).
    env.LAB_DB.prepare(`CREATE TABLE IF NOT EXISTS mod_meta (mod_id TEXT PRIMARY KEY, summary TEXT, body TEXT,
      repo_url TEXT, forge TEXT, icon_url TEXT, banner_url TEXT, gallery_json TEXT, review_note TEXT, updated_at INTEGER)`),
    // Offsite releases linked by mod owners (zero binary hosting on PortWatch).
    env.LAB_DB.prepare(`CREATE TABLE IF NOT EXISTS mod_releases (id TEXT PRIMARY KEY, mod_id TEXT NOT NULL,
      version TEXT NOT NULL, channel TEXT NOT NULL DEFAULT 'release', changelog TEXT, external_url TEXT NOT NULL,
      sha256 TEXT, ports_json TEXT, published_at INTEGER NOT NULL)`),
    // Ownership claim requests for legacy unclaimed mods, reviewed in /dashboard/.
    env.LAB_DB.prepare(`CREATE TABLE IF NOT EXISTS mod_owner_claims (id TEXT PRIMARY KEY, mod_id TEXT NOT NULL,
      user_id TEXT NOT NULL, user_name TEXT, note TEXT, token TEXT, status TEXT NOT NULL DEFAULT 'pending',
      created_at INTEGER NOT NULL, reviewed_at INTEGER)`),
  ]).catch((e) => { modsReady = null; throw e; });
  return modsReady;
}

const FORGE_HOSTS = [
  ['github', /^https?:\/\/(?:www\.)?github\.com\/([A-Za-z0-9_.-]{1,39}\/[A-Za-z0-9_.-]{1,100})(?:\/.*)?$/i],
  ['codeberg', /^https?:\/\/(?:www\.)?codeberg\.org\/([A-Za-z0-9_.-]{1,39}\/[A-Za-z0-9_.-]{1,100})(?:\/.*)?$/i],
  // Codefloe is a Forgejo host like Codeberg (2026-12-10: DriveLab lives there).
  ['codefloe', /^https?:\/\/(?:www\.)?codefloe\.com\/([A-Za-z0-9_.-]{1,39}\/[A-Za-z0-9_.-]{1,100})(?:\/.*)?$/i],
  ['gitlab', /^https?:\/\/(?:www\.)?gitlab\.com\/([A-Za-z0-9_.-]{1,39}\/[A-Za-z0-9_.-]{1,100})(?:\/.*)?$/i],
];
const FORGE_BASE = { github: 'https://github.com', codeberg: 'https://codeberg.org', codefloe: 'https://codefloe.com', gitlab: 'https://gitlab.com' };
// Forgejo hosts answer Gitea's API at /api/v1.
const FORGEJO = new Set(['codeberg', 'codefloe']);
// Strict allowlist for offsite images: stops IP-loggers & attacker-controlled tracking servers.
const ALLOWED_IMAGE_HOSTS = new Set([
  'raw.githubusercontent.com', 'user-images.githubusercontent.com', 'avatars.githubusercontent.com',
  'codeberg.org', 'codefloe.com', 'gitlab.com', 'i.imgur.com',
]);
function parseForgeRepo(raw) {
  const s = String(raw || '').trim().replace(/\.git$|\/+$/g, '');
  if (!s) return null;
  if (/^[A-Za-z0-9_.-]{1,39}\/[A-Za-z0-9_.-]{1,100}$/.test(s)) {
    return { forge: 'github', repo: s, repoUrl: `https://github.com/${s}` };
  }
  for (const [forge, re] of FORGE_HOSTS) {
    const m = s.match(re);
    if (m) {
      const clean = m[1].replace(/\.git$/, '');
      const base = FORGE_BASE[forge];
      return { forge, repo: clean, repoUrl: `${base}/${clean}` };
    }
  }
  return null;
}
// Staff's mod-add for a repository that isn't on GitHub (2026-12-10, DriveLab on Codefloe). Listed at once, like a
// GitHub mod-add; the repo is checked through the Forgejo API where the host has one.
async function modAddForge(env, b, parsed, now) {
  const category = String(b.category || '');
  if (!MOD_CATEGORY_KEYS.includes(category)) return fail(400, `category must be one of ${MOD_CATEGORY_KEYS.join(', ')}`);
  const dupe = await env.LAB_DB.prepare('SELECT id, status FROM mods WHERE lower(repo) = lower(?)').bind(parsed.repo).first();
  if (dupe) return fail(400, `Already there as "${dupe.id}" (${dupe.status}): use the mod action.`);
  let info = null;
  if (FORGEJO.has(parsed.forge)) {
    const res = await fetch(`${FORGE_BASE[parsed.forge]}/api/v1/repos/${parsed.repo}`, { headers: { 'User-Agent': 'PortWatchLab' }, signal: AbortSignal.timeout(8000) }).catch(() => null);
    if (!res) return fail(503, `${parsed.forge} isn't answering right now.`);
    if (res.status === 404) return fail(400, 'There\'s no public repository at that address.');
    info = res.ok ? await res.json().catch(() => null) : null;
    if (info?.private) return fail(400, 'That repository is private.');
  }
  const name = String(b.name || info?.name || parsed.repo.split('/')[1]).trim().slice(0, 40);
  const summary = String(b.summary || info?.description || 'Added by staff.').trim().slice(0, 220);
  const licence = String(b.licence || info?.licenses?.[0] || '').trim().slice(0, 40) || null;
  const repo = info?.full_name || parsed.repo;
  let id = slug(name) || slug(repo);
  if (await env.LAB_DB.prepare('SELECT 1 FROM mods WHERE id = ?').bind(id).first()) id = slug(repo.replace('/', '-'));
  await env.LAB_DB.batch([
    env.LAB_DB.prepare('INSERT INTO mods (id, name, repo, category, licence, status, nominated_by, reason, created_at, listed_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)')
      .bind(id, name, repo, category, licence, 'listed', null, 'Added by staff.', now, now),
    env.LAB_DB.prepare('INSERT INTO mod_meta (mod_id, summary, body, repo_url, forge, icon_url, banner_url, gallery_json, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)')
      .bind(id, summary, String(b.body || summary).slice(0, 8000), `${FORGE_BASE[parsed.forge]}/${repo}`, parsed.forge, null, null, '[]', now),
  ]);
  return json({ ok: true, id, status: 'listed', category, forge: parsed.forge });
}

function safeImageUrl(raw) {
  const s = String(raw || '').trim();
  if (!s) return null;
  try {
    const u = new URL(s);
    if (u.protocol !== 'https:') return null;
    const host = u.hostname.toLowerCase();
    // Auto-convert standard GitHub/Codeberg/GitLab file links to direct raw image URLs.
    if (host === 'github.com' || host === 'www.github.com') {
      if (u.pathname.startsWith('/user-attachments/assets/')) return u.toString().slice(0, 500);
      const m = u.pathname.match(/^\/([^/]+\/[^/]+)\/(?:blob|raw)\/(.+)$/);
      if (m) return `https://raw.githubusercontent.com/${m[1]}/${m[2]}`.slice(0, 500);
      return null;
    }
    if (/^(?:www\.)?(?:codeberg\.org|codefloe\.com)$/.test(host)) {
      const p = u.pathname.replace(/^(\/[^/]+\/[^/]+)\/src\//, '$1/raw/');
      return `https://${host.replace(/^www\./, '')}${p}`.slice(0, 500);
    }
    if (host === 'gitlab.com' || host === 'www.gitlab.com') {
      const p = u.pathname.replace('/-/blob/', '/-/raw/');
      return `https://gitlab.com${p}`.slice(0, 500);
    }
    if (!ALLOWED_IMAGE_HOSTS.has(host)) return null;
    return u.toString().slice(0, 500);
  } catch { return null; }
}
function imageUrlError(raw, label) {
  if (/^https?:\/\/(?:www\.|m\.)?imgur\.com\//i.test(String(raw || '').trim())) {
    return `${label} looks like an Imgur page link (imgur.com/a/...). Right-click the image on Imgur → "Copy image address" so it starts with https://i.imgur.com/...`;
  }
  return `${label} must be a direct image link on GitHub, Codeberg, GitLab, or i.imgur.com.`;
}
function safeReleaseUrl(raw, repoUrl) {
  const s = String(raw || '').trim();
  if (!s || !repoUrl) return null;
  try {
    const u = new URL(s);
    const base = new URL(repoUrl);
    if (u.protocol !== 'https:' || u.hostname.toLowerCase() !== base.hostname.toLowerCase()) return null;
    const basePath = base.pathname.replace(/\/+$/, '').toLowerCase();
    const targetPath = u.pathname.toLowerCase();
    if (targetPath !== basePath && !targetPath.startsWith(`${basePath}/`)) return null;
    return u.toString().slice(0, 500);
  } catch { return null; }
}
const MOD_ENDORSE_POINTS = `SELECT COALESCE(SUM(CASE WHEN u.level >= 3 THEN 2 ELSE 1 END), 0) AS pts FROM mod_endorsements e
  JOIN users u ON u.id = e.user_id WHERE e.mod_id = ? AND u.untrusted = 0`;

// Public: listed mods and nominations, with likes, endorsement points and per-build "worked" answers. Only
// answers on builds open for testing count, and untrusted testers count for nothing. Cached for a minute.
async function modsList(req, env) {
  await ensureMods(env);
  const [mods, works, testers, claims, also, devs, metas, releases] = await env.LAB_DB.batch([
    env.LAB_DB.prepare(`SELECT m.id, m.name, m.repo, m.category, m.licence, m.status, m.created_at, m.listed_at,
        (SELECT COUNT(*) FROM mod_likes l JOIN users u ON u.id = l.user_id WHERE l.mod_id = m.id AND u.untrusted = 0) AS likes,
        (SELECT COALESCE(SUM(CASE WHEN u.level >= 3 THEN 2 ELSE 1 END), 0) FROM mod_endorsements e JOIN users u ON u.id = e.user_id WHERE e.mod_id = m.id AND u.untrusted = 0) AS endorse_points
      FROM mods m WHERE m.status IN ('nominated', 'listed') ORDER BY m.status = 'listed' DESC, m.created_at DESC LIMIT 500`),
    env.LAB_DB.prepare(`SELECT w.mod_id, w.build_id, b.name AS build_name, SUM(w.works) AS yes, COUNT(*) AS n
      FROM mod_works w JOIN users u ON u.id = w.user_id JOIN builds b ON b.id = w.build_id
      WHERE u.untrusted = 0 AND b.status = 'testing' GROUP BY w.mod_id, w.build_id`),
    // Testers who said whether a listed mod worked on a port open in the Lab, each counted once (the page's "testers").
    env.LAB_DB.prepare(`SELECT COUNT(DISTINCT w.user_id) AS n FROM mod_works w JOIN users u ON u.id = w.user_id
      JOIN builds b ON b.id = w.build_id JOIN mods m ON m.id = w.mod_id
      WHERE u.untrusted = 0 AND b.status = 'testing' AND m.status = 'listed'`),
    env.LAB_DB.prepare(`SELECT c.mod_id, c.build_id, b.name AS build_name FROM mod_claims c JOIN builds b ON b.id = c.build_id
      WHERE b.status = 'testing'`),
    env.LAB_DB.prepare('SELECT mod_id, category FROM mod_also'),
    env.LAB_DB.prepare('SELECT mod_id, name, avatar, color, comment, comment_at FROM mod_devs ORDER BY at'),
    env.LAB_DB.prepare('SELECT mod_id, summary, body, repo_url, forge, icon_url, banner_url, gallery_json, updated_at FROM mod_meta'),
    env.LAB_DB.prepare('SELECT id, mod_id, version, channel, changelog, external_url, sha256, ports_json, published_at FROM mod_releases ORDER BY published_at DESC'),
  ]);
  const devsBy = {};
  for (const d of devs.results || []) (devsBy[d.mod_id] ||= []).push({ name: d.name || 'Developer', avatar: d.avatar || null, color: d.color ?? null, comment: d.comment || null, commentAt: d.comment_at || null });
  const metaBy = Object.fromEntries((metas.results || []).map((x) => [x.mod_id, x]));
  const relBy = {};
  for (const r of releases.results || []) {
    let ports = [];
    try { ports = JSON.parse(r.ports_json || '[]'); } catch { ports = []; }
    (relBy[r.mod_id] ||= []).push({ id: r.id, version: r.version, channel: r.channel, changelog: r.changelog || '', externalUrl: r.external_url, sha256: r.sha256 || null, ports, publishedAt: r.published_at });
  }
  const alsoBy = {};
  for (const a of also.results || []) (alsoBy[a.mod_id] ||= []).push(a.category);
  const byMod = {};
  for (const w of works.results || []) (byMod[w.mod_id] ||= []).push({ build: w.build_id, name: w.build_name, yes: w.yes, n: w.n });
  for (const c of claims.results || []) {
    const list = (byMod[c.mod_id] ||= []);
    const w = list.find((x) => x.build === c.build_id);
    if (w) { w.yes += 1; w.n += 1; w.dev = true; } else list.push({ build: c.build_id, name: c.build_name, yes: 1, n: 1, dev: true });
  }
  return json({
    mods: (mods.results || []).map((m) => {
      const mt = metaBy[m.id] || {};
      const mDevs = devsBy[m.id] || [];
      let gallery = [];
      try { gallery = JSON.parse(mt.gallery_json || '[]'); } catch { gallery = []; }
      return {
        id: m.id, name: m.name, repo: m.repo, repoUrl: mt.repo_url || `https://github.com/${m.repo}`, forge: mt.forge || 'github',
        category: m.category, also: (alsoBy[m.id] || []).filter((k) => k !== m.category), licence: m.licence, status: m.status,
        summary: mt.summary || null, body: mt.body || null, iconUrl: mt.icon_url || null, bannerUrl: mt.banner_url || null, gallery,
        createdAt: m.created_at, listedAt: m.listed_at, updatedAt: mt.updated_at || m.listed_at || m.created_at,
        likes: m.likes, endorsePoints: m.endorse_points, works: byMod[m.id] || [], devs: mDevs, claimed: mDevs.length > 0,
        releases: relBy[m.id] || [],
      };
    }),
    endorsementsNeeded: ENDORSEMENTS_NEEDED,
    testers: testers.results?.[0]?.n || 0,
  }, 200, { 'Cache-Control': 'public, max-age=60' });
}

async function modNominate(req, env, user, ctx) {
  if (user.level < 2 || user.untrusted) return fail(403, 'Nominating a mod needs the Trusted Tester level: test 3 builds and earn 50 points first.');
  const b = await req.json().catch(() => ({}));
  const repo = String(b.repo || '').trim().replace(/^https?:\/\/github\.com\//i, '').replace(/\.git$|\/$/g, '');
  if (!/^[A-Za-z0-9_.-]{1,39}\/[A-Za-z0-9_.-]{1,100}$/.test(repo)) return fail(400, 'Give the mod\'s public GitHub repository, like owner/name. No download links.');
  const category = String(b.category || '');
  if (!MOD_CATEGORY_KEYS.includes(category)) return fail(400, 'Pick the mod\'s category.');
  const reason = String(b.reason || '').trim().slice(0, 500);
  if (reason.length < 20) return fail(400, 'Say in a sentence or two what it does and why it belongs here.');
  await ensureMods(env);
  const dupe = await env.LAB_DB.prepare('SELECT id, status FROM mods WHERE lower(repo) = lower(?)').bind(repo).first();
  if (dupe) return fail(400, `Already ${dupe.status === 'rejected' ? 'turned down' : 'on the list'} as "${dupe.id}".`);
  // Repositories PortWatch has ruled out by hand (copies, download lures, sites serving the leaked files).
  let tracker = null;
  try { tracker = await env.ASSETS.fetch(new Request(new URL('/data/tracker.json', req.url))).then((r) => r.json()); } catch { /* staff check it anyway */ }
  const lower = repo.toLowerCase();
  if (tracker && ((tracker.ignored || []).some((i) => String(i.repo).toLowerCase() === lower && !(i.auto && /^off-topic/i.test(String(i.reason || ''))))
    || (tracker.flagged || []).some((g) => (g.members || []).some((m) => String(m).toLowerCase() === lower)))) {
    return fail(400, 'PortWatch has already ruled this repository out (a copy, spam or a download lure).');
  }
  const gh = await githubRepo(env, repo);
  if (gh?.down) return fail(503, 'GitHub isn\'t answering right now. Try again in a few minutes.');
  if (!gh || gh.private) return fail(400, 'There\'s no public GitHub repository at that address.');
  if (gh.archived) return fail(400, 'That repository is archived.');
  if (gh.size != null && gh.size < 20) return fail(400, 'That repository has almost no code.');
  // Any public repository, licensed or not (owner, 2026-12-08): the card shows its licence, or "No licence".
  const spdx = gh.license === undefined ? null : gh.license?.spdx_id || '';
  const today = await env.LAB_DB.prepare('SELECT COUNT(*) AS n FROM mods WHERE nominated_by = ? AND created_at > ?').bind(user.id, Date.now() - LIMITS.modNominate[1]).first();
  if ((today?.n || 0) >= LIMITS.modNominate[0]) return fail(429, `That's ${LIMITS.modNominate[0]} mod nominations today.`);
  // The shown name is the repository's own name, never free text (see nominate()).
  const name = String(gh.full_name || repo).split('/')[1].slice(0, 40);
  let id = slug(name) || slug(repo);
  if (await env.LAB_DB.prepare('SELECT 1 FROM mods WHERE id = ?').bind(id).first()) id = slug(repo.replace('/', '-'));
  await env.LAB_DB.prepare('INSERT INTO mods (id, name, repo, category, licence, status, nominated_by, reason, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)')
    .bind(id, name, gh.full_name || repo, category, spdx || null, 'nominated', user.id, reason, Date.now()).run();
  ctx.waitUntil(webhook(env.LAB_WEBHOOK_NOMINATIONS, `🧩 New mod nomination: **${name}** (${modCategory(category).label}, github.com/${gh.full_name || repo}) by ${user.name}.\nTrusted Testers can endorse it at <https://portwatch-vi.xyz/mods/#waiting>. It's listed at ${ENDORSEMENTS_NEEDED} endorsement points.`));
  return json({ ok: true, id, status: 'nominated' });
}

async function modEndorse(req, env, user, ctx, take) {
  if (user.level < 2 || user.untrusted) return fail(403, 'Endorsing needs the Trusted Tester level.');
  const b = await req.json().catch(() => ({}));
  await ensureMods(env);
  const mod = await env.LAB_DB.prepare("SELECT * FROM mods WHERE id = ? AND status = 'nominated'").bind(String(b.mod || '')).first();
  if (!mod) return fail(400, 'That mod isn\'t waiting for endorsements.');
  if (take) {
    const r = await env.LAB_DB.prepare('DELETE FROM mod_endorsements WHERE mod_id = ? AND user_id = ?').bind(mod.id, user.id).run();
    if (!r.meta?.changes) return fail(400, 'You haven\'t endorsed it.');
    return json({ ok: true });
  }
  if (mod.nominated_by === user.id) return fail(400, 'You can\'t endorse your own nomination.');
  if (await limited(env, 'endorse', user.id)) return fail(429, 'Too many endorsements today.');
  await env.LAB_DB.prepare('INSERT OR IGNORE INTO mod_endorsements (mod_id, user_id, at) VALUES (?, ?, ?)').bind(mod.id, user.id, Date.now()).run();
  const pts = (await env.LAB_DB.prepare(MOD_ENDORSE_POINTS).bind(mod.id).first())?.pts || 0;
  let status = 'nominated';
  if (pts >= ENDORSEMENTS_NEEDED) {
    status = 'listed';
    await env.LAB_DB.prepare("UPDATE mods SET status = 'listed', listed_at = ? WHERE id = ?").bind(Date.now(), mod.id).run();
    ctx.waitUntil(webhook(env.LAB_WEBHOOK_NOMINATIONS, `🧩 **${mod.name}** is now in the mods catalogue: <https://portwatch-vi.xyz/mods/#${mod.id}>`));
  }
  return json({ ok: true, points: pts, needed: ENDORSEMENTS_NEEDED, status });
}

// Likes: any signed-in Fluxer user (no saved PC required), on listed mods. { mod, like: true | false }.
async function modLike(req, env, user) {
  const b = await req.json().catch(() => ({}));
  await ensureMods(env);
  const mod = await env.LAB_DB.prepare("SELECT id FROM mods WHERE id = ? AND status = 'listed'").bind(String(b.mod || '')).first();
  if (!mod) return fail(400, 'That mod isn\'t in the catalogue.');
  if (await limited(env, 'modLike', user.id)) return fail(429, 'That\'s a lot of likes for one day. Try again tomorrow.');
  if (b.like === false) await env.LAB_DB.prepare('DELETE FROM mod_likes WHERE mod_id = ? AND user_id = ?').bind(mod.id, user.id).run();
  else await env.LAB_DB.prepare('INSERT OR IGNORE INTO mod_likes (mod_id, user_id, at) VALUES (?, ?, ?)').bind(mod.id, user.id, Date.now()).run();
  const n = await env.LAB_DB.prepare('SELECT COUNT(*) AS n FROM mod_likes l JOIN users u ON u.id = l.user_id WHERE l.mod_id = ? AND u.untrusted = 0').bind(mod.id).first();
  return json({ ok: true, liked: b.like !== false, likes: n?.n || 0 });
}

// "Did it work on this port?": any Tester, a listed mod and a build open for testing. { mod, build, works: true |
// false | null } (null takes the answer back).
async function modWorks(req, env, user) {
  if (user.level < 1) return fail(403, 'Save your PC in the Lab first: these answers come from testers.');
  const b = await req.json().catch(() => ({}));
  await ensureMods(env);
  const mod = await env.LAB_DB.prepare("SELECT id FROM mods WHERE id = ? AND status = 'listed'").bind(String(b.mod || '')).first();
  if (!mod) return fail(400, 'That mod isn\'t in the catalogue.');
  const build = await env.LAB_DB.prepare("SELECT id, name FROM builds WHERE id = ? AND status = 'testing'").bind(String(b.build || '')).first();
  if (!build) return fail(400, 'Pick a build that\'s open for testing in the Lab.');
  if (await limited(env, 'modWorks', user.id)) return fail(429, 'That\'s enough answers for today. Try again tomorrow.');
  if (b.works === null) await env.LAB_DB.prepare('DELETE FROM mod_works WHERE mod_id = ? AND user_id = ? AND build_id = ?').bind(mod.id, user.id, build.id).run();
  else {
    await env.LAB_DB.prepare(`INSERT INTO mod_works (mod_id, user_id, build_id, works, at) VALUES (?, ?, ?, ?, ?)
      ON CONFLICT(mod_id, user_id, build_id) DO UPDATE SET works = excluded.works, at = excluded.at`).bind(mod.id, user.id, build.id, b.works ? 1 : 0, Date.now()).run();
  }
  // Small points for a first answer on a build the tester has reported (MOD_ANSWER_POINTS, MOD_ANSWERS_PAID a day).
  let points = 0, why = null;
  if (b.works !== null && !user.untrusted) {
    const [paid, ran, today] = await env.LAB_DB.batch([
      env.LAB_DB.prepare('SELECT 1 FROM mod_points WHERE mod_id = ? AND user_id = ? AND build_id = ?').bind(mod.id, user.id, build.id),
      env.LAB_DB.prepare('SELECT 1 FROM reports WHERE user_id = ? AND build_id = ? LIMIT 1').bind(user.id, build.id),
      env.LAB_DB.prepare('SELECT COUNT(*) AS n FROM mod_points WHERE user_id = ? AND at > ?').bind(user.id, Date.now() - DAY),
    ]);
    if (paid.results?.length) why = 'paid';
    else if (!ran.results?.length) why = 'no-report';
    else if ((today.results?.[0]?.n || 0) >= MOD_ANSWERS_PAID) why = 'daily';
    else {
      const r = await env.LAB_DB.prepare('INSERT OR IGNORE INTO mod_points (mod_id, user_id, build_id, points, at) VALUES (?, ?, ?, ?, ?)')
        .bind(mod.id, user.id, build.id, MOD_ANSWER_POINTS, Date.now()).run();
      if (r.meta?.changes) {
        points = MOD_ANSWER_POINTS;
        await env.LAB_DB.prepare('UPDATE users SET points = points + ?, updated_at = ? WHERE id = ?').bind(points, Date.now(), user.id).run();
        await relevel(env, user.id);
      }
    }
  }
  const sum = await env.LAB_DB.prepare(`SELECT COALESCE(SUM(w.works), 0) AS yes, COUNT(*) AS n FROM mod_works w JOIN users u ON u.id = w.user_id
    WHERE w.mod_id = ? AND w.build_id = ? AND u.untrusted = 0`).bind(mod.id, build.id).first();
  return json({ ok: true, build: build.id, name: build.name, yes: sum?.yes || 0, n: sum?.n || 0, points, noPoints: why });
}

// Flags on mods only reach staff in #mod-log, like flags on builds since 2026-12-08: nothing changes on the site.
async function modFlag(req, env, user, ctx) {
  if (user.level < 2 || user.untrusted) return fail(403, 'Flagging needs the Trusted Tester level.');
  const b = await req.json().catch(() => ({}));
  const reason = String(b.reason || '');
  if (!Object.hasOwn(MOD_FLAG_REASONS, reason)) return fail(400, 'Pick why you\'re flagging it.');
  const note = String(b.note || '').trim().slice(0, 300);
  await ensureMods(env);
  const mod = await env.LAB_DB.prepare("SELECT * FROM mods WHERE id = ? AND status IN ('nominated', 'listed')").bind(String(b.mod || '')).first();
  if (!mod) return fail(400, 'That mod isn\'t listed or waiting.');
  if (mod.nominated_by === user.id) return fail(400, 'That\'s your own nomination.');
  if (await limited(env, 'flag', user.id)) return fail(429, 'That\'s enough flags for today.');
  await env.LAB_DB.prepare('INSERT OR REPLACE INTO mod_flags (mod_id, user_id, reason, note, at) VALUES (?, ?, ?, ?, ?)').bind(mod.id, user.id, reason, note || null, Date.now()).run();
  const text = `🚩 **${user.name}** (id ${user.id}) flagged the mod **${mod.name}** (github.com/${mod.repo}): ${MOD_FLAG_REASONS[reason]}.${note ? ` "${note}"` : ''}`
    + ` Nothing changed on the site: \`!mod ${mod.id} hold\` or \`!mod ${mod.id} reject\` if staff agree.`;
  ctx.waitUntil(fluxer(env, `/channels/${STAFF_CHANNEL(env)}/messages`, { method: 'POST', body: JSON.stringify({ content: text.slice(0, 1900), allowed_mentions: { parse: [] } }) }).catch(() => {}));
  return json({ ok: true });
}

// ---------- Self-serve Modrinth-style Creator Studio & /dashboard/ review queue ----------
// Detached from Fluxer roles: any signed-in non-banned user can submit a mod. New submissions enter
// status = 'pending' and are reviewed manually (malware / AI check) in /dashboard/.
async function modSubmit(req, env, user) {
  if (user.untrusted) return fail(403, 'Your account is restricted from submitting mods.');
  await ensureMods(env);
  if (await atLimit(env, 'modSubmit', user.id)) return fail(429, 'You can submit up to 3 mods per day.');
  const b = await req.json().catch(() => ({}));
  const name = String(b.name || '').trim().slice(0, 60);
  if (name.length < 2) return fail(400, 'Give your mod a name (at least 2 characters).');
  const parsed = parseForgeRepo(b.repo || b.repoUrl);
  if (!parsed) return fail(400, 'Enter a valid public GitHub, Codeberg, or GitLab repository URL. Direct file hosts are not allowed.');
  const category = String(b.category || '');
  if (!MOD_CATEGORY_KEYS.includes(category)) return fail(400, 'Pick a valid category.');
  const summary = String(b.summary || '').trim().slice(0, 220);
  if (summary.length < 10) return fail(400, 'Write a short summary (at least 10 characters).');
  const body = String(b.body || '').trim().slice(0, 8000);
  const licence = String(b.licence || '').trim().slice(0, 40) || null;
  const iconUrl = b.iconUrl ? safeImageUrl(b.iconUrl) : null;
  if (b.iconUrl && !iconUrl) return fail(400, imageUrlError(b.iconUrl, 'Icon URL'));
  const bannerUrl = b.bannerUrl ? safeImageUrl(b.bannerUrl) : null;
  if (b.bannerUrl && !bannerUrl) return fail(400, imageUrlError(b.bannerUrl, 'Banner URL'));
  const rawGal = Array.isArray(b.gallery) ? b.gallery : String(b.gallery || '').split(/\r?\n/);
  const gallery = [...new Set(rawGal.map((u) => safeImageUrl(u)).filter(Boolean))].slice(0, 8);
  const relUrl = b.releaseUrl ? safeReleaseUrl(b.releaseUrl, parsed.repoUrl) : null;
  if (b.releaseUrl && !relUrl) return fail(400, 'Release URL must be inside your submitted repository (e.g. .../releases/tag/v1.0.0).');
  const relVer = String(b.releaseVersion || '').trim().slice(0, 40);

  const dupe = await env.LAB_DB.prepare('SELECT id, status FROM mods WHERE lower(repo) = lower(?)').bind(parsed.repo).first();
  if (dupe) return fail(400, `That repository is already on PortWatch as "${dupe.id}" (${dupe.status}).`);

  let id = slug(name) || slug(parsed.repo);
  if (!id || await env.LAB_DB.prepare('SELECT 1 FROM mods WHERE id = ?').bind(id).first()) id = slug(`${name}-${parsed.repo.split('/').pop()}`) || `mod-${Date.now().toString(36)}`;
  if (await env.LAB_DB.prepare('SELECT 1 FROM mods WHERE id = ?').bind(id).first()) id = `${id}-${Date.now().toString(36).slice(-4)}`;
  const now = Date.now();
  const stmts = [
    env.LAB_DB.prepare('INSERT INTO mods (id, name, repo, category, licence, status, nominated_by, reason, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)')
      .bind(id, name, parsed.repo, category, licence, 'pending', user.id, summary, now),
    env.LAB_DB.prepare('INSERT INTO mod_meta (mod_id, summary, body, repo_url, forge, icon_url, banner_url, gallery_json, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)')
      .bind(id, summary, body || summary, parsed.repoUrl, parsed.forge, iconUrl, bannerUrl, JSON.stringify(gallery), now),
    env.LAB_DB.prepare('INSERT OR IGNORE INTO mod_devs (mod_id, user_id, name, at) VALUES (?, ?, ?, ?)')
      .bind(id, user.id, user.name || 'Developer', now),
  ];
  const reqPorts = Array.isArray(b.ports) ? [...new Set(b.ports.map(String))].slice(0, 20) : [];
  const validBuilds = reqPorts.length ? new Set(((await env.LAB_DB.prepare("SELECT id FROM builds WHERE status = 'testing'").all()).results || []).map((r) => r.id)) : new Set();
  const ports = reqPorts.filter((bid) => validBuilds.has(bid));
  for (const bid of ports) {
    stmts.push(env.LAB_DB.prepare('INSERT OR IGNORE INTO mod_claims (mod_id, build_id, at) VALUES (?, ?, ?)').bind(id, bid, now));
  }
  if (relVer && relUrl) {
    stmts.push(env.LAB_DB.prepare('INSERT INTO mod_releases (id, mod_id, version, channel, changelog, external_url, sha256, ports_json, published_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)')
      .bind(`rel-${now.toString(36)}-${Math.random().toString(36).slice(2, 6)}`, id, relVer, 'release', String(b.releaseNotes || '').trim().slice(0, 2000), relUrl, null, JSON.stringify(ports), now));
  }
  if (await limited(env, 'modSubmit', user.id)) return fail(429, 'You can submit up to 3 mods per day.');
  await env.LAB_DB.batch(stmts);
  return json({ ok: true, id, status: 'pending' });
}

async function modEdit(req, env, user) {
  await ensureMods(env);
  if (await atLimit(env, 'modEdit', user.id)) return fail(429, 'Too many edits today. Try again tomorrow.');
  const b = await req.json().catch(() => ({}));
  const modId = String(b.id || '').trim();
  const mod = await env.LAB_DB.prepare('SELECT * FROM mods WHERE id = ?').bind(modId).first();
  if (!mod) return fail(404, 'Mod not found.');
  if (['rejected', 'held'].includes(mod.status)) return fail(403, 'This mod cannot be edited.');
  const owner = await env.LAB_DB.prepare('SELECT 1 FROM mod_devs WHERE mod_id = ? AND user_id = ?').bind(mod.id, user.id).first();
  if (!owner) return fail(403, 'You are not listed as an owner of this mod.');

  const name = b.name != null ? String(b.name).trim().slice(0, 60) : mod.name;
  if (name.length < 2) return fail(400, 'Name must be at least 2 characters.');
  const category = b.category != null ? String(b.category) : mod.category;
  if (!MOD_CATEGORY_KEYS.includes(category)) return fail(400, 'Pick a valid category.');
  const licence = b.licence != null ? (String(b.licence).trim().slice(0, 40) || null) : mod.licence;
  const parsed = b.repoUrl ? parseForgeRepo(b.repoUrl) : null;
  if (b.repoUrl && !parsed) return fail(400, 'Repository URL must be a valid GitHub, Codeberg, or GitLab link.');
  const repoChanged = Boolean(parsed && parsed.repo.toLowerCase() !== String(mod.repo || '').toLowerCase());
  if (repoChanged) {
    const dupe = await env.LAB_DB.prepare('SELECT id FROM mods WHERE lower(repo) = lower(?) AND id != ?').bind(parsed.repo, mod.id).first();
    if (dupe) return fail(400, `That repository is already listed as "${dupe.id}".`);
  }
  const iconUrl = b.iconUrl !== undefined ? (b.iconUrl ? safeImageUrl(b.iconUrl) : null) : undefined;
  if (b.iconUrl && !iconUrl) return fail(400, imageUrlError(b.iconUrl, 'Icon URL'));
  const bannerUrl = b.bannerUrl !== undefined ? (b.bannerUrl ? safeImageUrl(b.bannerUrl) : null) : undefined;
  if (b.bannerUrl && !bannerUrl) return fail(400, imageUrlError(b.bannerUrl, 'Banner URL'));
  let galleryJson;
  if (b.gallery !== undefined) {
    const rawGal = Array.isArray(b.gallery) ? b.gallery : String(b.gallery || '').split(/\r?\n/);
    galleryJson = JSON.stringify([...new Set(rawGal.map((u) => safeImageUrl(u)).filter(Boolean))].slice(0, 8));
  }

  const existingMeta = await env.LAB_DB.prepare('SELECT * FROM mod_meta WHERE mod_id = ?').bind(mod.id).first() || {};
  const summary = b.summary !== undefined ? String(b.summary).trim().slice(0, 220) : (existingMeta.summary || '');
  const body = b.body !== undefined ? String(b.body).trim().slice(0, 8000) : (existingMeta.body || '');
  // Changing the repo URL on a listed mod sends it back to the review queue to prevent bait-and-switch.
  const nextStatus = repoChanged || (mod.status === 'changes' && b.resubmit) ? 'pending' : mod.status;
  if (await limited(env, 'modEdit', user.id)) return fail(429, 'Too many edits today. Try again tomorrow.');
  const now = Date.now();
  await env.LAB_DB.batch([
    env.LAB_DB.prepare('UPDATE mods SET name = ?, category = ?, licence = ?, repo = ?, status = ? WHERE id = ?')
      .bind(name, category, licence, parsed ? parsed.repo : mod.repo, nextStatus, mod.id),
    env.LAB_DB.prepare(`INSERT INTO mod_meta (mod_id, summary, body, repo_url, forge, icon_url, banner_url, gallery_json, review_note, updated_at)
      VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
      ON CONFLICT(mod_id) DO UPDATE SET summary = excluded.summary, body = excluded.body, repo_url = excluded.repo_url,
        forge = excluded.forge, icon_url = excluded.icon_url, banner_url = excluded.banner_url, gallery_json = excluded.gallery_json, updated_at = excluded.updated_at`)
      .bind(mod.id, summary, body, parsed ? parsed.repoUrl : (existingMeta.repo_url || `https://github.com/${mod.repo}`),
        parsed ? parsed.forge : (existingMeta.forge || 'github'),
        iconUrl !== undefined ? iconUrl : (existingMeta.icon_url || null),
        bannerUrl !== undefined ? bannerUrl : (existingMeta.banner_url || null),
        galleryJson !== undefined ? galleryJson : (existingMeta.gallery_json || '[]'),
        existingMeta.review_note || null, now),
  ]);
  return json({ ok: true, id: mod.id, status: nextStatus });
}

async function modRelease(req, env, user) {
  await ensureMods(env);
  if (await atLimit(env, 'modRelease', user.id)) return fail(429, 'Too many release updates today.');
  const b = await req.json().catch(() => ({}));
  const modId = String(b.mod || '').trim();
  const mod = await env.LAB_DB.prepare('SELECT id, repo, status FROM mods WHERE id = ?').bind(modId).first();
  if (!mod || ['rejected', 'held'].includes(mod.status)) return fail(404, 'Mod not found.');
  const owner = await env.LAB_DB.prepare('SELECT 1 FROM mod_devs WHERE mod_id = ? AND user_id = ?').bind(mod.id, user.id).first();
  if (!owner) return fail(403, 'Only the mod owner can manage releases.');
  if (b.delete) {
    await env.LAB_DB.prepare('DELETE FROM mod_releases WHERE id = ? AND mod_id = ?').bind(String(b.delete), mod.id).run();
    return json({ ok: true, deleted: true });
  }
  const relCount = await env.LAB_DB.prepare('SELECT COUNT(*) AS n FROM mod_releases WHERE mod_id = ?').bind(mod.id).first();
  if ((relCount?.n || 0) >= 30) return fail(400, 'Maximum of 30 releases per mod reached. Delete an older one first.');
  const version = String(b.version || '').trim().slice(0, 40);
  if (!version) return fail(400, 'Enter a version number (e.g. v1.2.0).');
  const meta = await env.LAB_DB.prepare('SELECT repo_url FROM mod_meta WHERE mod_id = ?').bind(mod.id).first();
  const repoUrl = meta?.repo_url || `https://github.com/${mod.repo}`;
  const externalUrl = safeReleaseUrl(b.externalUrl, repoUrl);
  if (!externalUrl) return fail(400, `Release URL must be inside this mod's repository (${repoUrl}/...).`);
  const channel = ['release', 'beta', 'alpha'].includes(String(b.channel || '')) ? String(b.channel) : 'release';
  const changelog = String(b.changelog || '').trim().slice(0, 3000);
  const sha256 = /^[a-f0-9]{64}$/i.test(String(b.sha256 || '').trim()) ? String(b.sha256).trim().toLowerCase() : null;
  const ports = Array.isArray(b.ports) ? [...new Set(b.ports.map(String))].slice(0, 20) : [];
  if (await limited(env, 'modRelease', user.id)) return fail(429, 'Too many release updates today.');
  const now = Date.now();
  const id = `rel-${now.toString(36)}-${Math.random().toString(36).slice(2, 6)}`;
  await env.LAB_DB.prepare('INSERT INTO mod_releases (id, mod_id, version, channel, changelog, external_url, sha256, ports_json, published_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)')
    .bind(id, mod.id, version, channel, changelog, externalUrl, sha256, JSON.stringify(ports), now).run();
  return json({ ok: true, id });
}

// Legacy ownership claim: only for existing mods that currently have no owner in mod_devs.
async function modClaim(req, env, user) {
  if (user.untrusted) return fail(403, 'Your account is restricted from submitting claims.');
  await ensureMods(env);
  if (await atLimit(env, 'modClaim', user.id)) return fail(429, 'Too many claim requests today.');
  const b = await req.json().catch(() => ({}));
  const modId = String(b.mod || '').trim();
  const mod = await env.LAB_DB.prepare("SELECT id, name, repo FROM mods WHERE id = ? AND status = 'listed'").bind(modId).first();
  if (!mod) return fail(404, 'Mod not found.');
  const hasOwner = await env.LAB_DB.prepare('SELECT 1 FROM mod_devs WHERE mod_id = ? LIMIT 1').bind(mod.id).first();
  if (hasOwner) return fail(400, 'This mod already has a verified owner.');
  const existing = await env.LAB_DB.prepare("SELECT id FROM mod_owner_claims WHERE mod_id = ? AND user_id = ? AND status = 'pending'").bind(mod.id, user.id).first();
  if (existing) return fail(400, 'You already have a pending claim for this mod.');
  const note = String(b.note || '').trim().slice(0, 400);
  if (note.length < 5) return fail(400, 'Add a short note proving you are the developer (e.g. your GitHub username or link).');
  if (await limited(env, 'modClaim', user.id)) return fail(429, 'Too many claim requests today.');
  const now = Date.now();
  const token = `portwatch-claim-${Math.random().toString(36).slice(2, 8)}`;
  const id = `clm-${now.toString(36)}-${Math.random().toString(36).slice(2, 6)}`;
  await env.LAB_DB.prepare('INSERT INTO mod_owner_claims (id, mod_id, user_id, user_name, note, token, status, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?)')
    .bind(id, mod.id, user.id, user.name || user.id, note, token, 'pending', now).run();
  return json({ ok: true, id, token, status: 'pending' });
}

// /dashboard/ admin queue: pending submissions, needs-changes mods, and legacy ownership claims.
async function adminModsQueue(env) {
  await ensureMods(env);
  const [pending, claims, counts] = await env.LAB_DB.batch([
    env.LAB_DB.prepare(`SELECT m.id, m.name, m.repo, m.category, m.licence, m.status, m.nominated_by, m.reason, m.created_at,
        u.name AS submitter_name, mt.summary, mt.body, mt.repo_url, mt.forge, mt.icon_url, mt.banner_url, mt.gallery_json, mt.review_note
      FROM mods m LEFT JOIN users u ON u.id = m.nominated_by LEFT JOIN mod_meta mt ON mt.mod_id = m.id
      WHERE m.status IN ('pending', 'changes', 'nominated') ORDER BY m.created_at DESC LIMIT 100`),
    env.LAB_DB.prepare(`SELECT c.id, c.mod_id, c.user_id, c.user_name, c.note, c.token, c.status, c.created_at,
        m.name AS mod_name, m.repo AS mod_repo
      FROM mod_owner_claims c JOIN mods m ON m.id = c.mod_id
      WHERE c.status = 'pending' ORDER BY c.created_at DESC LIMIT 100`),
    env.LAB_DB.prepare(`SELECT status, COUNT(*) AS n FROM mods GROUP BY status`),
  ]);
  return json({
    at: Date.now(),
    counts: Object.fromEntries((counts.results || []).map((r) => [r.status, r.n])),
    submissions: (pending.results || []).map((m) => ({
      id: m.id, name: m.name, repo: m.repo, repoUrl: m.repo_url || `https://github.com/${m.repo}`, forge: m.forge || 'github',
      category: m.category, licence: m.licence || '', status: m.status, submitterId: m.nominated_by, submitterName: m.submitter_name || m.nominated_by || 'Unknown',
      summary: m.summary || m.reason || '', body: m.body || '', iconUrl: m.icon_url || '', bannerUrl: m.banner_url || '',
      gallery: (() => { try { return JSON.parse(m.gallery_json || '[]'); } catch { return []; } })(),
      reviewNote: m.review_note || '', createdAt: m.created_at,
    })),
    claims: (claims.results || []).map((c) => ({
      id: c.id, modId: c.mod_id, modName: c.mod_name, modRepo: c.mod_repo,
      userId: c.user_id, userName: c.user_name || c.user_id, note: c.note || '', token: c.token || '', createdAt: c.created_at,
    })),
  });
}

// Owner's ask, 2026-12-10: approving a mod submission or an ownership claim on the dashboard gives its developer the
// Mod Dev role on Fluxer right away, instead of a separate !claim mod-dev ticket. The role is MOD_DEV_ROLE_ID, else
// the server's role named "Mod Dev" (the same lookup as the bot's). A failed grant never undoes the approval: the
// answer says so, and staff can still give the role by hand.
let modDevRole = { id: null, at: 0 };
async function modDevRoleId(env) {
  if (env.MOD_DEV_ROLE_ID) return env.MOD_DEV_ROLE_ID;
  if (modDevRole.id && Date.now() - modDevRole.at < 3600e3) return modDevRole.id;
  const res = await fluxer(env, `/guilds/${env.FLUXER_GUILD_ID}/roles`);
  const want = ['moddev', 'moddeveloper', 'modder'];
  const id = res.ok && Array.isArray(res.body) ? res.body.find((r) => want.includes(String(r.name || '').toLowerCase().replace(/[^a-z]/g, '')))?.id : null;
  if (id) modDevRole = { id, at: Date.now() };
  return id || null;
}
async function grantModDev(env, userIds) {
  const ids = [...new Set(userIds.map(String).filter((u) => /^\d{5,30}$/.test(u)))];
  if (!ids.length) return { granted: [], failed: [] };
  let roleId;
  try { roleId = await modDevRoleId(env); } catch { roleId = null; }
  if (!roleId) return { granted: [], failed: ids, error: 'No Mod Dev role found on the server' };
  const granted = [], failed = [];
  for (const uid of ids) {
    try {
      const res = await fluxer(env, `/guilds/${env.FLUXER_GUILD_ID}/members/${uid}/roles/${roleId}`, { method: 'PUT' });
      (res.ok ? granted : failed).push(uid);
    } catch { failed.push(uid); }
  }
  return { granted, failed };
}

async function adminModReview(req, env) {
  await ensureMods(env);
  const b = await req.json().catch(() => ({}));
  const mod = await env.LAB_DB.prepare('SELECT * FROM mods WHERE id = ?').bind(String(b.id || '')).first();
  if (!mod) return fail(404, 'Mod not found.');
  const map = { approve: 'listed', changes: 'changes', reject: 'rejected', unlist: 'held' };
  const next = map[String(b.decision || '')];
  if (!next) return fail(400, 'decision must be approve, changes, reject or unlist');
  const note = String(b.note || '').trim().slice(0, 500) || null;
  const now = Date.now();
  await env.LAB_DB.batch([
    env.LAB_DB.prepare("UPDATE mods SET status = ?, listed_at = CASE WHEN ? = 'listed' THEN COALESCE(listed_at, ?) ELSE listed_at END WHERE id = ?")
      .bind(next, next, now, mod.id),
    env.LAB_DB.prepare(`INSERT INTO mod_meta (mod_id, review_note, updated_at) VALUES (?, ?, ?)
      ON CONFLICT(mod_id) DO UPDATE SET review_note = excluded.review_note, updated_at = excluded.updated_at`)
      .bind(mod.id, note, now),
  ]);
  let role;
  if (next === 'listed') {
    const devs = await env.LAB_DB.prepare('SELECT user_id FROM mod_devs WHERE mod_id = ?').bind(mod.id).all();
    role = await grantModDev(env, (devs.results || []).map((d) => d.user_id));
  }
  return json({ ok: true, id: mod.id, status: next, role });
}

async function adminClaimReview(req, env) {
  await ensureMods(env);
  const b = await req.json().catch(() => ({}));
  const claim = await env.LAB_DB.prepare("SELECT * FROM mod_owner_claims WHERE id = ? AND status = 'pending'").bind(String(b.id || '')).first();
  if (!claim) return fail(404, 'Pending claim not found.');
  const decision = String(b.decision || '');
  if (!['approve', 'reject'].includes(decision)) return fail(400, 'decision must be approve or reject');
  const now = Date.now();
  const stmts = [
    env.LAB_DB.prepare('UPDATE mod_owner_claims SET status = ?, reviewed_at = ? WHERE id = ?')
      .bind(decision === 'approve' ? 'approved' : 'rejected', now, claim.id),
  ];
  if (decision === 'approve') {
    stmts.push(
      env.LAB_DB.prepare('INSERT OR IGNORE INTO mod_devs (mod_id, user_id, name, at) VALUES (?, ?, ?, ?)')
        .bind(claim.mod_id, claim.user_id, claim.user_name || 'Developer', now),
      env.LAB_DB.prepare("UPDATE mod_owner_claims SET status = 'rejected', reviewed_at = ? WHERE mod_id = ? AND id != ? AND status = 'pending'")
        .bind(now, claim.mod_id, claim.id),
    );
  }
  await env.LAB_DB.batch(stmts);
  const role = decision === 'approve' ? await grantModDev(env, [claim.user_id]) : undefined;
  return json({ ok: true, id: claim.id, status: decision === 'approve' ? 'approved' : 'rejected', role });
}

// ---------- a mod developer's own comment (mods/, the open card) ----------
// Owner's ask, 2026-12-08: a mod's developer can write a comment (what it does, what changed, what's next) that
// shows with their Fluxer name and avatar when someone opens the mod's card. Only developers staff linked to the
// mod (!moddev, after a Mod Dev claim) can write one. Plain text only: no links and no files, so the catalogue
// never points at a download (owner: make it clear to every mod dev that links and files aren't allowed).
const MOD_COMMENT_MAX = 600;
// Anything that reads as a web address: a scheme, www., a word.tld, or a markdown link (a file name like ScriptHookVI.asi is fine).
const LINKISH = /(?:[a-z][a-z0-9+.-]*:\/\/|\bwww\.|\b[a-z0-9-]{2,}(?:\.[a-z0-9-]{2,})*\.(?:com|net|org|io|gg|xyz|app|dev|me|co|cc|to|st|ru|su|link|ly|zip|site|online|shop|store|info|biz|tk|top|lol|pw|fun|cloud|host|download|file|files|mega|nz|uk|de|fr|cn|tv|be|fm|sh|so|ai)\b|\[[^\]]*\]\([^)]*\))/i;
// The developer's Fluxer name and avatar, read again whenever they're linked or comment (best effort).
async function fluxerProfile(env, uid) {
  const r = await fluxer(env, `/users/${uid}`).catch(() => null);
  if (!r?.ok || !r.body) return null;
  const hash = r.body.avatar && /^[a-z0-9_]{1,64}$/i.test(r.body.avatar) ? r.body.avatar : null;
  return {
    name: String(r.body.global_name || r.body.username || '').slice(0, 40) || null,
    avatar: hash ? `https://fluxerusercontent.com/avatars/${uid}/${hash}.webp?size=96` : null,
    color: Number.isInteger(r.body.avatar_color) ? r.body.avatar_color : null,
  };
}
async function modComment(req, env, user) {
  await ensureMods(env);
  const b = await req.json().catch(() => ({}));
  const dev = await env.LAB_DB.prepare('SELECT d.mod_id FROM mod_devs d JOIN mods m ON m.id = d.mod_id WHERE d.mod_id = ? AND d.user_id = ?').bind(String(b.mod || ''), user.id).first();
  if (!dev) return fail(403, 'Only the mod\'s own developers can write here. Claim the Mod Dev role on Fluxer (!claim mod-dev) and staff link you to your mod.');
  const text = String(b.text ?? '').replace(/\r\n?/g, '\n').replace(/[\u0000-\u0009\u000b-\u001f\u007f​-‏‪-‮⁠-⁤﻿]/g, '').replace(/\n{3,}/g, '\n\n').trim();
  if (text.length > MOD_COMMENT_MAX) return fail(400, `Keep it under ${MOD_COMMENT_MAX} characters.`);
  if (LINKISH.test(text)) return fail(400, 'No links or files here, not even to your own repo: the Source button already links to it. Take the link out and send again.');
  if (await limited(env, 'modComment', user.id)) return fail(429, 'That\'s a lot of edits for one day. Try again tomorrow.');
  const p = await fluxerProfile(env, user.id);
  const now = Date.now();
  await env.LAB_DB.prepare(`UPDATE mod_devs SET comment = ?, comment_at = ?, name = COALESCE(?, name, ?),
      avatar = CASE WHEN ? = 1 THEN ? ELSE avatar END, color = CASE WHEN ? = 1 THEN ? ELSE color END WHERE mod_id = ? AND user_id = ?`)
    .bind(text || null, text ? now : null, p?.name || null, user.name, p ? 1 : 0, p?.avatar || null, p ? 1 : 0, p?.color ?? null, dev.mod_id, user.id).run();
  return json({ ok: true, comment: text || null, commentAt: text ? now : null });
}

// Top testers by points, for the bot's leaderboard in #results (owner's ask, 2026-11-30). Admin only, so the
// list of names stays inside the Fluxer server. Untrusted and banned testers are left out; ties go to more builds
// tested, then to whoever came first.
async function adminLeaderboard(req, env) {
  const limit = Math.min(25, Math.max(1, Number(new URL(req.url).searchParams.get('limit')) || 15));
  await ensureBans(env);
  const rows = await env.LAB_DB.prepare(`SELECT u.id, u.name, u.points, u.level,
      (SELECT COUNT(DISTINCT r.build_id) FROM reports r WHERE r.user_id = u.id AND r.flagged = 0) AS builds,
      (SELECT COUNT(*) FROM reports r WHERE r.user_id = u.id AND r.flagged = 0) AS reports,
      (SELECT COUNT(*) FROM reports r WHERE r.user_id = u.id AND r.flagged = 0 AND r.evidence > 0) AS evidence
    FROM users u
    WHERE u.untrusted = 0 AND u.points > 0 AND NOT EXISTS (SELECT 1 FROM bans b WHERE b.user_id = u.id)
    ORDER BY u.points DESC, builds DESC, u.first_seen ASC LIMIT ?`).bind(limit).all();
  const totals = await env.LAB_DB.prepare('SELECT COUNT(DISTINCT user_id) AS testers, COUNT(*) AS reports FROM reports WHERE flagged = 0').first();
  return json({
    testers: (rows.results || []).map((u) => ({ id: u.id, name: u.name, points: u.points, level: LEVELS[u.level]?.name || 'Visitor', builds: u.builds, reports: u.reports, evidence: u.evidence })),
    totals: { testers: totals?.testers || 0, reports: totals?.reports || 0 },
  });
}

async function publicUser(env, id) {
  const u = await env.LAB_DB.prepare('SELECT id, name, points, level FROM users WHERE id = ?').bind(id).first();
  if (!u) return fail(404, 'No Lab profile yet.');
  const r = await env.LAB_DB.prepare('SELECT COUNT(*) AS reports, COUNT(DISTINCT build_id) AS builds FROM reports WHERE user_id = ? AND flagged = 0').bind(id).first();
  return json({ name: u.name, points: u.points, level: LEVELS[u.level], reports: r?.reports || 0, builds: r?.builds || 0 }, 200, { 'Cache-Control': 'public, max-age=60' });
}

// ---------- public stats: GET /api/lab/stats/<build>, for the Stats button on each build card ----------
// Plain descriptive numbers: what testers reported in the last 30 days, as they typed it. No tester names or
// ids, and nothing about how reports are weighted or checked (owner's call, 2026-11-29). The trial score on
// the card stays the number to quote. Each answer is kept for 5 minutes, first in this isolate, then in the
// data centre's cache, so page views don't each read D1.
const STATS_TTL = 5 * 60e3;
const STATS_DAYS = 30;
const statsMemo = new Map(); // build id -> { body, at, status }

const finite = (v) => (v === '' || v == null || !Number.isFinite(+v) ? null : +v);
const round1 = (v) => (v == null || !Number.isFinite(v) ? null : Math.round(v * 10) / 10);
const stepOf = (k) => Math.max(0, LADDER.indexOf(k));
function quantile(sorted, q) {
  if (!sorted.length) return null;
  const i = (sorted.length - 1) * q, lo = Math.floor(i), hi = Math.ceil(i);
  return sorted[lo] + (sorted[hi] - sorted[lo]) * (i - lo);
}
function spread(values) {
  const s = values.filter((v) => v != null && Number.isFinite(v)).sort((a, b) => a - b);
  return { n: s.length, median: round1(quantile(s, 0.5)), p25: round1(quantile(s, 0.25)), p75: round1(quantile(s, 0.75)) };
}
const groupBy = (xs, keyOf) => xs.reduce((m, x) => { const k = keyOf(x); if (k != null) (m.get(k) || m.set(k, []).get(k)).push(x); return m; }, new Map());
const fpsOf = (d) => finite(d.log?.avg) ?? finite(d.fps?.avg);
const lowOf = (d) => finite(d.log?.low1) ?? finite(d.fps?.low);
const inWorld = (x) => stepOf(x.d.reached) >= stepOf('world');
// Version labels are typed by testers and shown to everyone, so a label is named only when it looks like a
// commit or a release number, or when at least two testers typed it. The rest are counted under "other".
const VERSION_LIKE = /^(?:[0-9a-f]{7,40}|v?\d+(?:\.\d+){0,3}(?:[-+.][0-9a-z]{1,12})?)$/i;

// One ray-tracing mode's reports (`list`: [{ user, at, evidence, version, d }]) as chart-ready numbers.
function summariseMode(list) {
  const furthest = new Map();
  for (const x of list) furthest.set(x.user, Math.max(furthest.get(x.user) ?? 0, stepOf(x.d.reached)));
  const world = list.filter(inWorld);
  const fpsRows = world.map((x) => ({ x, fps: fpsOf(x.d) })).filter((r) => r.fps > 0);
  const top = Math.max(0, ...fpsRows.map((r) => r.fps));
  const width = [1, 2, 5, 10, 20, 50].find((w) => Math.floor(top / w) + 1 <= 16) || 50;
  const bins = Array(Math.floor(top / width) + 1).fill(0);
  for (const r of fpsRows) bins[Math.floor(r.fps / width)] += 1;
  // The same frame rates in groups that start at the slowest report instead of 0, as narrow as fits 16 bars,
  // and end at 3 × the median: anything faster goes in the last bar, marked open (`openTop`, shown as "30+").
  // 2026-12-01: VIctory-NVIDIA's RT-on chart had 139 of 143 reports in one 50-fps bar, stretched by a few
  // reports at 50 to 500 fps. A new field, so a browser still running the old chart keeps reading `hist`.
  const low = fpsRows.length ? Math.min(...fpsRows.map((r) => r.fps)) : 0;
  const mid = quantile(fpsRows.map((r) => r.fps).sort((a, b) => a - b), 0.5) || 0;
  const cap = Math.max(low, Math.min(top, 3 * mid));
  const span = (w) => Math.floor(cap / w) - Math.floor(low / w) + 1;
  const binWidth = [1, 2, 5, 10, 20, 50].find((w) => span(w) <= 16) || 50;
  const first = Math.floor(low / binWidth);
  const groups = Array(span(binWidth)).fill(0);
  for (const r of fpsRows) groups[Math.min(groups.length - 1, Math.floor(r.fps / binWidth) - first)] += 1;
  const openTop = top >= (first + groups.length) * binWidth;
  const played = list.filter((x) => finite(x.d.minutes) > 0);
  const hours = played.reduce((s, x) => s + finite(x.d.minutes) / 60, 0);
  const crashes = played.reduce((s, x) => s + (finite(x.d.crashes) || 0), 0);
  const memory = (usedKey, outKey, capOf) => {
    const used = world.filter((x) => !x.d[outKey] && finite(x.d[usedKey]) > 0).map((x) => finite(x.d[usedKey]));
    const byCap = [...groupBy(world.filter((x) => x.d[outKey] || finite(x.d[usedKey]) > 0), (x) => capOf(x)).entries()]
      .map(([gb, xs]) => ({ gb, reports: xs.length, out: xs.filter((x) => x.d[outKey]).length, median: spread(xs.filter((x) => !x.d[outKey]).map((x) => finite(x.d[usedKey]))).median }))
      .sort((a, b) => a.gb - b.gb);
    return { ...spread(used), out: world.filter((x) => x.d[outKey]).length, answered: world.filter((x) => x.d[outKey] || finite(x.d[usedKey]) > 0).length, byCap };
  };
  const versions = [...groupBy(list, (x) => String(x.version || '').trim() || null).entries()].map(([v, xs]) => ({
    v, reports: xs.length, testers: new Set(xs.map((x) => x.user)).size, last: Math.floor(Math.max(...xs.map((x) => x.at)) / 36e5) * 36e5,
  }));
  const named = versions.filter((v) => VERSION_LIKE.test(v.v) || v.testers >= 2).sort((a, b) => b.last - a.last);
  const shown = named.slice(0, 8);
  return {
    testers: new Set(list.map((x) => x.user)).size,
    reports: list.length,
    hours: round1(hours),
    // How far it gets: testers by the furthest step they reached (their best report in this mode).
    ladder: LADDER.map((_, i) => [...furthest.values()].filter((s) => s === i).length),
    fps: {
      ...spread(fpsRows.map((r) => r.fps)),
      low: spread(world.map((x) => lowOf(x.d))).median,
      hist: { width, counts: bins },
      groups: { width: binWidth, start: first * binWidth, counts: groups, openTop },
      byCard: [...groupBy(fpsRows, (r) => r.x.d.rig?.gpu || null).entries()]
        .map(([card, rs]) => ({ card, n: rs.length, median: spread(rs.map((r) => r.fps)).median }))
        .sort((a, b) => b.n - a.n || b.median - a.median).slice(0, 12),
      daily: [...groupBy(fpsRows, (r) => new Date(r.x.at).toISOString().slice(0, 10)).entries()]
        .map(([day, rs]) => ({ day, n: rs.length, median: spread(rs.map((r) => r.fps)).median }))
        .sort((a, b) => (a.day < b.day ? -1 : 1)),
    },
    crashes: { total: crashes, sessions: played.length, crashFree: played.filter((x) => !finite(x.d.crashes)).length, perHour: hours > 0 ? Math.round((crashes / hours) * 100) / 100 : null },
    vram: memory('vramUsed', 'vramOut', (x) => finite(x.d.rig?.gpuVram)),
    ram: memory('ramUsed', 'ramOut', (x) => finite(x.d.rig?.ram)),
    picture: PICTURE_STEPS.map((p) => world.filter((x) => finite(x.d.picture) === p.v).length),
    features: Object.fromEntries(FEATURES.map((f) => [f.key, [1, 0.5, 0].map((v) => world.filter((x) => finite(x.d.features?.[f.key]) === v).length)])),
    evidence: [0, 1, 2, 3].map((e) => list.filter((x) => x.evidence === e).length),
    versions: { shown, other: list.length - shown.reduce((s, v) => s + v.reports, 0) },
  };
}

// Graphics cards with frame rates in both RT modes, most reports in the thinner mode first. The two modes are
// mostly tested on different PCs (budget cards tend to leave RT off), so their own medians aren't like for like:
// on 2026-12-01 Whiplash-NVIDIA's RT-off median was 8 fps to RT on's 15 because most RT-off testers had 8-10 GB
// cards that ran out of video memory, while RTX 5070s and 5070 Tis ran both modes at the same speed.
function sameCards(list) {
  const byCard = (on) => groupBy(list.filter((x) => (x.rt === 'on') === on && inWorld(x)).map((x) => ({ card: x.d.rig?.gpu || null, fps: fpsOf(x.d) })).filter((r) => r.fps > 0), (r) => r.card);
  const off = byCard(false), on = byCard(true);
  const side = (rs) => ({ n: rs.length, median: spread(rs.map((r) => r.fps)).median });
  return [...off.keys()].filter((c) => on.has(c)).map((card) => ({ card, off: side(off.get(card)), on: side(on.get(card)) }))
    .sort((a, b) => Math.min(b.off.n, b.on.n) - Math.min(a.off.n, a.on.n) || b.off.n + b.on.n - (a.off.n + a.on.n)).slice(0, 8);
}

function summariseBuild(build, rows, at) {
  const list = rows.map((r) => {
    let d = {};
    try { d = JSON.parse(r.data) || {}; } catch { /* an unreadable report is skipped below */ }
    return { user: r.user_id, rt: r.rt, at: r.at, evidence: r.evidence, version: r.version, d };
  // Only reports that meet the current testing rule, the same ones the scores use: reports sent under the
  // first "1440p native" rule (before 2026-11-29 22:58 UTC) made the Stats view count ~3× the card's testers.
  }).filter((x) => x.d.reached && checkReport({ ...x.d, at: x.at, evidence: x.evidence }, at).ok);
  return {
    build: { id: build.id, name: build.name, status: build.status }, at, days: STATS_DAYS,
    totals: { testers: new Set(list.map((x) => x.user)).size, reports: list.length },
    modes: { off: summariseMode(list.filter((x) => x.rt !== 'on')), on: summariseMode(list.filter((x) => x.rt === 'on')) },
    sameCards: sameCards(list),
    // The latest reports, without who sent them; times are rounded down to the hour.
    recent: list.slice(0, 15).map((x) => ({
      at: Math.floor(x.at / 36e5) * 36e5, gpu: x.d.rig?.gpu || null, cpu: x.d.rig?.cpu || null, rt: x.rt,
      reached: x.d.reached, fps: inWorld(x) ? round1(fpsOf(x.d)) : null, low: inWorld(x) ? round1(lowOf(x.d)) : null,
    })),
  };
}

const statsReply = ({ body, at, status }, source) => new Response(body, {
  status,
  headers: {
    'Content-Type': 'application/json; charset=utf-8',
    'Cache-Control': `public, max-age=${Math.max(1, Math.ceil((at + STATS_TTL - Date.now()) / 1000))}`,
    'X-Lab-Cache': source,
  },
});

async function buildStats(req, env, ctx, id) {
  if (!/^[a-z0-9-]{1,40}$/.test(id)) return fail(404, 'No such build.');
  const fresh = (m) => m && Date.now() - m.at < STATS_TTL;
  if (fresh(statsMemo.get(id))) return statsReply(statsMemo.get(id), 'memo');
  const cache = globalThis.caches?.default;
  const key = new Request(new URL(`/api/lab/stats/${id}`, req.url).toString());
  try {
    const hit = cache && await cache.match(key);
    if (hit) {
      const m = { body: await hit.text(), status: hit.status };
      m.at = Number(JSON.parse(m.body).at);
      if (fresh(m)) { statsMemo.set(id, m); return statsReply(m, 'cache'); }
    }
  } catch { /* a cache problem must not stop the answer */ }
  const at = Date.now();
  const build = await env.LAB_DB.prepare("SELECT id, name, status FROM builds WHERE id = ? AND status IN ('testing', 'held', 'retired')").bind(id).first();
  let result;
  if (!build) result = { body: JSON.stringify({ error: 'No stats for that build.', at }), at, status: 404 };
  else {
    // The same reports the score uses: every report (none are flagged since 2026-12-01), but not those from testers
    // staff marked untrusted (they count 0 there). Until 2026-12-01 flagged reports were left out, so this
    // view showed far fewer testers and frame rates than the build's card (GTA6-Engine: 25 testers to 35, and
    // 1 RT-off frame rate where 8 testers had reached the game world).
    const rows = await env.LAB_DB.prepare(`SELECT r.user_id, r.rt, r.at, r.evidence, r.version, r.data FROM reports r JOIN users u ON u.id = r.user_id
      WHERE r.build_id = ? AND r.at >= ? AND u.untrusted = 0 ORDER BY r.at DESC LIMIT 5000`).bind(id, at - STATS_DAYS * DAY).all();
    result = { body: JSON.stringify(summariseBuild(build, rows.results || [], at)), at, status: 200 };
  }
  if (statsMemo.size > 200) statsMemo.clear();
  statsMemo.set(id, result);
  if (cache) ctx.waitUntil(cache.put(key, statsReply(result, 'cache')).catch(() => {}));
  return statsReply(result, 'fresh');
}

// ---------- public samples: GET /api/lab/samples, for the fps estimator (fps/) ----------
// Every build open for testing, each ray-tracing mode: one row per tester (their latest report, as the scores
// count them), with the PC and what they got. Plain descriptive numbers like the Stats view: no names, ids or
// times, the rows sorted by hardware so their order says nothing either, and nothing about how the scores weight
// reports. The same reports the scores use: the testing rule (checkReport), no testers staff marked untrusted, and
// identical-to-the-last-digit copies from different accounts kept once. The estimator (assets/js/fps-estimate.js)
// does the rest in the browser, so anyone can check its numbers against these rows. Kept 10 minutes, like Stats.
// Row: [gpu, cpu, ram, os, reached, fps, low, flags], gpu and cpu indexing `gpus` and `cpus` (cpu -1 when the
// processor isn't in the tables; cards that aren't are left out, as nothing can be compared with them), os 0 unknown
// / 1 Windows / 2 Linux, reached a LADDER index, fps and low null below "In the world", flags = evidence (0-3) |
// 4 ran out of video memory | 8 ran out of RAM.
const SAMPLES_TTL = 10 * 60e3;
let samplesMemo = null;

function sampleRows(rows, at) {
  const latest = new Map();
  for (const r of rows) {
    let d = null;
    try { d = JSON.parse(r.data); } catch { continue; }
    if (!d?.reached || !checkReport({ ...d, at: r.at, evidence: r.evidence }, at).ok) continue;
    const key = `${r.user_id}|${r.build_id}|${r.rt}`;
    if (!latest.has(key) || latest.get(key).at < r.at) latest.set(key, { ...r, d });
  }
  const copies = new Set();
  const gpus = [], cpus = [], gi = new Map(), ci = new Map();
  const slot = (list, map, name) => { if (!map.has(name)) { map.set(name, list.length); list.push(name); } return map.get(name); };
  const builds = new Map();
  for (const x of latest.values()) {
    const { d } = x;
    const gpu = findGpu(d.rig?.gpu);
    if (!gpu) continue;
    const world = inWorld({ d }) && fpsOf(d) > 0;
    if (world) {
      const key = [x.build_id, x.rt, d.fps?.avg, d.fps?.low, d.fps?.max, d.ramUsed, d.vramUsed, d.minutes, d.crashes, d.picture].join('|');
      if (copies.has(key)) continue;
      copies.add(key);
    }
    const cpu = findCpu(d.rig?.cpu);
    const os = osFamily(d.rig?.os ?? x.rig_os);
    const row = [
      slot(gpus, gi, gpu.name), cpu ? slot(cpus, ci, cpu.name) : -1,
      Math.round(finite(d.rig?.ram) || 0), os === 'Windows' ? 1 : os === 'Linux' ? 2 : 0, stepOf(d.reached),
      world ? round1(fpsOf(d)) : null, world ? round1(lowOf(d)) : null,
      Math.min(3, Math.max(0, Math.round(x.evidence || 0))) | (d.vramOut ? 4 : 0) | (d.ramOut ? 8 : 0),
    ];
    const b = builds.get(x.build_id) || builds.set(x.build_id, { off: [], on: [] }).get(x.build_id);
    b[x.rt === 'on' ? 'on' : 'off'].push(row);
  }
  const order = (a, b) => a[0] - b[0] || a[1] - b[1] || a[2] - b[2] || (a[5] ?? -1) - (b[5] ?? -1) || a[4] - b[4];
  for (const b of builds.values()) { b.off.sort(order); b.on.sort(order); }
  return { gpus, cpus, builds };
}

async function samples(req, env, ctx) {
  const fresh = (m) => m && Date.now() - m.at < SAMPLES_TTL;
  const reply = ({ body, at }, source) => new Response(body, {
    headers: {
      'Content-Type': 'application/json; charset=utf-8',
      'Cache-Control': `public, max-age=${Math.max(1, Math.ceil((at + SAMPLES_TTL - Date.now()) / 1000))}`,
      'X-Lab-Cache': source,
    },
  });
  if (fresh(samplesMemo)) return reply(samplesMemo, 'memo');
  const cache = globalThis.caches?.default;
  const key = new Request(new URL('/api/lab/samples', req.url).toString());
  try {
    const hit = cache && await cache.match(key);
    if (hit) {
      const m = { body: await hit.text() };
      m.at = Number(JSON.parse(m.body).at);
      if (fresh(m)) { samplesMemo = m; return reply(m, 'cache'); }
    }
  } catch { /* a cache problem must not stop the answer */ }
  const at = Date.now();
  const open = await env.LAB_DB.prepare("SELECT id, name FROM builds WHERE status = 'testing'").all();
  const names = new Map((open.results || []).map((b) => [b.id, b.name]));
  // Page by id, like admin/export: about 6,000 reports in 30 days on 2026-12-06.
  const rows = [];
  for (let after = 0, i = 0; i < 25; i++) {
    const page = await env.LAB_DB.prepare(`SELECT r.id, r.user_id, r.build_id, r.rt, r.at, r.evidence, r.data, g.os AS rig_os
      FROM reports r JOIN users u ON u.id = r.user_id LEFT JOIN rigs g ON g.id = r.rig_id
      WHERE r.at >= ? AND r.id > ? AND u.untrusted = 0 AND r.build_id IN (SELECT id FROM builds WHERE status = 'testing')
      ORDER BY r.id LIMIT 2000`).bind(at - STATS_DAYS * DAY, after).all();
    const got = page.results || [];
    rows.push(...got);
    if (got.length < 2000) break;
    after = got[got.length - 1].id;
  }
  const { gpus, cpus, builds } = sampleRows(rows, at);
  // Every build open for testing, reports or not, so an "Estimate my fps" pill on a brand-new build still finds it.
  const body = JSON.stringify({
    at, days: STATS_DAYS, gpus, cpus,
    builds: [...names].map(([id, name]) => ({ id, name, modes: builds.get(id) || { off: [], on: [] } })),
  });
  samplesMemo = { body, at };
  if (cache) ctx.waitUntil(cache.put(key, reply(samplesMemo, 'cache')).catch(() => {}));
  return reply(samplesMemo, 'fresh');
}

// ---------- admin (the GitHub Action, the bot and the owner) ----------

async function adminExport(req, env) {
  const url = new URL(req.url);
  const since = Date.now() - 30 * DAY;
  const after = Number(url.searchParams.get('after') || 0);
  // Reports from before 2026-12-01 don't keep their PC's system (Windows / Linux) themselves; it comes from the
  // PC they were sent from (null once that PC is deleted).
  const page = await env.LAB_DB.prepare(`SELECT r.id, r.user_id, r.build_id, r.at, r.data, r.evidence, g.os AS rig_os
    FROM reports r LEFT JOIN rigs g ON g.id = r.rig_id WHERE r.at >= ? AND r.id > ? ORDER BY r.id LIMIT 2000`).bind(since, after).all();
  const reports = (page.results || []).map((r) => {
    const d = JSON.parse(r.data);
    return { ...d, rig: { ...(d.rig || {}), os: d.rig?.os ?? r.rig_os ?? null }, id: r.id, user: r.user_id, build: r.build_id, at: r.at, evidence: r.evidence };
  });
  const out = { reports, next: reports.length === 2000 ? reports[reports.length - 1].id : null };
  if (!after) {
    const users = await env.LAB_DB.prepare('SELECT id, joined_at, reliability, untrusted, staff FROM users WHERE id IN (SELECT DISTINCT user_id FROM reports WHERE at >= ?)').bind(since).all();
    out.users = Object.fromEntries((users.results || []).map((u) => [u.id, { joinedAt: u.joined_at, reliability: u.reliability, untrusted: Boolean(u.untrusted), staff: Boolean(u.staff) }]));
    const b = await env.LAB_DB.prepare('SELECT id, name, repo, effort_id, status, testing_at FROM builds').all();
    out.builds = b.results || [];
  }
  return json(out);
}

// The bot's fallback route to Fluxer (2026-11-30: from Railway, Fluxer's API timed out while Cloudflare reached
// it fine). Admin token only, and only the calls the bot makes, in this server.
const PROXY_OK = [
  ['GET', /^\/gateway\/bot$/], ['GET', /^\/channels\/\d+\/messages\/\d+$/], ['POST', /^\/channels\/\d+\/messages$/],
  ['DELETE', /^\/channels\/\d+\/messages\/\d+$/], ['PUT', /^\/channels\/\d+\/messages\/\d+\/reactions\/[^/]+\/@me$/],
  // Automod: wiping a spam bot's messages a channel at a time.
  ['POST', /^\/channels\/\d+\/messages\/bulk-delete$/],
  ['POST', /^\/users\/@me\/channels$/], ['GET', /^\/guilds\/\d+\/members\/\d+$/], ['PATCH', /^\/guilds\/\d+\/members\/\d+$/],
  // The leaderboard in #results: find the channel and the bot's own last board, then edit or repost it. Roles: to find the helpers'.
  ['GET', /^\/users\/@me$/], ['GET', /^\/guilds\/\d+\/channels$/], ['GET', /^\/guilds\/\d+\/roles$/], ['GET', /^\/channels\/\d+\/messages\?limit=\d+$/], ['PATCH', /^\/channels\/\d+\/messages\/\d+$/],
];
async function adminFluxer(req, env) {
  const b = await req.json().catch(() => ({}));
  const method = String(b.method || 'GET').toUpperCase(), path = String(b.path || '');
  if (!PROXY_OK.some(([m, re]) => m === method && re.test(path))) return fail(400, 'Not a call the bot makes.');
  if (path.startsWith('/guilds/') && !path.startsWith(`/guilds/${env.FLUXER_GUILD_ID}/`)) return fail(400, 'Only this server.');
  try {
    const res = await fluxer(env, path, { method, ...(b.body != null ? { body: JSON.stringify(b.body) } : {}) });
    return json({ status: res.status, body: res.body ?? null });
  } catch (e) {
    // Fluxer didn't answer in time (its API was slow on and off on 2026-11-30): say so instead of crashing.
    return json({ status: 504, body: { message: `Fluxer didn't answer: ${e.name || e.message}` } });
  }
}

// What's actually in #evidence (last 100 messages): image sizes and types, whether a report used it, and,
// from reports since 2026-11-30, why screenshots were refused. For working out why screenshots don't count.
async function adminEvidence(env) {
  const res = await fluxer(env, `/channels/${env.LAB_EVIDENCE_CHANNEL}/messages?limit=100`);
  if (!res.ok) return fail(502, `Fluxer answered ${res.status}`);
  const used = new Set(((await env.LAB_DB.prepare('SELECT message_id FROM evidence_used').all()).results || []).map((r) => r.message_id));
  const messages = (Array.isArray(res.body) ? res.body : []).map((m) => ({
    at: m.timestamp, author: m.author?.id, used: used.has(String(m.id)),
    files: (m.attachments || []).map((a) => ({ w: a.width ?? null, h: a.height ?? null, type: a.content_type || null, bytes: a.size ?? null, ext: String(a.filename || '').split('.').pop().slice(0, 8) })),
  }));
  const refused = await env.LAB_DB.prepare(`SELECT json_extract(data, '$.shot.why') AS why, json_extract(data, '$.shot.size') AS size, COUNT(*) AS n
    FROM reports WHERE json_extract(data, '$.shot') IS NOT NULL GROUP BY why, size ORDER BY n DESC LIMIT 50`).all();
  return json({ messages, shotResults: refused.results || [] });
}

// Reports are no longer flagged (owner, 2026-12-01: genuine testers mustn't lose their reports' points; a wild
// report just counts for less in the score). Until then the scoring run flagged reports far from the rest and
// took their points: zeroed them at first, then held them on the row. liftAllFlags gives every flagged report its
// points back: the row's own, or, for a zeroed one, the plain-report points of that time (POINTS.report) plus
// its evidence bonus. Inside the subquery the bare column names are the report's (SQLite looks inward first).
const RESTORE = 'CASE WHEN points > 0 THEN points ELSE ? + CASE WHEN evidence >= 2 THEN ? WHEN evidence >= 1 THEN ? ELSE 0 END END';
// Returns how many reports it lifted and whose they were (their points changed, so they're relevelled).
async function liftAllFlags(env) {
  const n = (await env.LAB_DB.prepare('SELECT COUNT(*) AS n FROM reports WHERE flagged = 1').first())?.n || 0;
  if (!n) return { n: 0, users: [] };
  const owners = (await env.LAB_DB.prepare('SELECT DISTINCT user_id FROM reports WHERE flagged = 1').all()).results || [];
  const binds = [POINTS.report, POINTS.log, POINTS.screenshot];
  await env.LAB_DB.batch([
    env.LAB_DB.prepare(`UPDATE users SET points = points + COALESCE((SELECT SUM((${RESTORE}) + bonus) FROM reports WHERE reports.user_id = users.id AND flagged = 1), 0), updated_at = ?
      WHERE id IN (SELECT user_id FROM reports WHERE flagged = 1)`).bind(...binds, Date.now()),
    env.LAB_DB.prepare(`UPDATE reports SET flagged = 0, points = ${RESTORE}, data = json_remove(data, '$.flagWhy') WHERE flagged = 1`).bind(...binds),
  ]);
  return { n, users: owners.map((o) => o.user_id) };
}

// Takes one chunk of the aggregation run's results (at most 40 testers, to stay inside D1's per-request query limit):
// each tester's reliability. liftAll (the run's first call) lifts any flag still standing (liftAllFlags).
// Until 2026-12-08 it also relevelled every tester in the chunk, one by one, which took the hourly levels job
// past its 40-minute limit at ~4,000 testers. Levels don't use reliability (since 2026-12-01) and every route
// that changes what they do use (reports, evidence, points, specs, grants, staff) relevels the tester itself,
// so only testers whose flags were just lifted are relevelled here.
// The accuracy bonus (+POINTS.accurate for a report close to everyone else's) is no longer paid since 2026-12-01,
// even if a run from an older copy of the engine still sends `accurate`; bonuses already paid stay.
async function adminApply(req, env) {
  const b = await req.json().catch(() => ({}));
  const entries = Object.entries(b.users || {}).slice(0, 40);
  const lifted = b.liftAll ? await liftAllFlags(env) : { n: 0, users: [] };
  const stmts = [];
  for (const [id, u] of entries) {
    stmts.push(env.LAB_DB.prepare('UPDATE users SET reliability = ?, updated_at = ? WHERE id = ?').bind(Math.max(0.05, Math.min(1.5, Number(u.reliability) || 1)), Date.now(), id));
  }
  for (let i = 0; i < stmts.length; i += 90) await env.LAB_DB.batch(stmts.slice(i, i + 90));
  for (const id of lifted.users) await relevel(env, id);
  return json({ ok: true, users: entries.length, lifted: lifted.n });
}

// The owner's switches: open, hold, reject or retire a build, add one by hand, mark a tester untrusted
// or staff (Trusted Tester at least, full weight from day one), or mark a report as checked by staff (evidence 3).
async function adminAction(req, env) {
  const b = await req.json().catch(() => ({}));
  const now = Date.now();
  if (b.action === 'build') {
    if (!/^[a-z0-9-]{1,40}$/.test(b.id || '')) return fail(400, 'id must be a slug');
    await ensureSource(env);
    // source: left out keeps the old text, "" clears it.
    await env.LAB_DB.prepare(`INSERT INTO builds (id, name, repo, source, effort_id, exe_name, status, created_at, testing_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)
      ON CONFLICT(id) DO UPDATE SET name = CASE WHEN excluded.name = excluded.id THEN builds.name ELSE excluded.name END, repo = COALESCE(excluded.repo, builds.repo), source = COALESCE(excluded.source, builds.source), effort_id = COALESCE(excluded.effort_id, builds.effort_id),
        exe_name = COALESCE(excluded.exe_name, builds.exe_name), status = excluded.status, testing_at = CASE WHEN excluded.status = 'testing' THEN COALESCE(builds.testing_at, excluded.testing_at) ELSE builds.testing_at END`)
      .bind(b.id, b.name || b.id, b.repo || null, b.source == null ? null : String(b.source).trim().slice(0, 200), b.effortId || null, b.exeName || null, b.status || 'testing', now, now).run();
    // repo: left out keeps the old link, "" removes it (2026-12-03: Darner's only copy left was on a site that
    // hands out the leaked game files, so it has no link).
    if (b.repo === '') await env.LAB_DB.prepare('UPDATE builds SET repo = NULL WHERE id = ?').bind(b.id).run();
    // Who nominated it, so staff can deal with a joke nomination they've just rejected.
    const by = await env.LAB_DB.prepare('SELECT b.nominated_by AS id, u.name FROM builds b LEFT JOIN users u ON u.id = b.nominated_by WHERE b.id = ?').bind(b.id).first();
    return json({ ok: true, nominatedBy: by?.id ? { id: by.id, name: by.name } : null });
  }
  // A mod by hand (the bot's !mod and !modcat): { id, status?: listed | nominated | held | rejected, category?, name? }.
  // A mod put on the shelves by staff, skipping nomination and endorsements: { repo, category, status? }.
  // Still public GitHub repositories with an open-source licence only.
  if (b.action === 'mod-add') {
    await ensureMods(env);
    // A full link to Codeberg, Codefloe or GitLab: { repo: "https://codefloe.com/owner/name", category, name?, summary?, licence? }.
    const forged = /^https?:\/\//i.test(String(b.repo || '').trim()) ? parseForgeRepo(b.repo) : null;
    if (forged && forged.forge !== 'github') return modAddForge(env, b, forged, now);
    const repo = String(b.repo || '').trim().replace(/^https?:\/\/github\.com\//i, '').replace(/\.git$|\/$/g, '');
    if (!/^[A-Za-z0-9_.-]{1,39}\/[A-Za-z0-9_.-]{1,100}$/.test(repo)) return fail(400, 'repo must be owner/name');
    const category = String(b.category || '');
    if (!MOD_CATEGORY_KEYS.includes(category)) return fail(400, `category must be one of ${MOD_CATEGORY_KEYS.join(', ')}`);
    const status = String(b.status || 'listed');
    if (!['listed', 'nominated'].includes(status)) return fail(400, 'status must be listed or nominated');
    const dupe = await env.LAB_DB.prepare('SELECT id, status FROM mods WHERE lower(repo) = lower(?)').bind(repo).first();
    if (dupe) return fail(400, `Already there as "${dupe.id}" (${dupe.status}): use the mod action.`);
    const gh = await githubRepo(env, repo);
    if (gh?.down) return fail(503, 'GitHub isn\'t answering right now.');
    if (!gh || gh.private) return fail(400, 'There\'s no public GitHub repository at that address.');
    const spdx = gh.license === undefined ? null : gh.license?.spdx_id || '';
    const name = String(gh.full_name || repo).split('/')[1].slice(0, 40);
    let id = slug(name) || slug(repo);
    if (await env.LAB_DB.prepare('SELECT 1 FROM mods WHERE id = ?').bind(id).first()) id = slug(repo.replace('/', '-'));
    await env.LAB_DB.prepare('INSERT INTO mods (id, name, repo, category, licence, status, nominated_by, reason, created_at, listed_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)')
      .bind(id, name, gh.full_name || repo, category, spdx || null, status, null, 'Added by staff.', now, status === 'listed' ? now : null).run();
    return json({ ok: true, id, status, category });
  }
  // The builds a mod's developer says it works on: { id, builds: ['cnf', …] } replaces the list ([] clears it).
  if (b.action === 'mod-claims') {
    await ensureMods(env);
    const mod = await env.LAB_DB.prepare('SELECT id FROM mods WHERE id = ?').bind(String(b.id || '')).first();
    if (!mod) return fail(404, 'No mod with that id.');
    const want = [...new Set((Array.isArray(b.builds) ? b.builds : []).map(String))];
    const known = want.length ? (await env.LAB_DB.prepare(`SELECT id FROM builds WHERE id IN (${want.map(() => '?').join(',')})`).bind(...want).all()).results.map((r) => r.id) : [];
    const unknown = want.filter((x) => !known.includes(x));
    if (unknown.length) return fail(400, `No Lab build with the id ${unknown.join(', ')}.`);
    await env.LAB_DB.batch([
      env.LAB_DB.prepare('DELETE FROM mod_claims WHERE mod_id = ?').bind(mod.id),
      ...known.map((id) => env.LAB_DB.prepare('INSERT INTO mod_claims (mod_id, build_id, at) VALUES (?, ?, ?)').bind(mod.id, id, now)),
    ]);
    return json({ ok: true, id: mod.id, builds: known });
  }
  // A mod's developer: { id, user, remove?: true, clear?: true }. Links them (their comment box appears on the
  // mod's open card); remove unlinks them and drops their comment; clear only empties the comment.
  if (b.action === 'mod-dev') {
    await ensureMods(env);
    const mod = await env.LAB_DB.prepare('SELECT id, name FROM mods WHERE id = ?').bind(String(b.id || '')).first();
    if (!mod) return fail(404, 'No mod with that id.');
    const uid = String(b.user || '').replace(/\D/g, '');
    if (!/^\d{5,30}$/.test(uid)) return fail(400, 'user must be a Fluxer user id');
    if (b.remove) {
      const r = await env.LAB_DB.prepare('DELETE FROM mod_devs WHERE mod_id = ? AND user_id = ?').bind(mod.id, uid).run();
      if (!r.meta?.changes) return fail(404, 'They aren\'t linked to that mod.');
      return json({ ok: true, id: mod.id, removed: true });
    }
    if (b.clear) {
      const r = await env.LAB_DB.prepare('UPDATE mod_devs SET comment = NULL, comment_at = NULL WHERE mod_id = ? AND user_id = ?').bind(mod.id, uid).run();
      if (!r.meta?.changes) return fail(404, 'They aren\'t linked to that mod.');
      return json({ ok: true, id: mod.id, cleared: true });
    }
    const p = await fluxerProfile(env, uid);
    const known = await env.LAB_DB.prepare('SELECT name FROM users WHERE id = ?').bind(uid).first();
    await env.LAB_DB.prepare(`INSERT INTO mod_devs (mod_id, user_id, name, avatar, color, at) VALUES (?, ?, ?, ?, ?, ?)
      ON CONFLICT(mod_id, user_id) DO UPDATE SET name = COALESCE(excluded.name, mod_devs.name), avatar = excluded.avatar, color = excluded.color`)
      .bind(mod.id, uid, p?.name || known?.name || null, p?.avatar || null, p?.color ?? null, now).run();
    return json({ ok: true, id: mod.id, name: mod.name, dev: p?.name || known?.name || uid, signedIn: Boolean(known) });
  }
  if (b.action === 'mod') {
    await ensureMods(env);
    const mod = await env.LAB_DB.prepare('SELECT * FROM mods WHERE id = ?').bind(String(b.id || '')).first();
    if (!mod) return fail(404, 'No mod with that id.');
    const status = b.status == null ? mod.status : String(b.status);
    if (!['listed', 'nominated', 'held', 'rejected'].includes(status)) return fail(400, 'status must be listed, nominated, held or rejected');
    const category = b.category == null ? mod.category : String(b.category);
    if (!MOD_CATEGORY_KEYS.includes(category)) return fail(400, `category must be one of ${MOD_CATEGORY_KEYS.join(', ')}`);
    const name = b.name ? String(b.name).trim().slice(0, 40) : mod.name;
    await env.LAB_DB.prepare('UPDATE mods SET status = ?, category = ?, name = ?, listed_at = CASE WHEN ? = \'listed\' THEN COALESCE(listed_at, ?) ELSE listed_at END WHERE id = ?')
      .bind(status, category, name, status, now, mod.id).run();
    // also: extra categories, replacing the old ones ([] clears them). Left out keeps them.
    let also;
    if (Array.isArray(b.also)) {
      also = [...new Set(b.also.map(String))].filter((k) => k !== category);
      const bad = also.filter((k) => !MOD_CATEGORY_KEYS.includes(k));
      if (bad.length) return fail(400, `also must be from ${MOD_CATEGORY_KEYS.join(', ')}`);
      await env.LAB_DB.batch([
        env.LAB_DB.prepare('DELETE FROM mod_also WHERE mod_id = ?').bind(mod.id),
        ...also.map((k) => env.LAB_DB.prepare('INSERT INTO mod_also (mod_id, category) VALUES (?, ?)').bind(mod.id, k)),
      ]);
    }
    // summary: staff's own short card text for a mod nobody has claimed yet ("" clears it, so the card falls back to
    // the repo's README). Its developer can still rewrite it from My mods once they own it.
    let summary;
    if (typeof b.summary === 'string') {
      summary = b.summary.trim().slice(0, 220) || null;
      await env.LAB_DB.prepare(`INSERT INTO mod_meta (mod_id, summary) VALUES (?, ?)
        ON CONFLICT(mod_id) DO UPDATE SET summary = excluded.summary`).bind(mod.id, summary).run();
    }
    // body: staff's full description for the mod's page (markdown, same 8000 limit as a dev's own; "" clears it).
    let body;
    if (typeof b.body === 'string') {
      body = b.body.replace(/\r\n?/g, '\n').trim().slice(0, 8000) || null;
      await env.LAB_DB.prepare(`INSERT INTO mod_meta (mod_id, body) VALUES (?, ?)
        ON CONFLICT(mod_id) DO UPDATE SET body = excluded.body`).bind(mod.id, body).run();
    }
    const by =mod.nominated_by ? await env.LAB_DB.prepare('SELECT id, name FROM users WHERE id = ?').bind(mod.nominated_by).first() : null;
    return json({ ok: true, id: mod.id, status, category, also, summary, body: body === undefined ? undefined : Boolean(body), nominatedBy: by ? { id: by.id, name: by.name } : null });
  }
  if (b.action === 'untrust' || b.action === 'trust') {
    await env.LAB_DB.prepare('UPDATE users SET untrusted = ?, updated_at = ? WHERE id = ?').bind(b.action === 'untrust' ? 1 : 0, now, String(b.user)).run();
    return json({ ok: true, level: (await relevel(env, String(b.user)))?.level });
  }
  if (b.action === 'staff' || b.action === 'unstaff') {
    const r = await env.LAB_DB.prepare('UPDATE users SET staff = ?, updated_at = ? WHERE id = ?').bind(b.action === 'staff' ? 1 : 0, now, String(b.user)).run();
    if (!r.meta?.changes) return fail(404, 'No Lab profile with that id: they need to sign in to the Lab once.');
    return json({ ok: true, level: (await relevel(env, String(b.user)))?.level });
  }
  // A level by hand: { user, level: 0-4 or tester | trusted | veteran | lead | none }. They keep at least that
  // level (and its Fluxer roles) until it's taken back with "none"; untrusted testers still drop to Tester.
  if (b.action === 'grant') {
    const want = String(b.level ?? '').toLowerCase();
    const lv = /^\d$/.test(want) ? Number(want) : want === 'none' ? 0 : LEVELS.findIndex((L) => L.key === want || L.name.toLowerCase() === want);
    if (!(lv >= 0 && lv < LEVELS.length)) return fail(400, 'Level must be tester, trusted, veteran, lead or none.');
    const u = await env.LAB_DB.prepare('SELECT id FROM users WHERE id = ?').bind(String(b.user)).first();
    if (!u) return fail(404, 'No Lab profile with that id: they need to sign in to the Lab once.');
    await ensureGrants(env);
    if (lv > 0) await env.LAB_DB.prepare('INSERT OR REPLACE INTO grants (user_id, level, reason, at) VALUES (?, ?, ?, ?)').bind(u.id, lv, String(b.reason || '').slice(0, 200) || null, now).run();
    else await env.LAB_DB.prepare('DELETE FROM grants WHERE user_id = ?').bind(u.id).run();
    return json({ ok: true, granted: LEVELS[lv].name, level: (await relevel(env, u.id))?.level });
  }
  // Who flagged what: { action: flags, since } (ms; the last day if left out). Names aren't unique, so a ban needs
  // the id (2026-12-08, after two testers flagged ten builds offline).
  if (b.action === 'flags') {
    await ensureFlags(env);
    const rows = await env.LAB_DB.prepare('SELECT f.build_id AS build, f.user_id AS user, u.name, u.level, u.staff, u.untrusted, f.reason, f.note, f.at FROM flags f LEFT JOIN users u ON u.id = f.user_id WHERE f.at >= ? ORDER BY f.at DESC LIMIT 200').bind(Number(b.since) || now - DAY).all();
    return json({ ok: true, flags: rows.results || [] });
  }
  // The Lab's ban list: { action: ban | unban, user, reason, by }. A ban also marks them untrusted, so their
  // existing reports stop counting and they keep at most the Tester role; unban leaves that (use !trust).
  if (b.action === 'ban' || b.action === 'unban') {
    const uid = String(b.user || '').replace(/\D/g, '');
    if (!uid) return fail(400, 'Say who: a user id or mention.');
    await ensureBans(env);
    memberMemo.delete(uid);
    if (b.action === 'unban') {
      // Fluxer lifting its ban only lifts the ban it caused, not one staff placed with !labban.
      const r = await env.LAB_DB.prepare(`DELETE FROM bans WHERE user_id = ?${b.by === 'fluxer' ? " AND by = 'fluxer'" : ''}`).bind(uid).run();
      return json({ ok: true, removed: r.meta?.changes || 0 });
    }
    await env.LAB_DB.prepare('INSERT OR REPLACE INTO bans (user_id, reason, by, at) VALUES (?, ?, ?, ?)').bind(uid, String(b.reason || '').slice(0, 200) || null, String(b.by || 'staff').slice(0, 40), now).run();
    const had = await env.LAB_DB.prepare('UPDATE users SET untrusted = 1, updated_at = ? WHERE id = ?').bind(now, uid).run();
    return json({ ok: true, hadProfile: Boolean(had.meta?.changes), level: had.meta?.changes ? (await relevel(env, uid))?.level : null });
  }
  // Removing a report (a tester filed it under the wrong build, say): its points go back, its screenshot is
  // free to back another report, and the tester's level is worked out again.
  if (b.action === 'deletereport') {
    const r = await env.LAB_DB.prepare('SELECT id, user_id, build_id, rig_id, rt, points, bonus, flagged FROM reports WHERE id = ?').bind(Number(b.report)).first();
    if (!r) return fail(404, 'No report with that number.');
    const back = r.flagged ? 0 : (r.points || 0) + (r.bonus || 0);
    await ensureLogPrints(env);
    await env.LAB_DB.batch([
      env.LAB_DB.prepare('DELETE FROM reports WHERE id = ?').bind(r.id),
      env.LAB_DB.prepare('DELETE FROM evidence_used WHERE report_key = ?').bind(`${r.user_id}|${r.build_id}|${r.rt}`),
      env.LAB_DB.prepare('DELETE FROM log_prints WHERE report_key = ?').bind(logKey(r.user_id, r.build_id, r.rig_id, r.rt)),
      env.LAB_DB.prepare('UPDATE users SET points = MAX(0, points - ?), updated_at = ? WHERE id = ?').bind(back, now, r.user_id),
    ]);
    return json({ ok: true, report: r.id, build: r.build_id, user: r.user_id, pointsRemoved: back, level: (await relevel(env, r.user_id))?.level });
  }
  // Moving a report to another build, points and evidence kept: { report, to }. First used 2026-11-30 when
  // Whiplash split into Whiplash-AMD and Whiplash-NVIDIA. The report's saved buildCreatedAt stays as it was,
  // so a report made before the new build existed still passes checkReport.
  if (b.action === 'movereport') {
    const r = await env.LAB_DB.prepare('SELECT id, user_id, build_id, rig_id, rt FROM reports WHERE id = ?').bind(Number(b.report)).first();
    if (!r) return fail(404, 'No report with that number.');
    const to = await env.LAB_DB.prepare("SELECT id FROM builds WHERE id = ? AND status IN ('testing', 'held')").bind(String(b.to || '')).first();
    if (!to) return fail(400, 'Move it to a build that is being tested or on hold.');
    if (to.id === r.build_id) return fail(400, 'It\'s already under that build.');
    const clash = await env.LAB_DB.prepare('SELECT id FROM reports WHERE user_id = ? AND build_id = ? AND rig_id = ? AND rt = ?').bind(r.user_id, to.id, r.rig_id, r.rt).first();
    if (clash) return fail(409, `That tester already has report ${clash.id} for ${to.id} from the same PC and RT mode.`);
    const oldKey = `${r.user_id}|${r.build_id}|${r.rt}`;
    await ensureLogPrints(env);
    await env.LAB_DB.batch([
      env.LAB_DB.prepare('UPDATE log_prints SET report_key = ? WHERE report_key = ?').bind(logKey(r.user_id, to.id, r.rig_id, r.rt), logKey(r.user_id, r.build_id, r.rig_id, r.rt)),
      env.LAB_DB.prepare("UPDATE reports SET build_id = ?, data = json_set(data, '$.build', ?) WHERE id = ?").bind(to.id, to.id, r.id),
      // Screenshot keys have no PC in them, so one still backing another report on the old build stays put.
      env.LAB_DB.prepare('UPDATE evidence_used SET report_key = ? WHERE report_key = ? AND NOT EXISTS (SELECT 1 FROM reports WHERE user_id = ? AND build_id = ? AND rt = ?)')
        .bind(`${r.user_id}|${to.id}|${r.rt}`, oldKey, r.user_id, r.build_id, r.rt),
    ]);
    return json({ ok: true, report: r.id, from: r.build_id, to: to.id });
  }
  // The bot's warnings: { action: warn, user, reason, by } → { count } in the last WARN_DAYS days and the new warning's
  // id; warnings → the list; clearwarns → removes them all; unwarn { id, user } → removes that one (an automod case
  // undone by staff or overturned on appeal).
  if (b.action === 'warn' || b.action === 'warnings' || b.action === 'clearwarns' || b.action === 'unwarn') {
    const uid = String(b.user || '').replace(/\D/g, '');
    if (!uid) return fail(400, 'Say who: a user id or mention.');
    await ensureWarnings(env);
    const since = now - WARN_DAYS * DAY;
    if (b.action === 'clearwarns') {
      const r = await env.LAB_DB.prepare('DELETE FROM warnings WHERE user_id = ?').bind(uid).run();
      return json({ ok: true, removed: r.meta?.changes || 0 });
    }
    let id = null;
    if (b.action === 'unwarn') {
      const r = await env.LAB_DB.prepare('DELETE FROM warnings WHERE id = ? AND user_id = ?').bind(Number(b.id) || 0, uid).run();
      if (!r.meta?.changes) return fail(404, 'No such warning.');
    }
    if (b.action === 'warn') {
      const r = await env.LAB_DB.prepare('INSERT INTO warnings (user_id, reason, by, at) VALUES (?, ?, ?, ?)').bind(uid, String(b.reason || 'No reason given').slice(0, 300), String(b.by || 'automod').slice(0, 40), now).run();
      id = r.meta?.last_row_id ?? null;
    }
    const list = await env.LAB_DB.prepare('SELECT reason, by, at FROM warnings WHERE user_id = ? AND at >= ? ORDER BY at DESC LIMIT 50').bind(uid, since).all();
    return json({ ok: true, id, count: (list.results || []).length, days: WARN_DAYS, warnings: list.results || [] });
  }
  // Banned words: { action: bannedwords } → the list; { action: banword, word, warn, by } adds or updates one;
  // { action: unbanword, word } removes it. Every answer carries the whole list, so the bot can use it at once.
  if (b.action === 'bannedwords' || b.action === 'banword' || b.action === 'unbanword') {
    await ensureBannedWords(env);
    let changed = 0;
    if (b.action !== 'bannedwords') {
      const word = bannedKey(b.word);
      const core = word.replace(/^\*|\*$/g, '');
      if (!core || /\*/.test(core)) return fail(400, 'Give one word or phrase. A * goes only at its start or end.');
      if (b.action === 'unbanword') {
        // "slur" also finds "slur*" and "*slur*", so staff don't need to remember how it was added.
        const r = await env.LAB_DB.prepare('DELETE FROM banned_words WHERE word IN (?, ?, ?, ?)').bind(core, `${core}*`, `*${core}`, `*${core}*`).run();
        changed = r.meta?.changes || 0;
        if (!changed) return fail(404, 'That word isn\'t on the list.');
      } else {
        if ((core.match(/[\p{L}\p{N}]/gu) || []).length < 2) return fail(400, 'A banned word needs at least 2 letters or digits.');
        if (word.length > 60) return fail(400, 'Keep it under 60 characters.');
        const n = await env.LAB_DB.prepare('SELECT COUNT(*) AS n FROM banned_words').first();
        if ((n?.n || 0) >= BANNED_MAX) return fail(400, `The list is full (${BANNED_MAX} words). Remove some first.`);
        await env.LAB_DB.prepare('INSERT OR REPLACE INTO banned_words (word, warn, by, at) VALUES (?, ?, ?, ?)').bind(word, b.warn === false || b.warn === 0 ? 0 : 1, String(b.by || 'staff').slice(0, 40), now).run();
        changed = 1;
      }
    }
    const list = await env.LAB_DB.prepare('SELECT word, warn, by, at FROM banned_words ORDER BY word').all();
    return json({ ok: true, changed, words: (list.results || []).map((w) => ({ word: w.word, warn: Boolean(w.warn), by: w.by, at: w.at })) });
  }
  if (b.action === 'verify') {
    await env.LAB_DB.prepare('UPDATE reports SET evidence = 3 WHERE id = ?').bind(Number(b.report)).run();
    return json({ ok: true });
  }
  return fail(400, 'Unknown action');
}

// The owner's private dashboard (dashboard/, which only ever runs on this PC through tools/serve.ps1) reads
// this with the admin token. Browsers may only call it from those two local addresses.
const DASHBOARD_ORIGINS = ['http://localhost:8080', 'http://localhost:8081'];
function dashboardCors(req) {
  const origin = req.headers.get('Origin');
  if (!DASHBOARD_ORIGINS.includes(origin)) return { Vary: 'Origin' };
  return { 'Access-Control-Allow-Origin': origin, 'Access-Control-Allow-Methods': 'GET, POST, OPTIONS', 'Access-Control-Allow-Headers': 'Authorization, Content-Type', 'Access-Control-Max-Age': '86400', Vary: 'Origin' };
}

async function adminStats(req, env) {
  const now = Date.now();
  const since = now - 30 * DAY;
  const db = env.LAB_DB;
  const [levels, joined, rigs, perDay, perBuild, top, recent, totals, queue] = await db.batch([
    db.prepare('SELECT level, COUNT(*) AS n, SUM(untrusted) AS untrusted, SUM(staff) AS staff FROM users GROUP BY level'),
    db.prepare('SELECT CAST(first_seen / 86400000 AS INTEGER) AS day, COUNT(*) AS n FROM users WHERE first_seen >= ? GROUP BY day ORDER BY day').bind(since),
    db.prepare('SELECT COUNT(*) AS rigs, COUNT(DISTINCT user_id) AS owners FROM rigs'),
    db.prepare('SELECT CAST(at / 86400000 AS INTEGER) AS day, build_id, rt, COUNT(*) AS n FROM reports WHERE at >= ? GROUP BY day, build_id, rt ORDER BY day').bind(since),
    db.prepare(`SELECT b.id, b.name, b.status, b.testing_at, b.repo, b.nominated_by, (SELECT name FROM users n WHERE n.id = b.nominated_by) AS nominator, COUNT(r.id) AS reports, COUNT(DISTINCT r.user_id) AS testers,
        COALESCE(SUM(CASE WHEN r.evidence = 0 THEN 1 ELSE 0 END), 0) AS ev0, COALESCE(SUM(CASE WHEN r.evidence = 1 THEN 1 ELSE 0 END), 0) AS ev1,
        COALESCE(SUM(CASE WHEN r.evidence = 2 THEN 1 ELSE 0 END), 0) AS ev2, COALESCE(SUM(CASE WHEN r.evidence = 3 THEN 1 ELSE 0 END), 0) AS ev3,
        MAX(r.at) AS last, COALESCE(SUM(r.flagged), 0) AS flagged, COALESCE(SUM(CASE WHEN r.rt = 'on' THEN 1 ELSE 0 END), 0) AS rt_on,
        COALESCE(SUM(CASE WHEN u.untrusted = 1 THEN 1 ELSE 0 END), 0) AS untrusted, COALESCE(SUM(CASE WHEN u.joined_at > ? THEN 1 ELSE 0 END), 0) AS new_accounts,
        (SELECT COUNT(*) FROM endorsements e WHERE e.build_id = b.id) AS endorsements
      FROM builds b LEFT JOIN reports r ON r.build_id = b.id LEFT JOIN users u ON u.id = r.user_id
      WHERE b.status IN ('testing', 'held', 'nominated') GROUP BY b.id ORDER BY b.status = 'testing' DESC, last DESC`).bind(now - 2 * DAY),
    db.prepare(`SELECT u.id, u.name, u.points, u.level, u.untrusted, u.staff, u.joined_at,
        (SELECT COUNT(*) FROM reports r WHERE r.user_id = u.id) AS reports, (SELECT COUNT(*) FROM reports r WHERE r.user_id = u.id AND r.flagged = 1) AS flagged
      FROM users u ORDER BY u.points DESC, reports DESC LIMIT 15`),
    db.prepare(`SELECT r.id, r.at, r.build_id, r.rt, r.evidence, r.points, r.bonus, r.flagged, r.data, u.id AS uid, u.name, u.level, u.untrusted, u.staff, u.joined_at
      FROM reports r JOIN users u ON u.id = r.user_id ORDER BY r.at DESC LIMIT 40`),
    db.prepare('SELECT (SELECT COUNT(*) FROM users) AS users, (SELECT COUNT(*) FROM reports) AS reports, (SELECT COUNT(*) FROM reports WHERE flagged = 1) AS flagged, (SELECT COUNT(DISTINCT user_id) FROM reports) AS reporters'),
    db.prepare('SELECT COUNT(*) AS n FROM role_queue'),
  ]);
  // The trial scores and the scoring run's own flags, from the deployed data/community.json.
  let community = null;
  try { community = await env.ASSETS.fetch(new Request(new URL('/data/community.json', req.url))).then((r) => (r.ok ? r.json() : null)); } catch { /* shown as unknown */ }
  const t = totals.results?.[0] || {};
  const byLevel = LEVELS.map((L) => (levels.results || []).find((r) => r.level === L.level) || { n: 0, untrusted: 0, staff: 0 });
  relRef.at = 0; // read it fresh for the dashboard
  return {
    at: now,
    reliabilityReference: await reliabilityReference(env), // the typical active tester's reliability (levels used it until 2026-12-01)
    levels: LEVELS.map((L) => L.name),
    testers: {
      total: t.users || 0, reporters: t.reporters || 0, byLevel: byLevel.map((r) => r.n || 0),
      untrusted: byLevel.reduce((s, r) => s + (r.untrusted || 0), 0), staff: byLevel.reduce((s, r) => s + (r.staff || 0), 0),
      newPerDay: (joined.results || []).map((r) => ({ day: r.day * DAY, n: r.n })),
      rigs: rigs.results?.[0]?.rigs || 0, withRig: rigs.results?.[0]?.owners || 0,
    },
    reports: { total: t.reports || 0, flagged: t.flagged || 0, perDay: (perDay.results || []).map((r) => ({ day: r.day * DAY, build: r.build_id, rt: r.rt, n: r.n })) },
    roleQueue: queue.results?.[0]?.n || 0,
    community: community ? { updated: community.updated, totals: community.totals } : null,
    builds: (perBuild.results || []).map((b) => {
      const c = community?.builds?.[b.id];
      return {
        id: b.id, name: b.name, status: b.status, testingAt: b.testing_at, reports: b.reports, testers: b.testers,
        evidence: [b.ev0, b.ev1, b.ev2, b.ev3], last: b.last, flagged: b.flagged, rtOn: b.rt_on, untrusted: b.untrusted,
        newAccounts: b.new_accounts, endorsements: b.endorsements,
        score: c?.lab?.score ?? null, rt: c?.rt ?? null, burst: Boolean(c?.burst), scoredTesters: c?.testers ?? null,
      };
    }),
    top: (top.results || []).map((u) => ({ id: u.id, name: u.name, points: u.points, level: u.level, untrusted: Boolean(u.untrusted), staff: Boolean(u.staff), joinedAt: u.joined_at, reports: u.reports, flagged: u.flagged })),
    recent: (recent.results || []).map((r) => {
      let d = {};
      try { d = JSON.parse(r.data) || {}; } catch { /* keep the row */ }
      return {
        id: r.id, at: r.at, build: r.build_id, rt: r.rt, evidence: r.evidence, points: r.points + r.bonus, flagged: Boolean(r.flagged),
        user: { id: r.uid, name: r.name, level: r.level, untrusted: Boolean(r.untrusted), staff: Boolean(r.staff), joinedAt: r.joined_at },
        gpu: d.rig?.gpu || null, cpu: d.rig?.cpu || null, reached: d.reached || null, minutes: d.minutes ?? null, crashes: d.crashes ?? null,
        fps: d.log?.avg ?? d.fps?.avg ?? null, low: d.log?.low1 ?? d.fps?.low ?? null, log: Boolean(d.log), version: d.version || '', note: d.note || '',
      };
    }),
  };
}

export async function onRequest(context) {
  const { request: req, env, params } = context;
  const path = (params.path || []).join('/');
  const method = req.method;
  if (!env.LAB_DB) return fail(503, 'The Lab is not set up yet.');
  try {
    if (path === 'login' && method === 'GET') return login(req, env);
    if (path === 'callback' && method === 'GET') return callback(req, env);
    if (path === 'logout' && method === 'POST') {
      const res = json({ ok: true }, 200, { 'Set-Cookie': setCookie('pwlab', '', 0) });
      res.headers.append('Set-Cookie', hintCookie(false));
      return res;
    }
    if (path === 'me' && method === 'GET') return me(req, env);
    if (path === 'builds' && method === 'GET') return await cachedList(req, env, context, 'builds', builds);
    if (path === 'mods' && method === 'GET') return await cachedList(req, env, context, 'mods', modsList);
    if (path.startsWith('user/') && method === 'GET') return publicUser(env, path.slice(5).replace(/\D/g, ''));
    if (path.startsWith('stats/') && method === 'GET') return buildStats(req, env, context, path.slice(6));
    if (path === 'samples' && method === 'GET') return samples(req, env, context);
    if (['admin/stats', 'admin/mods-queue', 'admin/mod-review', 'admin/claim-review'].includes(path)) {
      // Cross-origin from the local dashboard (localhost:8080/8081), so every answer carries its CORS headers.
      const cors = dashboardCors(req);
      if (method === 'OPTIONS') return new Response(null, { status: 204, headers: cors });
      if (!isAdmin(req, env)) return json({ error: 'Not allowed' }, 401, cors);
      try {
        let res;
        if (path === 'admin/stats' && method === 'GET') res = json(await adminStats(req, env), 200, cors);
        else if (path === 'admin/mods-queue' && method === 'GET') res = await adminModsQueue(env);
        else if (path === 'admin/mod-review' && method === 'POST') res = await dropLists(req, await adminModReview(req, env));
        else if (path === 'admin/claim-review' && method === 'POST') res = await dropLists(req, await adminClaimReview(req, env));
        else return json({ error: 'Not found' }, 404, cors);
        const out = new Response(res.body, res);
        for (const [k, v] of Object.entries(cors)) out.headers.set(k, v);
        return out;
      } catch (err) {
        return json({ error: 'Something went wrong on our side.', detail: String(err?.message || err).slice(0, 200) }, 500, cors);
      }
    }
    if (path.startsWith('admin/')) {
      if (!isAdmin(req, env)) return fail(401, 'Not allowed');
      if (path === 'admin/export' && method === 'GET') return adminExport(req, env);
      if (path === 'admin/apply' && method === 'POST') return adminApply(req, env);
      if (path === 'admin/roles' && method === 'POST') return json(await syncRoles(env, 8));
      if (path === 'admin/evidence' && method === 'GET') return adminEvidence(env);
      if (path === 'admin/leaderboard' && method === 'GET') return adminLeaderboard(req, env);
      if (path === 'admin/fluxer' && method === 'POST') return adminFluxer(req, env);
      if (path === 'admin/action' && method === 'POST') return await dropLists(req, await adminAction(req, env));
      return fail(404, 'Not found');
    }
    if (method === 'POST') {
      if (badOrigin(req, env)) return fail(403, 'Forms must be sent from the Lab page.');
      const user = await currentUser(req, env);
      if (!user) return fail(401, 'Sign in first.');
      const banned = await banReason(env, user.id);
      if (banned !== null) return fail(403, `You're banned from the PortWatch Lab${banned ? ` (${banned})` : ''}, so you can't send anything.`);
      // Modrinth-style open mod creator actions (detached from Fluxer roles & server membership).
      if (path === 'mod-submit') return await dropLists(req, await modSubmit(req, env, user));
      if (path === 'mod-edit') return await dropLists(req, await modEdit(req, env, user));
      if (path === 'mod-release') return await dropLists(req, await modRelease(req, env, user));
      if (path === 'mod-claim') return await dropLists(req, await modClaim(req, env, user));
      if (path === 'mod-like') return await dropLists(req, await modLike(req, env, user));
      if (!(await stillMember(env, user.id))) return fail(403, `Only members of the PortWatch Lab server on Fluxer can send anything${env.LAB_INVITE_URL ? `. Join here: ${env.LAB_INVITE_URL}` : '.'}`);
      if (path === 'rig') return saveRig(req, env, user, context);
      if (path === 'report') return await dropLists(req, await submitReport(req, env, user, context));
      if (path === 'nominate') return await dropLists(req, await nominate(req, env, user, context));
      if (path === 'endorse') return await dropLists(req, await endorse(req, env, user, context));
      if (path === 'unendorse') return await dropLists(req, await unendorse(req, env, user));
      if (path === 'flag') return flagBuild(req, env, user, context);
      if (path === 'mod-nominate') return await dropLists(req, await modNominate(req, env, user, context));
      if (path === 'mod-endorse') return await dropLists(req, await modEndorse(req, env, user, context, false));
      if (path === 'mod-unendorse') return await dropLists(req, await modEndorse(req, env, user, context, true));
      if (path === 'mod-works') return await dropLists(req, await modWorks(req, env, user));
      if (path === 'mod-flag') return modFlag(req, env, user, context);
      if (path === 'mod-comment') return await dropLists(req, await modComment(req, env, user));
    }
    return fail(404, 'Not found');
  } catch (err) {
    return fail(500, 'Something went wrong on our side.', { detail: String(err?.message || err).slice(0, 200) });
  }
}
