// Mods catalogue repo info: node scripts/update-mods.mjs
// Run every 2 hours by .github/workflows/mods.yml. Reads the mods testers have listed or nominated from the Lab API
// (public GET /api/lab/mods), asks GitHub about each repository (description, stars, last commit, licence,
// language, topics, latest release, the README's first paragraph) and writes data/mods.json, which the homepage's
// Mods shelf and the mods/ page read. Testers' likes and "worked on this port" answers are copied in as they
// stood, so the homepage needs no API call; the mods/ page reads them live.
//
// Any public repository, licensed or not (owner, 2026-12-08): cards show the licence, "Custom licence" when GitHub
// can't name it, or "No licence". A deleted repository is hidden and an archived one marked. Stars are kept per day for 35 days, for "Trending" (stars gained
// in the last 7 days) and the Pick of the week. Repo text is untrusted: the pages escape everything.
import { readFile, writeFile } from 'node:fs/promises';
import { MOD_STALE_DAYS } from '../assets/js/mods-shared.js';

const SITE = process.env.LAB_SITE || 'https://portwatch-vi.xyz';
const OUT = 'data/mods.json';
const DAY = 864e5;
const HISTORY_DAYS = 35;
const headers = {
  'User-Agent': 'PortWatchMods',
  Accept: 'application/vnd.github+json',
  ...(process.env.GITHUB_TOKEN ? { Authorization: `Bearer ${process.env.GITHUB_TOKEN}` } : {}),
};

const today = new Date().toISOString().slice(0, 10);
// The ISO week, e.g. 2026-W50: the Pick of the week stays put until the next one.
function isoWeek(d = new Date()) {
  const t = new Date(Date.UTC(d.getUTCFullYear(), d.getUTCMonth(), d.getUTCDate()));
  const day = t.getUTCDay() || 7;
  t.setUTCDate(t.getUTCDate() + 4 - day);
  const y = t.getUTCFullYear();
  const w = Math.ceil(((t - Date.UTC(y, 0, 1)) / DAY + 1) / 7);
  return `${y}-W${String(w).padStart(2, '0')}`;
}

async function gh(path, accept) {
  const res = await fetch(`https://api.github.com${path}`, { headers: accept ? { ...headers, Accept: accept } : headers, signal: AbortSignal.timeout(15000) });
  if (res.status === 404 || res.status === 451) return { gone: true };
  if (!res.ok) throw new Error(`GitHub ${res.status} on ${path}`);
  return accept?.includes('raw') ? res.text() : res.json();
}

// The README's first real paragraph as plain text: no badges, images, HTML, headings, code or tables.
export function readmeLead(md, max = 260) {
  const text = String(md || '')
    .replace(/<!--[\s\S]*?-->/g, '')
    .replace(/```[\s\S]*?```/g, '\n\n')
    .replace(/<[^>]+>/g, ' ')
    .replace(/!\[[^\]]*\]\([^)]*\)/g, '')
    .replace(/\[!\[[^\]]*\]\([^)]*\)\]\([^)]*\)/g, '')
    .replace(/\[\s*\]\([^)]*\)/g, '') // badges whose image was already taken out
    .replace(/&(nbsp|middot|bull|#\d+);/g, ' ');
  for (const block of text.split(/\n\s*\n/)) {
    const lines = block.split('\n').map((l) => l.trim()).filter(Boolean);
    if (!lines.length || lines.every((l) => /^(#|\||>|[-*_=]{3,}$|\[.*\]:)/.test(l))) continue;
    const raw = lines.filter((l) => !/^(#|\|)/.test(l)).join(' ');
    // A row of links (a table of contents, "Install · Docs · Discord") isn't a description.
    const linked = [...raw.matchAll(/\[([^\]]+)\]\([^)]*\)/g)].reduce((n, m) => n + m[1].length, 0);
    const letters = raw.replace(/\[([^\]]+)\]\([^)]*\)/g, '$1').replace(/[^\p{L}\p{N}]+/gu, '').length;
    if (letters && linked / letters > 0.6) continue;
    const para = raw
      .replace(/\[([^\]]+)\]\([^)]*\)/g, '$1')
      .replace(/[*_`~]+/g, '')
      .replace(/^[-+*]\s+|^\d+\.\s+/, '')
      .replace(/\s+/g, ' ').trim();
    if (para.length < 40 || /^https?:\/\//.test(para)) continue;
    return para.length > max ? `${para.slice(0, max - 1).replace(/\s+\S*$/, '')}…` : para;
  }
  return '';
}

async function repoInfo(repo) {
  const r = await gh(`/repos/${repo}`);
  if (r.gone) return { gone: true };
  const [readme, release] = await Promise.all([
    gh(`/repos/${repo}/readme`, 'application/vnd.github.raw').catch(() => ''),
    gh(`/repos/${repo}/releases/latest`).catch(() => null),
  ]);
  return {
    fullName: r.full_name,
    description: String(r.description || '').slice(0, 300),
    lead: typeof readme === 'string' ? readmeLead(readme) : '',
    stars: r.stargazers_count || 0,
    forks: r.forks_count || 0,
    pushedAt: r.pushed_at || null,
    createdAt: r.created_at || null,
    licence: r.license?.spdx_id === 'NOASSERTION' ? 'Custom licence' : r.license?.spdx_id || 'No licence',
    language: r.language || null,
    topics: (r.topics || []).slice(0, 6),
    homepage: /^https:\/\//.test(r.homepage || '') ? r.homepage : null,
    archived: Boolean(r.archived),
    release: release && !release.gone && release.tag_name ? { tag: String(release.tag_name).slice(0, 40), at: release.published_at } : null,
  };
}

const old = await readFile(OUT, 'utf8').then(JSON.parse).catch(() => ({ mods: [], waiting: [], history: {} }));
let api;
try {
  const res = await fetch(`${SITE}/api/lab/mods`, { headers: { 'User-Agent': 'PortWatchMods' }, signal: AbortSignal.timeout(20000) });
  if (!res.ok) throw new Error(`HTTP ${res.status}`);
  api = await res.json();
} catch (err) {
  console.log(`The Lab API didn't answer (${err.message}); keeping ${OUT} as it is.`);
  process.exit(0);
}

const oldById = Object.fromEntries([...(old.mods || []), ...(old.waiting || [])].map((m) => [m.id, m]));
const history = {};
const mods = [];
const waiting = [];
let failures = 0;
for (const m of api.mods || []) {
  let info;
  try { info = await repoInfo(m.repo); } catch (err) {
    failures += 1;
    console.log(`${m.repo}: ${err.message}; keeping the last details.`);
    info = oldById[m.id]?.gh || null;
    // Details saved before licences were shown as words (2026-12-08).
    if (info && !info.gone) info = { ...info, licence: info.licence === 'NOASSERTION' ? 'Custom licence' : info.licence || 'No licence' };
  }
  const entry = {
    id: m.id, name: m.name, repo: info?.fullName || m.repo, category: m.category, also: m.also || [],
    listedAt: m.listedAt ? new Date(m.listedAt).toISOString() : null, createdAt: new Date(m.createdAt).toISOString(),
    likes: m.likes, works: m.works, endorsePoints: m.endorsePoints, gh: info && !info.gone ? info : null,
  };
  if (info?.gone) entry.hidden = 'gone';
  if (m.status === 'nominated') { waiting.push(entry); continue; }
  // Stars per day, the last HISTORY_DAYS days, for Trending.
  const h = { ...(old.history?.[m.id] || {}) };
  if (entry.gh) h[today] = entry.gh.stars;
  for (const d of Object.keys(h)) if (Date.parse(d) < Date.now() - HISTORY_DAYS * DAY) delete h[d];
  history[m.id] = h;
  const weekAgo = new Date(Date.now() - 7 * DAY).toISOString().slice(0, 10);
  const base = Object.keys(h).sort().find((d) => d >= weekAgo);
  entry.trending = entry.gh && base ? Math.max(0, entry.gh.stars - h[base]) : 0;
  entry.stale = Boolean(entry.gh?.pushedAt && Date.now() - Date.parse(entry.gh.pushedAt) > MOD_STALE_DAYS * DAY);
  mods.push(entry);
}

// Pick of the week: the shown mod that gained the most stars this week (then the most liked, then the most
// starred), chosen once per ISO week and kept while it stays on the shelves.
const shown = mods.filter((m) => !m.hidden && !m.gh?.archived && !m.stale);
const week = isoWeek();
let pick = old.pick?.week === week && shown.some((m) => m.id === old.pick.id) ? old.pick : null;
if (!pick && shown.length) {
  const best = [...shown].sort((a, b) => b.trending - a.trending || b.likes - a.likes || (b.gh?.stars || 0) - (a.gh?.stars || 0))[0];
  pick = { id: best.id, week };
}

const out = { updated: new Date().toISOString(), pick, testers: api.testers || 0, mods, waiting, history };
// Only write when something besides the time changed, so a quiet run makes no commit.
const same = JSON.stringify({ ...old, updated: null }) === JSON.stringify({ ...out, updated: null });
if (!same) await writeFile(OUT, `${JSON.stringify(out, null, 1)}\n`);
console.log(`${mods.length} listed (${shown.length} on the shelves), ${waiting.length} waiting, ${failures} GitHub failures. ${same ? 'No change.' : `Wrote ${OUT}.`}`);
