// The mods catalogue page (mods/index.html). Repo details come from data/mods.json (scripts/update-mods.mjs, every
// 2 hours); what testers do (listing, likes, "worked on" answers, endorsements) comes live from the Lab API, which
// wins where the two differ. Signed-in testers can like a mod, say whether it worked on a build open in the Lab,
// and, as Trusted Testers, endorse or flag. Repo text is untrusted, so everything is escaped.
// Clicking a card opens it: the full details, every port answer, and the comments of the mod's own developers
// with their Fluxer avatar. A developer staff linked to the mod (!moddev) writes theirs there, plain text only.
import { MOD_CATEGORIES, MOD_FLAG_REASONS, modCategory, modCats, modVerdict } from './mods-shared.js';
import { MOD_ICON, catIcon, modShown, byTrending, compact, modBlurb, modVerdicts, boardRank } from './mods-shelf.js';

const $ = (s, el = document) => el.querySelector(s);
const $$ = (s, el = document) => [...el.querySelectorAll(s)];
const esc = (s) => String(s ?? '').replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]));

// Basic markdown for a mod's full description, written by its dev or staff. Everything is escaped
// first, so raw HTML never gets through; only these tags are added back: headings, bold, italic,
// inline code, code blocks, lists, rules and http(s) links.
// Notice under the description box in the submit and edit forms: the syntax mdBlock draws, as chips.
const MD_HINT = `<span class="md-hint"><span class="md-hint-lead">Markdown works on your mod's page:</span>${
  ['# Heading', '**bold**', '*italic*', '- list', '1. steps', '`code`', '[link](https://…)'].map((t) => `<code>${esc(t)}</code>`).join('')}</span>`;
// Image tips shared by the submit and edit forms. Measured 2026-12-10 at 1440 px: cards show the banner
// at 16:9 with category/version pills on the top corners; the mod page shows it at about 2.25:1 (max
// 360 px tall), cutting about a tenth off the top and bottom; list view is about 1.25:1, cutting the sides.
const IMAGE_TIPS = `
          <b>Image size &amp; cropping tips:</b>
          <ul style="margin:5px 0 0;padding-left:18px;display:grid;gap:3px">
            <li><b>Banner:</b> <code>1280×720</code> or <code>1920×1080</code> (16:9). Cards show all of it, with the category and version pills over the <b>top-left and top-right corners</b>. Your mod's page shows a wider strip, cutting about a <b>tenth off the top and bottom</b>, and list view cuts the <b>sides</b>. Keep logos and text in the <b>middle</b> of the image.</li>
            <li><b>Icon:</b> <code>256×256</code> (1:1 square) with ~10% edge padding (displayed with rounded corners).</li>
            <li><b>Gallery:</b> <code>1280×720</code> or <code>1920×1080</code> (16:9, up to 8 images). Use direct links from GitHub, Codeberg, GitLab, or <code>i.imgur.com</code> (right-click on Imgur → <i>Copy image address</i>).</li>
          </ul>`;
function mdInline(text) {
  const codes = [];
  let s = esc(text).replace(/`([^`\n]+)`/g, (_, c) => `\u0000${codes.push(c) - 1}\u0000`);
  s = s.replace(/\[([^\]\n]+)\]\((https?:\/\/[^\s)]+)\)/g, (_, t, u) => `<a href="${u}" target="_blank" rel="noopener nofollow ugc">${t}</a>`)
    .replace(/\*\*(?=\S)([^*\n]*?\S)\*\*/g, '<strong>$1</strong>')
    .replace(/__(?=\S)([^_\n]*?\S)__/g, '<strong>$1</strong>')
    .replace(/(^|[^*\w])\*(?=\S)([^*\n]*?\S)\*(?![*\w])/g, '$1<em>$2</em>')
    .replace(/(^|[^_\w])_(?=\S)([^_\n]*?\S)_(?![_\w])/g, '$1<em>$2</em>');
  return s.replace(/\u0000(\d+)\u0000/g, (_, i) => `<code>${codes[i]}</code>`);
}
function mdBlock(src) {
  const lines = String(src ?? '').replace(/\r\n?/g, '\n').split('\n');
  const out = [];
  let para = [], list = null;
  const flushPara = () => { if (para.length) out.push(`<p>${para.map(mdInline).join('<br>')}</p>`); para = []; };
  const flushList = () => { if (list) out.push(`<${list.tag}>${list.items.map((i) => `<li>${mdInline(i)}</li>`).join('')}</${list.tag}>`); list = null; };
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i];
    if (/^\s*```/.test(line)) {
      flushPara(); flushList();
      const code = [];
      while (++i < lines.length && !/^\s*```/.test(lines[i])) code.push(lines[i]);
      out.push(`<pre><code>${esc(code.join('\n'))}</code></pre>`);
      continue;
    }
    let m;
    if (!line.trim()) { flushPara(); flushList(); continue; }
    if ((m = line.match(/^\s*(#{1,6})\s+(.+?)\s*#*\s*$/))) {
      flushPara(); flushList();
      const tag = m[1].length <= 2 ? 'h3' : 'h4';
      out.push(`<${tag}>${mdInline(m[2])}</${tag}>`);
      continue;
    }
    if (/^\s*([-*_])(\s*\1){2,}\s*$/.test(line)) { flushPara(); flushList(); out.push('<hr>'); continue; }
    if ((m = line.match(/^\s*(?:[-*+•])\s+(.*)$/)) || (m = line.match(/^\s*\d+[.)]\s+(.*)$/))) {
      const tag = /^\s*\d/.test(line) ? 'ol' : 'ul';
      flushPara();
      if (list && list.tag !== tag) flushList();
      if (!list) list = { tag, items: [] };
      list.items.push(m[1]);
      continue;
    }
    if (list && /^\s{2,}\S/.test(line)) { list.items[list.items.length - 1] += ` ${line.trim()}`; continue; }
    flushList();
    para.push(line);
  }
  flushPara(); flushList();
  return out.join('');
}
const svg = (d, cls = 'ic') => `<svg class="${cls}" viewBox="0 0 24 24" aria-hidden="true">${d}</svg>`;
const GH = '<svg class="ic gh" viewBox="0 0 16 16" aria-hidden="true"><path fill="currentColor" stroke="none" d="M8 0a8 8 0 0 0-2.5 15.6c.4 0 .5-.2.5-.4v-1.5c-2.2.5-2.7-1-2.7-1-.4-.9-.9-1.2-.9-1.2-.7-.5.1-.5.1-.5.8.1 1.2.8 1.2.8.7 1.3 1.9.9 2.4.7 0-.5.3-.9.5-1.1-1.8-.2-3.6-.9-3.6-4 0-.9.3-1.6.8-2.1-.1-.2-.4-1 .1-2.1 0 0 .7-.2 2.2.8a7.5 7.5 0 0 1 4 0c1.5-1 2.2-.8 2.2-.8.4 1.1.2 1.9.1 2.1.5.6.8 1.3.8 2.1 0 3.1-1.9 3.8-3.6 4 .3.3.6.8.6 1.5v2.2c0 .2.1.5.6.4A8 8 0 0 0 8 0Z"/></svg>';
const FLAG = '<path d="M4 15s1-1 4-1 5 2 8 2 4-1 4-1V3s-1 1-4 1-5-2-8-2-4 1-4 1z"/><path d="M4 22v-7"/>';
const SPEECH = '<path d="M21 12a8 8 0 0 1-11.6 7.1L4 20.5l1.4-4.6A8 8 0 1 1 21 12z"/>';
const TAG = '<path d="M20.6 13.4 13.4 20.6a2 2 0 0 1-2.8 0L3 13V3h10l7.6 7.6a2 2 0 0 1 0 2.8z"/><circle cx="7.5" cy="7.5" r="1.5"/>';
const CLOCK = '<circle cx="12" cy="12" r="9"/><path d="M12 7v5l3 2"/>';
const CHEV = '<path d="m6 9 6 6 6-6"/>';
const CODE = '<path d="m8 8-4 4 4 4M16 8l4 4-4 4"/>';
const SCALE = '<path d="M12 3v18M5 7h14M5 7l-2 7h4l-2-7Zm14 0-2 7h4l-2-7Z"/>';
const SPARK = '<path d="m12 3 1.9 5.1L19 10l-5.1 1.9L12 17l-1.9-5.1L5 10l5.1-1.9z"/>';
const PORT_IC = '<rect x="3" y="4" width="18" height="12" rx="2"/><path d="M8 20h8M12 16v4"/>';
const VERDICT_MARK = { works: MOD_ICON.check, broken: MOD_ICON.cross, mixed: MOD_ICON.half };
const VERDICT_WORD = { works: 'Works', broken: 'Broken', mixed: 'Mixed' };

const state = {
  file: null, live: null, me: null, builds: [], rank: {},
  route: 'discover', projectId: null, projectTab: 'desc', editModId: null,
  q: '', cat: '', sort: 'trending', on: '', lang: '', licence: '', feat: '',
  perPage: 20, page: 1, view: 'grid', liveOk: false,
};

function ago(iso) {
  const ms = Date.parse(iso);
  if (!Number.isFinite(ms)) return '';
  const s = (Date.now() - ms) / 1000;
  if (s < 3600) return `${Math.max(1, Math.round(s / 60))}m ago`;
  if (s < 86400) return `${Math.round(s / 3600)}h ago`;
  if (s < 86400 * 30) return `${Math.round(s / 86400)}d ago`;
  return new Date(ms).toLocaleDateString(undefined, { day: 'numeric', month: 'short', year: 'numeric' });
}
async function getJson(url) {
  const res = await fetch(url, { credentials: 'same-origin', cache: 'no-cache' });
  if (!(res.headers.get('content-type') || '').includes('json')) throw new Error(`HTTP ${res.status}`);
  const body = await res.json();
  if (!res.ok) throw new Error(body.error || `HTTP ${res.status}`);
  return body;
}
async function post(path, body) {
  const res = await fetch(`../api/lab/${path}`, { method: 'POST', credentials: 'same-origin', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) });
  const data = await res.json().catch(() => ({ error: `HTTP ${res.status}` }));
  if (!res.ok) throw new Error(data.error || 'That didn\'t go through.');
  return data;
}
let flashTimer = null;
function flash(text, bad = false) {
  const el = $('#flash');
  el.textContent = text;
  el.classList.toggle('danger', bad);
  el.classList.remove('hidden');
  clearTimeout(flashTimer);
  flashTimer = setTimeout(() => el.classList.add('hidden'), bad ? 9000 : 4000);
}

// Who's signed in, as the Lab knows them: level 1 Tester (likes, "worked on"), 2 Trusted Tester (endorse, flag).
const level = () => (state.me?.signedIn && state.me.banned == null ? state.me.user?.level?.level ?? 0 : -1);
const mine = () => state.me?.mods || { liked: [], endorsed: [], flagged: [], works: [], dev: [], mine: [], claims: [] };

// The file's repo details joined with the API's live state. Without the API the file stands alone.
function catalogue() {
  const file = state.file || { mods: [], waiting: [] };
  const fromFile = Object.fromEntries([...(file.mods || []), ...(file.waiting || [])].map((m) => [m.id, m]));
  if (!state.liveOk) return { listed: (file.mods || []).filter(modShown), waiting: file.waiting || [], need: 5 };
  const join = (l) => ({
    ...(fromFile[l.id] || {}), id: l.id, name: l.name, repo: fromFile[l.id]?.repo || l.repo,
    repoUrl: l.repoUrl || `https://github.com/${fromFile[l.id]?.repo || l.repo}`, forge: l.forge || 'github',
    category: l.category, also: l.also || [], licence: l.licence || fromFile[l.id]?.gh?.licence || null,
    summary: l.summary || null, body: l.body || null, iconUrl: l.iconUrl || null, bannerUrl: l.bannerUrl || null, gallery: l.gallery || [],
    releases: l.releases || [], claimed: Boolean(l.claimed || (l.devs || []).length),
    likes: l.likes, works: l.works, devs: l.devs || [], endorsePoints: l.endorsePoints,
    listedAt: l.listedAt ? new Date(l.listedAt).toISOString() : null, createdAt: new Date(l.createdAt).toISOString(), fresh: !fromFile[l.id]?.gh && !l.summary,
  });
  const listed = state.live.mods.filter((m) => m.status === 'listed').map(join).filter(modShown);
  const waiting = state.live.mods.filter((m) => m.status === 'nominated').map(join);
  return { listed, waiting, need: state.live.endorsementsNeeded || 5 };
}

const SORTS = {
  trending: byTrending,
  likes: (a, b) => (b.likes || 0) - (a.likes || 0) || byTrending(a, b),
  stars: (a, b) => (b.gh?.stars || 0) - (a.gh?.stars || 0) || byTrending(a, b),
  updated: (a, b) => (Date.parse(b.gh?.pushedAt) || 0) - (Date.parse(a.gh?.pushedAt) || 0),
  new: (a, b) => (Date.parse(b.listedAt) || 0) - (Date.parse(a.listedAt) || 0),
};

function worksRow(m, all = false) {
  const list = modVerdicts(m, state.rank);
  if (!list.length) return '<p class="works-none">No port answers yet</p>';
  const shown = all ? list : list.slice(0, 4);
  return `<div class="works-row">${shown.map((w) => `<span class="works-chip v-${w.v.kind}${w.v.early ? ' is-early' : ''}" title="${esc(`${VERDICT_WORD[w.v.kind]} on ${w.name}: worked for ${w.yes} of ${w.n} tester${w.n === 1 ? '' : 's'}${w.dev ? " (one is the developer's own word)" : ''}${w.v.early ? ' (too few answers for a verdict yet)' : ''}`)}">${svg(VERDICT_MARK[w.v.kind])}<span>${esc(w.name)}</span><em>${w.yes}/${w.n}</em></span>`).join('')}${list.length > shown.length ? `<span class="works-more" title="${esc(list.slice(4).map((w) => `${w.name}: ${w.yes}/${w.n}`).join('\n'))}">+${list.length - shown.length}</span>` : ''}</div>`;
}

// A developer's Fluxer avatar in a round bubble: their initial on their avatar colour underneath, the picture on top
// (it's dropped if it fails to load, leaving the initial).
const hex = (c) => (Number.isInteger(c) ? `#${c.toString(16).padStart(6, '0')}` : 'var(--mod-ok)');
function devAvatar(d, cls = '') {
  const initial = (String(d.name || '?').trim()[0] || '?').toUpperCase();
  return `<span class="dev-av ${cls}" style="--av:${hex(d.color)}" aria-hidden="true">${esc(initial)}${d.avatar ? `<img class="dev-img" src="${esc(d.avatar)}" alt="" loading="lazy" referrerpolicy="no-referrer">` : ''}</span>`;
}
document.addEventListener('error', (ev) => {
  if (ev.target?.classList?.contains('dev-img')) ev.target.remove();
  if (ev.target?.classList?.contains('mod-banner-img')) {
    ev.target.closest('.mod-banner')?.classList.remove('has-img');
    ev.target.closest('.cat-pick')?.classList.remove('has-img');
    ev.target.closest('.cat-pick-bg')?.remove();
    ev.target.closest('.md-banner')?.remove();
    ev.target.remove();
  }
}, true);
// On a closed card: the developers' bubbles, with a speech mark when one has written something.
function devStack(m) {
  const devs = m.devs || [];
  if (!devs.length) return '';
  const said = devs.filter((d) => d.comment);
  const title = said.length ? `${said.map((d) => d.name).join(', ')} wrote about this mod. Open it to read.` : `Made by ${devs.map((d) => d.name).join(', ')} (verified Mod Dev)`;
  return `<span class="dev-stack${said.length ? ' has-note' : ''}" title="${esc(title)}">${devs.slice(0, 3).map((d) => devAvatar(d, 'sm')).join('')}${said.length ? `<i class="dev-note">${svg(SPEECH)}</i>` : ''}</span>`;
}

function cardPills(m) {
  const g = m.gh || {};
  const verdicts = modVerdicts(m, state.rank);
  const shownVerdicts = verdicts.slice(0, 2);
  const extraTags = [
    ...modCats(m).slice(1).map((k) => modCategory(k).label),
    g.language,
    g.licence && g.licence !== 'No licence' ? g.licence : null,
    ...(g.topics || []).slice(0, 2),
  ].filter(Boolean);
  const uniqueTags = [...new Set(extraTags)];
  const maxTags = Math.max(1, 3 - shownVerdicts.length);
  const shownTags = uniqueTags.slice(0, maxTags);
  const overflow = (verdicts.length - shownVerdicts.length) + (uniqueTags.length - shownTags.length);
  if (!shownVerdicts.length && !shownTags.length) return '<div class="mod-pills-row"><span class="works-none">No port answers yet</span></div>';
  return `<div class="mod-pills-row">${shownVerdicts.map((w) => `<span class="works-chip v-${w.v.kind}${w.v.early ? ' is-early' : ''}" title="${esc(`${VERDICT_WORD[w.v.kind]} on ${w.name}: worked for ${w.yes} of ${w.n} tester${w.n === 1 ? '' : 's'}${w.dev ? " (one is the developer's own word)" : ''}${w.v.early ? ' (too few answers for a verdict yet)' : ''}`)}">${svg(VERDICT_MARK[w.v.kind])}<span>${esc(w.name)}</span><em>${w.yes}/${w.n}</em></span>`).join('')}${shownTags.map((t) => `<span class="mod-tag-pill">${esc(t)}</span>`).join('')}${overflow > 0 ? `<span class="works-more" title="${esc(`${overflow} more tags & ports`)}">+${overflow}</span>` : ''}</div>`;
}

// Hand-picked crops for repo images that don't fit the 16:9 banner, so menus and UI stay in view (owner, 2026-12-10).
// Each applies only while the mod still shows that same image: a new banner from its developer gets the default.
// pos: which part shows when the image is cropped; fit 'contain': the whole image fitted on a dark backdrop.
const BANNER_CROPS = {
  'gta-vi-controller-icons-mod': { src: 'docs/all-icons.png', pos: '50% 0%' },
  'ignition': { src: 'docs/play.png', pos: '50% 20%' },
  'meritline': { src: '05bd6cb5-5700-4f47-8a2b-03000ca44590', fit: 'contain', bg: '#000' },
  'modmee-character-editor': { src: 'assets/banner.png', fit: 'contain', bg: '#111013' },
  'tz-vi-launcher': { src: 'tzvi-logo-purple.png', fit: 'contain', bg: '#000' },
  'vicemods6-app': { src: 'app-dashboard.png', pos: '50% 0%' },
  'victory-launcher': { src: 'screenshots/play.png', pos: '50% 15%' },
};
function bannerStyle(m, src) {
  const k = BANNER_CROPS[m.id];
  if (!k || !src.includes(k.src)) return '';
  return ` style="${k.fit === 'contain' ? `object-fit:contain;background:${k.bg || '#000'}` : `object-position:${k.pos}`}"`;
}

function card(m) {
  const c = modCategory(m.category);
  const liked = mine().liked.includes(m.id);
  const g = m.gh || {};
  const owner = String(m.repo || '').split('/')[0] || '';
  const bannerSrc = m.bannerUrl || g.image || '';
  const hasImg = Boolean(bannerSrc);
  const repoHref = m.repoUrl || `https://github.com/${m.repo}`;
  return `<article class="mod-card tone-${c.tone}${m.stale ? ' is-stale' : ''}" id="${esc(m.id)}" data-open="${esc(m.id)}">
    <div class="mod-banner${hasImg ? ' has-img' : ''}">
      ${hasImg ? `<img class="mod-banner-img" src="${esc(bannerSrc)}"${bannerStyle(m, bannerSrc)} alt="" loading="lazy" decoding="async" referrerpolicy="no-referrer">` : ''}
      <span class="mod-banner-wm" aria-hidden="true">${svg(c.mark, '')}</span>
      <div class="mod-banner-top">
        <span class="mod-banner-cat">${svg(c.mark, '')}${esc(c.label)}</span>
        <span class="mod-banner-badges">
          ${m.trending ? `<span class="mod-banner-tag is-trend" title="+${m.trending} stars this week">+${compact(m.trending)}</span>` : ''}
          ${(m.releases?.[0]?.version || g.release?.tag) ? `<span class="mod-banner-tag" title="Latest release">${esc(m.releases?.[0]?.version || g.release.tag)}</span>` : ''}
        </span>
      </div>
      <div class="mod-banner-center">
        <span class="mod-banner-title">${esc(m.name)}</span>
        ${g.language ? `<span class="mod-banner-lang">${esc(g.language)}</span>` : ''}
      </div>
    </div>
    <div class="mod-card-body">
      <header class="mod-card-head">
        ${m.iconUrl ? `<span class="mod-ic tone-${c.tone}" style="padding:0;overflow:hidden"><img src="${esc(m.iconUrl)}" alt="" style="width:100%;height:100%;object-fit:cover" loading="lazy" referrerpolicy="no-referrer"></span>` : catIcon(m.category)}
        <div>
          <div class="mod-title-line">
            <h3 class="mod-name"><button type="button" class="mod-open" data-open="${esc(m.id)}">${esc(m.name)}</button></h3>
            ${owner ? `<span class="mod-author">by <b>${esc(owner)}</b></span>` : ''}
          </div>
          <p class="mod-blurb">${esc(m.summary || (m.fresh ? 'Just listed. Repo details arrive shortly.' : (g.lead || modBlurb(m) || 'No description yet.')))}</p>
        </div>
        <div class="mod-card-head-right">
          ${devStack(m)}
          ${level() >= 2 ? `<button class="icon-btn" type="button" data-flag="${esc(m.id)}" title="Flag for staff" aria-label="Flag ${esc(m.name)} for staff">${svg(FLAG)}</button>` : ''}
        </div>
      </header>
      ${cardPills(m)}
      <footer class="mod-card-foot">
        <div class="mod-foot-stats">
          <span title="${esc(`${g.stars ?? 0} stars${m.trending ? `, +${m.trending} this week` : ''}`)}">${svg(MOD_ICON.star)}${compact(g.stars)}</span>
          <button class="like-btn${liked ? ' is-on' : ''}" type="button" data-like="${esc(m.id)}" aria-pressed="${liked}" title="${liked ? 'Take your like back' : 'Like this mod'}">${svg(MOD_ICON.heart)}<span>${m.likes || 0}</span></button>
        </div>
        <div class="mod-foot-right">
          <button class="card-mini-btn" type="button" data-works="${esc(m.id)}" title="Say whether this mod worked on a port">Works?</button>
          <a class="card-mini-btn" href="${esc(repoHref)}" target="_blank" rel="noopener nofollow" title="${esc(repoHref)}">${GH}Source</a>
          ${g.pushedAt ? `<span class="mod-foot-time" title="Last commit ${esc(new Date(g.pushedAt).toLocaleString())}">${svg(CLOCK)}${esc(ago(g.pushedAt))}</span>` : ''}
        </div>
      </footer>
    </div>
  </article>`;
}

// ---------- Full-page Modrinth Project View, Submit View, My Mods Studio ----------
let openId = null;
function openMod(id) {
  openId = id;
  state.route = 'project';
  state.projectId = id;
  state.projectTab = 'desc';
  if (location.hash.slice(1) !== id) history.pushState(null, '', `#${encodeURIComponent(id)}`);
  render();
  window.scrollTo({ top: 0, behavior: 'instant' });
}

function goRoute(route) {
  state.route = route;
  if (route !== 'project') { openId = null; state.projectId = null; }
  const nextHash = route === 'discover' ? '' : `#${route}`;
  if (location.hash !== nextHash) history.pushState(null, '', nextHash || location.pathname);
  render();
  window.scrollTo({ top: 0, behavior: 'instant' });
}

function forgeLabel(f) {
  return ({ github: 'GitHub', codeberg: 'Codeberg', codefloe: 'Codefloe', gitlab: 'GitLab', git: 'Git forge' }[f] || 'GitHub');
}

function renderProject(listed) {
  const root = $('#view-project');
  if (!root) return;
  const m = listed.find((x) => x.id === state.projectId);
  if (!m) {
    root.innerHTML = `<button type="button" class="proj-crumb" data-nav="discover">&larr; Back to Discover</button>
      <div class="cat-empty"><h2>Mod not found</h2><p class="muted">It may have been removed or is still waiting for review.</p><button type="button" class="btn primary" data-nav="discover">Browse all mods</button></div>`;
    return;
  }
  const c = modCategory(m.category);
  const g = m.gh || {};
  const liked = mine().liked.includes(m.id);
  const isOwner = mine().dev.some((d) => d.mod === m.id);
  const myPendingClaim = (mine().claims || []).find((cl) => cl.mod === m.id && cl.status === 'pending');
  const repoHref = m.repoUrl || `https://github.com/${m.repo}`;
  const releasesHref = m.releases?.[0]?.externalUrl || (m.forge === 'codeberg' || m.forge === 'codefloe' || !m.forge || m.forge === 'github' ? `${repoHref}/releases` : repoHref);
  const bannerSrc = m.bannerUrl || g.image || '';
  const galleryImgs = [...new Set([bannerSrc, ...(m.gallery || [])].filter(Boolean))];
  const summary = m.summary || g.description || g.lead || modBlurb(m) || '';
  const fullBody = m.body || (g.description && g.lead && g.lead !== g.description ? `${g.lead}\n\n${g.description}` : (g.lead || g.description || 'No description yet.'));
  const owner = String(m.repo || '').split('/')[0] || '';
  const allReleases = [
    ...(m.releases || []),
    ...(g.release && !(m.releases || []).some((r) => r.version === g.release.tag) ? [{
      version: g.release.tag, channel: 'release', changelog: 'Latest release synced from repository.',
      externalUrl: `${repoHref}/releases/tag/${encodeURIComponent(g.release.tag)}`, publishedAt: g.release.at ? Date.parse(g.release.at) : null, ports: [],
    }] : []),
  ];
  const verdicts = modVerdicts(m, state.rank);
  const tab = state.projectTab || 'desc';

  let tabContent = '';
  if (tab === 'desc') {
    tabContent = `<section class="proj-card">
      ${bannerSrc ? `<div class="proj-banner-hero"><img class="mod-banner-img" src="${esc(bannerSrc)}" alt="" referrerpolicy="no-referrer"></div>` : ''}
      <h2>About ${esc(m.name)}</h2>
      <div class="proj-body-text md-body">${mdBlock(fullBody)}</div>
      ${g.topics?.length ? `<div class="md-topics" style="margin-top:14px">${g.topics.slice(0, 10).map((t) => `<span>${esc(t)}</span>`).join('')}</div>` : ''}
    </section>`;
  } else if (tab === 'gallery') {
    tabContent = `<section class="proj-card">
      <h2>Gallery</h2>
      ${galleryImgs.length ? `<div class="proj-gallery-grid">${galleryImgs.map((u) => `<a class="proj-gallery-item" href="${esc(u)}" target="_blank" rel="noopener nofollow"><img src="${esc(u)}" alt="" loading="lazy" referrerpolicy="no-referrer"></a>`).join('')}</div><p class="muted small" style="margin-top:10px">Loaded directly from offsite links (click any image to open full size).</p>`
        : '<p class="muted">No offsite screenshots linked for this mod yet.</p>'}
    </section>`;
  } else if (tab === 'versions') {
    tabContent = `<section class="proj-card">
      <h2>Offsite Versions &amp; Releases</h2>
      <p class="muted small" style="margin:0 0 14px">PortWatch never hosts binaries. Every download button opens the creator's release directly on ${esc(forgeLabel(m.forge))}.</p>
      ${allReleases.length ? `<div class="ver-list">${allReleases.map((r) => `<div class="ver-row">
        <div class="ver-info">
          <div class="ver-head">
            <span class="ver-tag">${esc(r.version)}</span>
            <span class="ver-chan is-${esc(r.channel || 'release')}">${esc(r.channel || 'release')}</span>
            ${r.publishedAt ? `<span class="muted small">${esc(ago(new Date(r.publishedAt).toISOString()))}</span>` : ''}
          </div>
          ${r.changelog ? `<p class="ver-notes">${esc(r.changelog)}</p>` : ''}
          ${r.sha256 ? `<p class="muted small" style="margin:4px 0 0;font-family:monospace;font-size:11.5px">SHA-256: ${esc(r.sha256)}</p>` : ''}
        </div>
        <a class="btn btn-accent" href="${esc(r.externalUrl)}" target="_blank" rel="noopener nofollow">Open release &nearr;</a>
      </div>`).join('')}</div>`
        : `<p class="muted">No tagged releases listed yet. <a href="${esc(repoHref)}" target="_blank" rel="noopener nofollow">View repository on ${esc(forgeLabel(m.forge))} &nearr;</a></p>`}
    </section>`;
  } else if (tab === 'ports') {
    tabContent = `<section class="proj-card">
      <h2>GTA VI PC Port Compatibility</h2>
      <p class="muted small" style="margin:0 0 12px">Community verdicts from PortWatch Lab testers (3+ answers make a verdict).</p>
      ${worksRow(m, true)}
      <div style="margin-top:14px"><button class="btn" type="button" data-works="${esc(m.id)}">Report whether it worked for you</button></div>
    </section>`;
  }

  const devs = m.devs || [];
  const creatorBox = devs.length
    ? `<div class="proj-side-box"><h3>Creator${devs.length > 1 ? 's' : ''}</h3>${devs.map((d) => `<div class="dev-msg" style="align-items:center">${devAvatar(d, '')}<div><b>${esc(d.name)}</b><div class="muted small">Mod owner</div></div></div>`).join('')}
        ${isOwner ? `<button class="btn" type="button" data-edit-mod="${esc(m.id)}" style="width:100%;justify-content:center;margin-top:10px">Manage in My Mods</button>` : ''}</div>`
    : `<div class="proj-side-box"><h3>Creator</h3>
        <p class="muted small" style="margin:0 0 10px">Repository by <b>${esc(owner || 'community')}</b>. This legacy listing hasn't been claimed on PortWatch yet.</p>
        ${myPendingClaim ? '<span class="status-pill s-pending">Claim pending review</span>'
          : `<button class="btn" type="button" data-claim="${esc(m.id)}" style="width:100%;justify-content:center">Are you the dev? Claim this mod</button>`}
      </div>`;

  root.innerHTML = `
    <button type="button" class="proj-crumb" data-nav="discover">&larr; Back to Discover</button>
    <header class="proj-header tone-${c.tone}">
      <div class="proj-head-left">
        ${m.iconUrl ? `<span class="proj-icon"><img src="${esc(m.iconUrl)}" alt="" referrerpolicy="no-referrer"></span>` : catIcon(m.category, 'mod-ic proj-icon')}
        <div>
          <h1>${esc(m.name)}</h1>
          <p class="proj-summary">${esc(summary)}</p>
          <div class="proj-head-meta">
            <span>${svg(MOD_ICON.star)}<b>${compact(g.stars)}</b> stars</span>
            <span>${svg(MOD_ICON.heart)}<b>${m.likes || 0}</b> likes</span>
            ${g.pushedAt ? `<span>${svg(CLOCK)}Updated ${esc(ago(g.pushedAt))}</span>` : ''}
            <span>${esc(modCats(m).map((k) => modCategory(k).label).join(' · '))}</span>
          </div>
        </div>
      </div>
      <div class="proj-head-actions">
        <a class="btn btn-accent" href="${esc(releasesHref)}" target="_blank" rel="noopener nofollow">${GH}Get on ${esc(forgeLabel(m.forge))} &nearr;</a>
        <button class="like-btn${liked ? ' is-on' : ''}" type="button" data-like="${esc(m.id)}" aria-pressed="${liked}" style="padding:8px 14px;font-size:14px">${svg(MOD_ICON.heart)}<span>${m.likes || 0}</span></button>
        <button class="btn" type="button" data-works="${esc(m.id)}">Did it work?</button>
      </div>
    </header>

    <nav class="proj-tabs" role="tablist" aria-label="Project sections">
      <button type="button" class="proj-tab${tab === 'desc' ? ' is-on' : ''}" data-ptab="desc">Description</button>
      <button type="button" class="proj-tab${tab === 'gallery' ? ' is-on' : ''}" data-ptab="gallery">Gallery${galleryImgs.length ? ` <b>${galleryImgs.length}</b>` : ''}</button>
      <button type="button" class="proj-tab${tab === 'versions' ? ' is-on' : ''}" data-ptab="versions">Versions <b>${allReleases.length}</b></button>
      <button type="button" class="proj-tab${tab === 'ports' ? ' is-on' : ''}" data-ptab="ports">Ports <b>${verdicts.length}</b></button>
    </nav>

    <div class="proj-layout">
      <div class="proj-main">${tabContent}</div>
      <aside class="proj-side">
        <div class="proj-side-box">
          <h3>Compatibility</h3>
          ${worksRow(m)}
        </div>
        <div class="proj-side-box">
          <h3>External resources</h3>
          <div class="proj-links">
            <a href="${esc(repoHref)}" target="_blank" rel="noopener nofollow">${GH}Source repository &nearr;</a>
            <a href="${esc(releasesHref)}" target="_blank" rel="noopener nofollow">${svg(TAG)}Releases / downloads &nearr;</a>
            ${g.homepage ? `<a href="${esc(g.homepage)}" target="_blank" rel="noopener nofollow">Project homepage &nearr;</a>` : ''}
          </div>
        </div>
        <div class="proj-side-box">
          <h3>Details</h3>
          <dl class="proj-dl">
            <dt>Forge</dt><dd>${esc(forgeLabel(m.forge))}</dd>
            <dt>Licence</dt><dd>${esc(m.licence || g.licence || 'Not listed')}</dd>
            ${g.language ? `<dt>Language</dt><dd>${esc(g.language)}</dd>` : ''}
            ${g.pushedAt ? `<dt>Updated</dt><dd>${esc(ago(g.pushedAt))}</dd>` : ''}
          </dl>
        </div>
        ${creatorBox}
      </aside>
    </div>`;
}

function renderSubmit() {
  const root = $('#view-submit');
  if (!root) return;
  const ports = state.builds.length ? state.builds : collectPorts(catalogue().listed).slice(0, 10);
  const signedIn = Boolean(state.me?.signedIn);
  root.innerHTML = `<div class="studio-wrap">
    <div class="studio-card">
      <h1>Submit a GTA VI PC Mod</h1>
      <div class="studio-rule">
        <b>How submissions &amp; offsite links work:</b>
        <ul style="margin:6px 0 0;padding-left:18px;display:grid;gap:4px">
          <li><b>Offsite code &amp; releases only:</b> PortWatch never hosts mod binaries or game files. Link a public repo on <b>GitHub, Codeberg, or GitLab</b> (Mega, Mediafire, Google Drive &amp; Discord links are blocked). Release links must stay inside your submitted repository.</li>
          <li><b>How to add images (Banner, Icon &amp; Gallery):</b> Only images from <code>raw.githubusercontent.com</code>, <code>github.com/user-attachments/assets/...</code>, <code>codeberg.org</code>, <code>gitlab.com</code>, or <code>i.imgur.com</code> are accepted (other hosts are blocked to protect visitors' privacy).
            <br><span class="muted small">Tip: On GitHub, commit screenshots to your repo, click <b>Raw</b> and copy the URL — or drag-and-drop an image into a GitHub README/issue editor and copy the <code>user-attachments</code> link. On Imgur, right-click the image → <b>Copy image address</b> (<code>i.imgur.com</code>).</span></li>
          <li><b>Manual safety review:</b> New submissions (and repo URL changes on listed mods) are reviewed in our dashboard for malware, online cheats, and copyrighted game files before going live.</li>
        </ul>
      </div>
      ${!signedIn && state.liveOk ? `<div style="margin-top:16px"><a class="btn btn-accent" href="../api/lab/login?next=/mods/%23submit">Sign in to submit a mod</a></div>` : `
      <form class="studio-form" id="submit-mod-form">
        <div class="studio-row">
          <label>Mod name *<input name="name" required maxlength="60" placeholder="e.g. ViceCam"></label>
          <label>Category *<select name="category" required>${MOD_CATEGORIES.map((c) => `<option value="${c.key}">${esc(c.label)}</option>`).join('')}</select></label>
        </div>
        <label>Public Git repository URL *<input name="repoUrl" required placeholder="https://github.com/you/your-mod (GitHub, Codeberg, or GitLab)"></label>
        <label>Short summary *<input name="summary" required maxlength="220" placeholder="One or two sentences explaining what your mod does."></label>
        <label>Full description <em class="opt md-ok">Markdown</em><textarea name="body" rows="5" maxlength="8000" placeholder="Features, install steps, requirements, known issues…"></textarea>${MD_HINT}</label>
        <div class="studio-rule" style="margin-top:2px">
${IMAGE_TIPS}
        </div>
        <div class="studio-row">
          <label>Offsite banner / cover URL <em class="opt">optional · 1280×720 (16:9) recommended</em><input name="bannerUrl" type="url" placeholder="https://raw.githubusercontent.com/you/mod/main/banner.png"></label>
          <label>Offsite icon URL <em class="opt">optional · 256×256 (1:1)</em><input name="iconUrl" type="url" placeholder="https://raw.githubusercontent.com/you/mod/main/icon.png"></label>
        </div>
        <label>More gallery image URLs <em class="opt">optional · up to 8 · 16:9 (1280×720 or 1920×1080), one link per line</em><textarea name="gallery" rows="3" placeholder="https://raw.githubusercontent.com/you/mod/main/screenshots/1.png&#10;https://github.com/user-attachments/assets/...&#10;https://i.imgur.com/example.png"></textarea></label>
        <div class="studio-row">
          <label>Initial version tag <em class="opt">optional</em><input name="releaseVersion" maxlength="40" placeholder="v1.0.0"></label>
          <label>Offsite release URL <em class="opt">must be inside your repo</em><input name="releaseUrl" type="url" placeholder="https://github.com/you/your-mod/releases/tag/v1.0.0"></label>
        </div>
        <label>Licence <em class="opt">optional</em><input name="licence" maxlength="40" placeholder="MIT, GPL-3.0, Apache-2.0…"></label>
        ${ports.length ? `<div><span class="small muted" style="display:block;margin-bottom:6px;font-weight:600">Tested / supported ports</span><div class="studio-ports">${ports.map((p) => `<label class="studio-port-chk"><input type="checkbox" name="ports" value="${esc(p.id)}">${esc(p.name)}</label>`).join('')}</div></div>` : ''}
        <div class="dlg-foot">
          <button type="button" class="btn" data-nav="discover">Cancel</button>
          <button type="submit" class="btn btn-accent">Submit for review</button>
        </div>
      </form>`}
    </div>
  </div>`;
}

function renderMyMods() {
  const root = $('#view-my-mods');
  if (!root) return;
  const signedIn = Boolean(state.me?.signedIn);
  const myMods = mine().mine || [];
  const myClaims = mine().claims || [];
  const editing = myMods.find((m) => m.id === state.editModId);
  root.innerHTML = `<div class="studio-wrap">
    <div class="studio-card">
      <div style="display:flex;justify-content:space-between;align-items:center;gap:12px;flex-wrap:wrap">
        <div><h1>My Mods</h1><p class="muted" style="margin:0">Manage your submitted or claimed GTA VI mods and link offsite releases.</p></div>
        <button type="button" class="btn btn-accent" data-nav="submit">+ Submit a mod</button>
      </div>
      ${!signedIn && state.liveOk ? `<div style="margin-top:16px"><a class="btn primary" href="../api/lab/login?next=/mods/%23my-mods">Sign in to view your mods</a></div>` : `
      <div style="display:grid;gap:10px;margin-top:16px">
        ${myMods.length ? myMods.map((m) => `<div class="my-mod-row">
          <div style="flex:1;min-width:220px">
            <div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap">
              <b>${esc(m.name)}</b>
              <span class="status-pill s-${esc(m.status)}">${esc(m.status === 'changes' ? 'Needs changes' : m.status)}</span>
              <span class="muted small">${esc(modCategory(m.category).label)}</span>
            </div>
            <p class="muted small" style="margin:4px 0 0">${esc(m.summary || m.repoUrl)}</p>
            ${m.reviewNote ? `<div class="review-note-box"><b>Review note:</b> ${esc(m.reviewNote)}</div>` : ''}
          </div>
          <div style="display:flex;gap:8px;flex-wrap:wrap">
            ${m.status === 'listed' ? `<button type="button" class="btn" data-open="${esc(m.id)}">View page</button>` : ''}
            <button type="button" class="btn primary" data-edit-mod="${esc(m.id)}">Edit / Releases</button>
          </div>
        </div>`).join('') : '<p class="muted">You haven\'t submitted or claimed any mods yet.</p>'}
      </div>
      ${myClaims.length ? `<h3 style="margin-top:20px">Your legacy claim requests</h3><div style="display:grid;gap:8px">${myClaims.map((cl) => `<div class="my-mod-row"><div><b>${esc(cl.mod)}</b> <span class="status-pill s-${esc(cl.status)}">${esc(cl.status)}</span><p class="muted small" style="margin:4px 0 0">${esc(cl.note)}</p></div></div>`).join('')}</div>` : ''}`}
    </div>
    ${editing ? `<div class="studio-card">
      <h2>Edit ${esc(editing.name)}</h2>
      <form class="studio-form" id="edit-mod-form" data-id="${esc(editing.id)}">
        <div class="studio-row">
          <label>Name<input name="name" required maxlength="60" value="${esc(editing.name)}"></label>
          <label>Category<select name="category">${MOD_CATEGORIES.map((c) => `<option value="${c.key}"${c.key === editing.category ? ' selected' : ''}>${esc(c.label)}</option>`).join('')}</select></label>
        </div>
        <label>Repository URL <em class="opt">changing this re-queues for review</em><input name="repoUrl" value="${esc(editing.repoUrl)}"></label>
        <label>Short summary<input name="summary" maxlength="220" value="${esc(editing.summary)}"></label>
        <label>Full description <em class="opt md-ok">Markdown</em><textarea name="body" rows="5" maxlength="8000">${esc(editing.body)}</textarea>${MD_HINT}</label>
        <div class="studio-rule" style="margin-top:2px">
${IMAGE_TIPS}
        </div>
        <div class="studio-row">
          <label>Offsite banner URL <em class="opt">1280×720 (16:9) · GitHub / Codeberg / GitLab / i.imgur.com</em><input name="bannerUrl" type="url" value="${esc(editing.bannerUrl)}"></label>
          <label>Offsite icon URL <em class="opt">256×256 (1:1) · GitHub / Codeberg / GitLab / i.imgur.com</em><input name="iconUrl" type="url" value="${esc(editing.iconUrl)}"></label>
        </div>
        <label>More gallery image URLs <em class="opt">up to 8 · 16:9 (1280×720+), one per line</em><textarea name="gallery" rows="3">${esc((editing.gallery || []).join('\n'))}</textarea></label>
        <label>Licence<input name="licence" maxlength="40" value="${esc(editing.licence)}"></label>
        <div class="dlg-foot">
          <button type="button" class="btn" data-edit-mod="">Close editor</button>
          <button type="submit" class="btn btn-accent">${editing.status === 'changes' ? 'Save & Resubmit for review' : 'Save changes'}</button>
        </div>
      </form>
      <hr style="border:0;border-top:1px solid var(--line);margin:20px 0">
      <h3>Add an offsite release</h3>
      <form class="studio-form" id="add-release-form" data-mod="${esc(editing.id)}">
        <div class="studio-row">
          <label>Version *<input name="version" required maxlength="40" placeholder="v1.1.0"></label>
          <label>Channel<select name="channel"><option value="release">Release</option><option value="beta">Beta</option><option value="alpha">Alpha</option></select></label>
        </div>
        <label>Offsite release URL <em class="opt">must be inside this mod's repo</em> *<input name="externalUrl" type="url" required placeholder="https://github.com/.../releases/tag/v1.1.0"></label>
        <label>Changelog<textarea name="changelog" rows="3" maxlength="3000" placeholder="What changed in this release…"></textarea></label>
        <div class="dlg-foot"><button type="submit" class="btn primary">Add release</button></div>
      </form>
    </div>` : ''}
  </div>`;
}

function renderDetail() {
  if (state.route === 'project') renderProject(catalogue().listed);
}

function renderPick(listed) {
  const pick = listed.find((m) => m.id === state.file?.pick?.id);
  if (!pick) { $('#pick').innerHTML = ''; return; }
  const c = modCategory(pick.category);
  const g = pick.gh || {};
  const hasImg = Boolean(g.image);
  $('#pick').innerHTML = `<a class="cat-pick tone-${c.tone}${hasImg ? ' has-img' : ''}" href="#${esc(pick.id)}">
    ${hasImg ? `<span class="cat-pick-bg" aria-hidden="true"><img class="mod-banner-img" src="${esc(g.image)}" alt="" loading="lazy" decoding="async" referrerpolicy="no-referrer"></span>` : ''}
    <span class="pick-badge">${svg(MOD_ICON.trend)}Pick of the day</span>
    <span class="cat-pick-body">${catIcon(pick.category, 'mod-ic big')}<span><b class="mod-name">${esc(pick.name)}</b><span class="mod-cat">${esc(c.label)}${g.licence ? ` | ${esc(g.licence)}` : ''}${g.language ? ` | ${esc(g.language)}` : ''}</span>
    <span class="mod-blurb">${esc(g.lead || modBlurb(pick))}</span></span></span>
    <span class="cat-pick-nums"><span><b>${compact(g.stars)}</b>stars</span><span><b>${pick.today ? `+${compact(pick.today)}` : '0'}</b>today</span><span><b>${pick.likes || 0}</b>likes</span></span></a>`;
}

const FEAT_FILTERS = [
  { key: 'release', label: 'Has release', test: (m) => Boolean(m.gh?.release) },
  { key: 'active', label: 'Active (60d)', test: (m) => !m.stale },
  { key: 'image', label: 'Has screenshot', test: (m) => Boolean(m.gh?.image) },
  { key: 'dev', label: 'Verified Mod Dev', test: (m) => (m.devs || []).length > 0 },
];

function collectPorts(listed) {
  const map = new Map();
  for (const b of state.builds) map.set(b.id, { id: b.id, name: b.name, count: 0 });
  for (const m of listed) {
    for (const w of m.works || []) {
      const v = modVerdict(w.yes, w.n);
      if (!map.has(w.build)) map.set(w.build, { id: w.build, name: w.name, count: 0 });
      if (v?.kind === 'works') map.get(w.build).count += 1;
    }
  }
  return [...map.values()]
    .filter((p) => p.count > 0 || state.on === p.id)
    .sort((a, b) => (state.rank[a.id] ?? Infinity) - (state.rank[b.id] ?? Infinity) || b.count - a.count || a.name.localeCompare(b.name));
}

function renderSidebar(listed) {
  const side = $('#sidebar');
  if (!side) return;
  const openState = Object.fromEntries($$('.filter-box[data-box]', side).map((el) => [el.dataset.box, el.open]));
  const isOpen = (k, def = true) => (k in openState ? openState[k] : def);

  const ports = collectPorts(listed);
  const langs = [...new Map(listed.map((m) => m.gh?.language).filter(Boolean).map((l) => [l, listed.filter((m) => m.gh?.language === l).length]))]
    .sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0]));
  const licences = [...new Map(listed.map((m) => m.gh?.licence).filter(Boolean).map((l) => [l, listed.filter((m) => m.gh?.licence === l).length]))]
    .sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0]));

  const box = (key, title, items, defOpen = true) => items.length ? `<details class="filter-box" data-box="${key}"${isOpen(key, defOpen) ? ' open' : ''}>
    <summary><span>${title}</span>${svg(CHEV, 'filter-chev')}</summary>
    <div class="filter-list">${items.join('')}</div>
  </details>` : '';

  const portItems = ports.map((p) => `<button type="button" class="filter-item${state.on === p.id ? ' is-on' : ''}" data-on="${esc(p.id)}" aria-pressed="${state.on === p.id}">
    <span class="fi-ic">${svg(PORT_IC, '')}</span><span class="fi-label">${esc(p.name)}</span><span class="fi-count">${p.count}</span></button>`);
  const featItems = FEAT_FILTERS.map((f) => {
    const n = listed.filter(f.test).length;
    return `<button type="button" class="filter-item${state.feat === f.key ? ' is-on' : ''}" data-feat="${esc(f.key)}" aria-pressed="${state.feat === f.key}">
      <span class="fi-ic">${svg(SPARK, '')}</span><span class="fi-label">${esc(f.label)}</span><span class="fi-count">${n}</span></button>`;
  });
  const langItems = langs.map(([l, n]) => `<button type="button" class="filter-item${state.lang === l ? ' is-on' : ''}" data-lang="${esc(l)}" aria-pressed="${state.lang === l}">
    <span class="fi-ic">${svg(CODE, '')}</span><span class="fi-label">${esc(l)}</span><span class="fi-count">${n}</span></button>`);
  const licItems = licences.map(([l, n]) => `<button type="button" class="filter-item${state.licence === l ? ' is-on' : ''}" data-licence="${esc(l)}" aria-pressed="${state.licence === l}">
    <span class="fi-ic">${svg(SCALE, '')}</span><span class="fi-label">${esc(l)}</span><span class="fi-count">${n}</span></button>`);

  const hasAny = Boolean(state.cat || state.on || state.lang || state.licence || state.feat || state.q.trim());
  side.innerHTML = [
    box('ports', 'Works on port', portItems, true),
    box('features', 'Feature', featItems, true),
    box('lang', 'Language', langItems, true),
    box('licence', 'Licence', licItems, false),
    hasAny ? '<button type="button" class="btn filter-clear-side" data-clear-filters="1">Clear all filters</button>' : '',
  ].join('');
}

function renderPagination(total, pages) {
  const html = pages <= 1 ? '' : [
    `<button type="button" class="page-btn" data-page="${state.page - 1}" ${state.page <= 1 ? 'disabled' : ''} aria-label="Previous page">&lsaquo;</button>`,
    ...Array.from({ length: pages }, (_, i) => i + 1).map((p) => `<button type="button" class="page-btn${p === state.page ? ' is-on' : ''}" data-page="${p}" aria-current="${p === state.page ? 'page' : 'false'}">${p}</button>`),
    `<button type="button" class="page-btn" data-page="${state.page + 1}" ${state.page >= pages ? 'disabled' : ''} aria-label="Next page">&rsaquo;</button>`,
  ].join('');
  $('#pagination').innerHTML = html;
  $('#pagination-bottom').innerHTML = html;
}

function renderActiveFilters(listed) {
  const bar = $('#active-filters');
  if (!bar) return;
  const pills = [];
  if (state.on) {
    const portName = collectPorts(listed).find((p) => p.id === state.on)?.name || state.on;
    pills.push(`<button type="button" class="af-pill" data-on="${esc(state.on)}">Port: ${esc(portName)} &times;</button>`);
  }
  if (state.lang) pills.push(`<button type="button" class="af-pill" data-lang="${esc(state.lang)}">${esc(state.lang)} &times;</button>`);
  if (state.licence) pills.push(`<button type="button" class="af-pill" data-licence="${esc(state.licence)}">${esc(state.licence)} &times;</button>`);
  if (state.feat) {
    const fLabel = FEAT_FILTERS.find((f) => f.key === state.feat)?.label || state.feat;
    pills.push(`<button type="button" class="af-pill" data-feat="${esc(state.feat)}">${esc(fLabel)} &times;</button>`);
  }
  bar.hidden = !pills.length;
  bar.innerHTML = pills.length ? `${pills.join('')}<button type="button" class="af-clear" data-clear-filters="1">Clear all</button>` : '';
}

function render() {
  const { listed, waiting, need } = catalogue();
  // Numbers at the top: mods, ports with answers, testers who answered (the API counts each tester once; the
  // file's copy, or the biggest single answer count, stands in until it answers).
  const ports = new Set(listed.flatMap((m) => (m.works || []).map((w) => w.build))).size;
  const testers = (state.liveOk ? state.live.testers : null) ?? state.file?.testers
    ?? Math.max(0, ...listed.flatMap((m) => (m.works || []).map((w) => w.n)));
  $('#cat-stats').innerHTML = [[listed.length, listed.length === 1 ? 'mod' : 'mods'], [ports, ports === 1 ? 'port' : 'ports'], [testers, testers === 1 ? 'tester' : 'testers']]
    .map(([n, l]) => `<div class="stat"><b>${n}</b><span>${l}</span></div>`).join('');
  renderPick(listed);

  const counts = Object.fromEntries(MOD_CATEGORIES.map((c) => [c.key, listed.filter((m) => modCats(m).includes(c.key)).length]));
  $('#cats').innerHTML = `<button type="button" class="cat-tab${state.cat ? '' : ' is-on'}" role="tab" data-cat="" aria-selected="${!state.cat}">All Mods <b>${listed.length}</b></button>`
    + MOD_CATEGORIES.map((c) => `<button type="button" class="cat-tab${state.cat === c.key ? ' is-on' : ''}" role="tab" data-cat="${c.key}" aria-selected="${state.cat === c.key}" title="${esc(c.blurb)}">${esc(c.label)} <b>${counts[c.key]}</b></button>`).join('');

  renderSidebar(listed);
  renderActiveFilters(listed);

  const q = state.q.trim().toLowerCase();
  const featObj = FEAT_FILTERS.find((f) => f.key === state.feat);
  const list = listed
    .filter((m) => !state.cat || modCats(m).includes(state.cat))
    .filter((m) => !q || [m.name, m.repo, m.gh?.description, m.gh?.lead, ...(m.gh?.topics || [])].some((s) => String(s || '').toLowerCase().includes(q)))
    .filter((m) => !state.on || (m.works || []).some((w) => w.build === state.on && modVerdict(w.yes, w.n)?.kind === 'works'))
    .filter((m) => !state.lang || m.gh?.language === state.lang)
    .filter((m) => !state.licence || m.gh?.licence === state.licence)
    .filter((m) => !featObj || featObj.test(m))
    .sort(SORTS[state.sort] || byTrending);

  const pages = Math.max(1, Math.ceil(list.length / state.perPage));
  if (state.page > pages) state.page = pages;
  const slice = list.slice((state.page - 1) * state.perPage, state.page * state.perPage);
  renderPagination(list.length, pages);

  const grid = $('#grid');
  grid.classList.toggle('is-list', state.view === 'list');
  $('#view-toggle')?.classList.toggle('is-list', state.view === 'list');

  let empty = '';
  if (!list.length) {
    empty = !listed.length
      ? `<div class="cat-empty"><div class="mods-empty-icons" aria-hidden="true">${MOD_CATEGORIES.map((c) => catIcon(c.key)).join('')}</div><h2>The shelves are empty, for now</h2><p class="muted">Trusted Testers can nominate mods in the Lab. Five endorsement points put one here.</p><a class="btn primary" href="../lab/#nominate/mod">Nominate a mod</a></div>`
      : `<div class="cat-empty"><h2>No mods match</h2><p class="muted">${state.on ? 'No mod has a "works" verdict on that port yet. Tried one? Say so on its card.' : 'Try adjusting your search or sidebar filters.'}</p><button type="button" class="btn" data-clear-filters="1">Clear filters</button></div>`;
  }
  grid.innerHTML = empty || slice.map(card).join('');

  // Nominations waiting for endorsements, with the Lab's bar of squares.
  $('#waiting').hidden = !waiting.length;
  const trusted = level() >= 2;
  $('#waiting-list').innerHTML = waiting.map((m) => {
    const pts = Math.min(m.endorsePoints || 0, need);
    const endorsed = mine().endorsed.includes(m.id);
    const c = modCategory(m.category);
    return `<div class="nom-cell"><article class="nom-card${endorsed ? ' is-mine' : ''}">
      ${endorsed ? `<span class="nom-you" title="You endorsed this nomination">${svg(MOD_ICON.check)}</span>` : ''}
      <span class="nom-cat">${catIcon(m.category, 'mod-ic sm')}${esc(c.label)}</span>
      <h3>${esc(m.name)}</h3>
      <a class="nom-repo" href="https://github.com/${esc(m.repo)}" target="_blank" rel="noopener nofollow" title="github.com/${esc(m.repo)}">${GH}<span>${esc(m.repo)}</span></a>
      ${m.gh?.description ? `<p class="nom-source">${esc(m.gh.description)}</p>` : ''}
      <div class="nom-progress" title="${esc(`${pts} of ${need} endorsement points`)}">
        <div class="endorse-bar" role="img" aria-label="${pts} of ${need} endorsement points">${Array.from({ length: need }, (_, i) => `<i${i < pts ? ` class="on" style="--i:${i}"` : ''}></i>`).join('')}</div>
        <p class="nom-count"><b>${pts}</b>/${need}</p>
      </div>
      ${trusted ? `<div class="nom-actions">${endorsed ? `<button class="btn" type="button" data-unendorse="${esc(m.id)}">Take back</button>` : `<button class="btn primary" type="button" data-endorse="${esc(m.id)}">Endorse</button>`}<button class="icon-btn" type="button" data-flag="${esc(m.id)}" title="Flag for staff" aria-label="Flag ${esc(m.name)} for staff">${svg(FLAG)}</button></div>` : ''}
    </article></div>`;
  }).join('');

  // Toggle active Modrinth-style top-level view & nav highlight.
  $('#view-discover').hidden = state.route !== 'discover';
  $('#view-project').hidden = state.route !== 'project';
  $('#view-submit').hidden = state.route !== 'submit';
  $('#view-my-mods').hidden = state.route !== 'my-mods';
  for (const a of $$('.mods-nav a.nav-pill')) {
    a.classList.toggle('is-on', a.dataset.nav === state.route || (state.route === 'project' && a.dataset.nav === 'discover'));
  }
  if (state.route === 'project') renderProject(listed);
  else if (state.route === 'submit') renderSubmit();
  else if (state.route === 'my-mods') renderMyMods();
}

function renderWho() {
  const who = $('#who');
  if (!state.liveOk) { who.innerHTML = ''; return; }
  who.innerHTML = state.me?.signedIn
    ? `<a href="../lab/#me" title="${esc(state.me.user.level?.name || '')}">${esc(state.me.user.name)}</a>`
    : '<a class="signin" href="../api/lab/login?next=/mods/">Log in with Fluxer</a>';
}

// Asks to sign in, or to save a PC, before a tester-only action. Returns true when they can go ahead.
function gate(need) {
  if (!state.liveOk) { flash('The Lab isn\'t answering right now, so likes and answers are off for the moment.', true); return false; }
  if (!state.me?.signedIn) { location.href = '../api/lab/login?next=/mods/'; return false; }
  if (state.me.banned != null) { flash('You\'re banned from the PortWatch Lab.', true); return false; }
  if (level() < need) {
    flash(need >= 2 ? 'That needs the Trusted Tester level: test 3 builds in the Lab and earn 50 points.' : 'Save your PC in the Lab first (Lab → My PC): port answers come from testers.', true);
    return false;
  }
  return true;
}

// Like: changes at once on the page, then on the server; put back if the server says no.
async function toggleLike(id) {
  if (!gate(0)) return;
  const m = state.live.mods.find((x) => x.id === id);
  const liked = mine().liked.includes(id);
  state.me.mods.liked = liked ? mine().liked.filter((x) => x !== id) : [...mine().liked, id];
  if (m) m.likes += liked ? -1 : 1;
  render();
  try {
    const r = await post('mod-like', { mod: id, like: !liked });
    if (m) m.likes = r.likes;
    render();
  } catch (e) {
    state.me.mods.liked = liked ? [...mine().liked, id] : mine().liked.filter((x) => x !== id);
    if (m) m.likes += liked ? 1 : -1;
    render();
    flash(e.message, true);
  }
}

// "Did it work?"
let worksMod = null;
function openWorks(id) {
  if (!gate(1)) return;
  const m = state.live.mods.find((x) => x.id === id);
  if (!m) return;
  if (!state.builds.length) { flash('No build is open for testing in the Lab right now.', true); return; }
  worksMod = m;
  const f = $('#works-form');
  $('#works-title').textContent = `Did ${m.name} work?`;
  $('#works-sub').textContent = 'Pick the build you used it with. One answer per build; you can change it later.';
  // Builds this tester has reported on in the Lab first, then the rest.
  const tested = new Set((state.me.reports || []).map((r) => r.build_id));
  const builds = [...state.builds].sort((a, b) => Number(tested.has(b.id)) - Number(tested.has(a.id)) || a.name.localeCompare(b.name));
  f.build.innerHTML = builds.map((b) => `<option value="${esc(b.id)}">${esc(b.name)}${tested.has(b.id) ? ' (you tested it)' : ''}</option>`).join('');
  const sync = () => {
    const a = mine().works.find((w) => w.mod === m.id && w.build === f.build.value);
    $('#works-current').textContent = a ? `Your answer: ${a.works ? 'it worked' : 'it didn\'t work'}.` : '';
    $('#works-clear').hidden = !a;
  };
  f.build.onchange = sync;
  sync();
  $('#works-dlg').returnValue = '';
  $('#works-dlg').showModal();
}
$('#works-dlg').addEventListener('close', async () => {
  const how = $('#works-dlg').returnValue;
  const f = $('#works-form');
  if (!worksMod || !['yes', 'no', 'clear'].includes(how)) return;
  const works = how === 'clear' ? null : how === 'yes';
  const mod = worksMod.id, build = f.build.value;
  try {
    const r = await post('mod-works', { mod, build, works });
    const m = state.live.mods.find((x) => x.id === mod);
    m.works = m.works.filter((w) => w.build !== build);
    if (r.n) m.works.push({ build, name: r.name, yes: r.yes, n: r.n });
    state.me.mods.works = mine().works.filter((w) => !(w.mod === mod && w.build === build));
    if (works !== null) state.me.mods.works.push({ mod, build, works });
    render();
    const pts = r.points > 0 ? ` +${r.points} points.`
      : r.noPoints === 'no-report' ? ' Points come for builds you\'ve sent a Lab report on.'
      : r.noPoints === 'daily' ? ' That\'s today\'s points for answers: more tomorrow.' : '';
    flash(works === null ? 'Answer taken back.' : `Thanks. ${r.name}: worked for ${r.yes} of ${r.n} tester${r.n === 1 ? '' : 's'}.${pts}`);
  } catch (e) { flash(e.message, true); }
});

// Flag
let flagMod = null;
$('#flag-form').reason.innerHTML = '<option value="">Pick a reason</option>' + Object.entries(MOD_FLAG_REASONS).map(([k, v]) => `<option value="${k}">${esc(v)}</option>`).join('');
function openFlag(id) {
  if (!gate(2)) return;
  flagMod = id;
  $('#flag-form').reset();
  $('#flag-dlg').returnValue = '';
  $('#flag-dlg').showModal();
}
$('#flag-dlg').addEventListener('close', async () => {
  if ($('#flag-dlg').returnValue !== 'send' || !flagMod) return;
  const f = $('#flag-form');
  try { await post('mod-flag', { mod: flagMod, reason: f.reason.value, note: f.note.value }); flash('Sent to staff. Thanks.'); } catch (e) { flash(e.message, true); }
});

async function endorse(id, take) {
  if (!gate(2)) return;
  try {
    const r = await post(take ? 'mod-unendorse' : 'mod-endorse', { mod: id });
    flash(take ? 'Endorsement taken back.' : r.status === 'listed' ? 'Endorsed. That was the last one needed: it\'s on the shelf now.' : `Endorsed (${r.points} of ${r.needed} points).`);
    await loadLive();
  } catch (e) { flash(e.message, true); }
}

// Legacy claim dialog (only for existing unclaimed mods)
let claimMod = null;
function openClaim(id) {
  if (!gate(0)) return;
  const m = catalogue().listed.find((x) => x.id === id);
  if (!m) return;
  claimMod = m;
  $('#claim-title').textContent = `Claim ${m.name}`;
  $('#claim-form').reset();
  $('#claim-dlg').returnValue = '';
  $('#claim-dlg').showModal();
}
$('#claim-dlg')?.addEventListener('close', async () => {
  if ($('#claim-dlg').returnValue !== 'send' || !claimMod) return;
  const f = $('#claim-form');
  try {
    await post('mod-claim', { mod: claimMod.id, note: f.note.value });
    flash('Claim request sent to our review dashboard. You\'ll be able to edit the mod once approved.');
    await loadLive();
  } catch (e) { flash(e.message, true); }
});

document.addEventListener('submit', async (ev) => {
  const f = ev.target;
  if (f.id === 'submit-mod-form') {
    ev.preventDefault();
    if (!gate(0)) return;
    const fd = new FormData(f);
    try {
      await post('mod-submit', {
        name: fd.get('name'), category: fd.get('category'), repoUrl: fd.get('repoUrl'),
        summary: fd.get('summary'), body: fd.get('body'), bannerUrl: fd.get('bannerUrl'),
        iconUrl: fd.get('iconUrl'), gallery: fd.get('gallery'), releaseVersion: fd.get('releaseVersion'),
        releaseUrl: fd.get('releaseUrl'), licence: fd.get('licence'), ports: fd.getAll('ports'),
      });
      flash('Submitted! Your mod is in the review queue and will go live once checked.');
      await loadLive();
      goRoute('my-mods');
    } catch (e) { flash(e.message, true); }
  } else if (f.id === 'edit-mod-form') {
    ev.preventDefault();
    if (!gate(0)) return;
    const fd = new FormData(f);
    try {
      await post('mod-edit', {
        id: f.dataset.id, name: fd.get('name'), category: fd.get('category'), repoUrl: fd.get('repoUrl'),
        summary: fd.get('summary'), body: fd.get('body'), bannerUrl: fd.get('bannerUrl'),
        iconUrl: fd.get('iconUrl'), gallery: fd.get('gallery'), licence: fd.get('licence'), resubmit: true,
      });
      flash('Changes saved.');
      state.editModId = null;
      await loadLive();
    } catch (e) { flash(e.message, true); }
  } else if (f.id === 'add-release-form') {
    ev.preventDefault();
    if (!gate(0)) return;
    const fd = new FormData(f);
    try {
      await post('mod-release', {
        mod: f.dataset.mod, version: fd.get('version'), channel: fd.get('channel'),
        externalUrl: fd.get('externalUrl'), changelog: fd.get('changelog'),
      });
      flash('Offsite release added.');
      f.reset();
      await loadLive();
    } catch (e) { flash(e.message, true); }
  }
});

document.addEventListener('click', (ev) => {
  const navEl = ev.target.closest('[data-nav]');
  if (navEl) {
    ev.preventDefault();
    goRoute(navEl.dataset.nav);
    return;
  }
  const pickLink = ev.target.closest('a.cat-pick');
  if (pickLink) {
    const id = decodeURIComponent(pickLink.getAttribute('href').replace(/^#/, ''));
    if (id) { ev.preventDefault(); openMod(id); return; }
  }
  const b = ev.target.closest('button');
  // A click anywhere on a card that isn't a button or a link opens it.
  if (!b) {
    const c = !ev.target.closest('a') && ev.target.closest('.mod-card[data-open]');
    if (c && !String(getSelection?.() || '')) openMod(c.dataset.open);
    return;
  }
  if (b.dataset.open) { openMod(b.dataset.open); return; }
  if (b.dataset.ptab) { state.projectTab = b.dataset.ptab; render(); return; }
  if (b.dataset.claim) { openClaim(b.dataset.claim); return; }
  if (b.dataset.editMod !== undefined) { state.editModId = b.dataset.editMod || null; if (state.route !== 'my-mods') goRoute('my-mods'); else render(); return; }
  if (b.dataset.mdclose) { $('#mod-detail')?.close(); return; }
  if (b.dataset.like) toggleLike(b.dataset.like);
  else if (b.dataset.works) openWorks(b.dataset.works);
  else if (b.dataset.flag) openFlag(b.dataset.flag);
  else if (b.dataset.endorse) endorse(b.dataset.endorse, false);
  else if (b.dataset.unendorse) endorse(b.dataset.unendorse, true);
  else if (b.dataset.cat !== undefined && (b.classList.contains('cat-tab') || b.classList.contains('cat-chip'))) { state.cat = b.dataset.cat; state.page = 1; saveHash(); render(); }
  else if (b.dataset.on !== undefined) { state.on = state.on === b.dataset.on ? '' : b.dataset.on; state.page = 1; saveHash(); render(); }
  else if (b.dataset.lang !== undefined) { state.lang = state.lang === b.dataset.lang ? '' : b.dataset.lang; state.page = 1; render(); }
  else if (b.dataset.licence !== undefined) { state.licence = state.licence === b.dataset.licence ? '' : b.dataset.licence; state.page = 1; render(); }
  else if (b.dataset.feat !== undefined) { state.feat = state.feat === b.dataset.feat ? '' : b.dataset.feat; state.page = 1; render(); }
  else if (b.dataset.clearFilters) { state.cat = ''; state.on = ''; state.lang = ''; state.licence = ''; state.feat = ''; state.q = ''; state.page = 1; $('#q').value = ''; saveHash(); render(); }
  else if (b.dataset.page) { state.page = Math.max(1, Number(b.dataset.page) || 1); render(); $('#grid')?.scrollIntoView({ behavior: 'smooth', block: 'start' }); }
});
$('#q').addEventListener('input', (ev) => { state.q = ev.target.value; state.page = 1; render(); });
function closeDropdowns(except) {
  $$('.cat-dd.is-open').forEach((dd) => {
    if (dd === except) return;
    dd.classList.remove('is-open');
    dd.querySelector('.cat-select')?.setAttribute('aria-expanded', 'false');
    const menu = dd.querySelector('.cat-dd-menu');
    if (menu) menu.hidden = true;
  });
}
$$('.cat-dd').forEach((dd) => {
  const btn = dd.querySelector('.cat-select');
  const valEl = dd.querySelector('.cat-select-val');
  const menu = dd.querySelector('.cat-dd-menu');
  const kind = dd.dataset.dd;
  btn?.addEventListener('click', (ev) => {
    ev.stopPropagation();
    const opening = !dd.classList.contains('is-open');
    closeDropdowns(dd);
    dd.classList.toggle('is-open', opening);
    btn.setAttribute('aria-expanded', String(opening));
    if (menu) menu.hidden = !opening;
  });
  menu?.addEventListener('click', (ev) => {
    const opt = ev.target.closest('.cat-dd-opt');
    if (!opt) return;
    const val = opt.dataset.val;
    menu.querySelectorAll('.cat-dd-opt').forEach((o) => {
      const on = o === opt;
      o.classList.toggle('is-on', on);
      o.setAttribute('aria-selected', String(on));
    });
    if (valEl) valEl.textContent = opt.textContent.trim();
    if (kind === 'sort') state.sort = val;
    else if (kind === 'perPage') state.perPage = Number(val) || 20;
    state.page = 1;
    closeDropdowns();
    btn?.focus();
    render();
  });
});
document.addEventListener('click', (ev) => { if (!ev.target.closest('.cat-dd')) closeDropdowns(); });
document.addEventListener('keydown', (ev) => { if (ev.key === 'Escape') closeDropdowns(); });
$('#view-toggle')?.addEventListener('click', () => { state.view = state.view === 'grid' ? 'list' : 'grid'; render(); });

// Hash router: #discover (or #cat=...), #submit, #my-mods, or #<mod-slug>.
function readHash() {
  const raw = decodeURIComponent(location.hash.slice(1));
  if (!raw || raw === 'discover' || raw === 'waiting') {
    state.route = 'discover'; state.projectId = null; openId = null;
    state.cat = ''; state.on = '';
    return;
  }
  if (raw === 'submit' || raw === 'my-mods') {
    state.route = raw; state.projectId = null; openId = null;
    return;
  }
  if (raw.includes('=')) {
    state.route = 'discover'; state.projectId = null; openId = null;
    const p = new URLSearchParams(raw);
    state.cat = MOD_CATEGORIES.some((c) => c.key === p.get('cat')) ? p.get('cat') : '';
    state.on = p.get('on') || '';
    return;
  }
  state.route = 'project';
  state.projectId = raw;
  openId = raw;
}
window.addEventListener('hashchange', () => { readHash(); render(); });
function saveHash() {
  if (state.route !== 'discover') return;
  const p = new URLSearchParams();
  if (state.cat) p.set('cat', state.cat);
  if (state.on) p.set('on', state.on);
  history.replaceState(null, '', p.toString() ? `#${p}` : location.pathname);
}

async function loadLive() {
  try {
    const [live, me, builds] = await Promise.all([getJson('../api/lab/mods'), getJson('../api/lab/me').catch(() => null), getJson('../api/lab/builds').catch(() => null)]);
    state.live = live;
    state.liveOk = Array.isArray(live?.mods);
    state.me = me;
    if (me?.signedIn && !me.mods) me.mods = { liked: [], endorsed: [], flagged: [], works: [], dev: [], mine: [], claims: [] };
    if (me?.mods && !me.mods.dev) me.mods.dev = [];
    if (me?.mods && !me.mods.mine) me.mods.mine = [];
    if (me?.mods && !me.mods.claims) me.mods.claims = [];
    if (builds) state.builds = (builds.builds || []).filter((b) => b.status === 'testing').map((b) => ({ id: b.id, name: b.name }));
  } catch { state.liveOk = false; }
  renderWho();
  render();
}

readHash();
if (location.hash.includes('error=')) flash(decodeURIComponent(location.hash.split('error=')[1] || ''), true);
// The repo details, and the race (data/community.json) so each card's port pills follow the board's order.
const readJson = (url) => fetch(url, { cache: 'no-cache' }).then((r) => (r.ok ? r.json() : null)).catch(() => null);
const [file, community] = await Promise.all([readJson('../data/mods.json'), readJson('../data/community.json')]);
state.file = file;
state.rank = boardRank(community);
render();
loadLive();
