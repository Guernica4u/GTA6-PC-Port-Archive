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
const mine = () => state.me?.mods || { liked: [], endorsed: [], flagged: [], works: [], dev: [] };

// The file's repo details joined with the API's live state. Without the API the file stands alone.
function catalogue() {
  const file = state.file || { mods: [], waiting: [] };
  const fromFile = Object.fromEntries([...(file.mods || []), ...(file.waiting || [])].map((m) => [m.id, m]));
  if (!state.liveOk) return { listed: (file.mods || []).filter(modShown), waiting: file.waiting || [], need: 5 };
  const join = (l) => ({ ...(fromFile[l.id] || {}), id: l.id, name: l.name, repo: fromFile[l.id]?.repo || l.repo, category: l.category, also: l.also || [], likes: l.likes, works: l.works, devs: l.devs || [], endorsePoints: l.endorsePoints,
    listedAt: l.listedAt ? new Date(l.listedAt).toISOString() : null, createdAt: new Date(l.createdAt).toISOString(), fresh: !fromFile[l.id]?.gh });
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

function card(m) {
  const c = modCategory(m.category);
  const liked = mine().liked.includes(m.id);
  const g = m.gh || {};
  const owner = String(m.repo || '').split('/')[0] || '';
  const hasImg = Boolean(g.image);
  return `<article class="mod-card tone-${c.tone}${m.stale ? ' is-stale' : ''}" id="${esc(m.id)}" data-open="${esc(m.id)}">
    <div class="mod-banner${hasImg ? ' has-img' : ''}">
      ${hasImg ? `<img class="mod-banner-img" src="${esc(g.image)}" alt="" loading="lazy" decoding="async" referrerpolicy="no-referrer">` : ''}
      <span class="mod-banner-wm" aria-hidden="true">${svg(c.mark, '')}</span>
      <div class="mod-banner-top">
        <span class="mod-banner-cat">${svg(c.mark, '')}${esc(c.label)}</span>
        <span class="mod-banner-badges">
          ${m.trending ? `<span class="mod-banner-tag is-trend" title="+${m.trending} stars this week">+${compact(m.trending)}</span>` : ''}
          ${g.release ? `<span class="mod-banner-tag" title="Latest release">${esc(g.release.tag)}</span>` : ''}
        </span>
      </div>
      <div class="mod-banner-center">
        <span class="mod-banner-title">${esc(m.name)}</span>
        ${g.language ? `<span class="mod-banner-lang">${esc(g.language)}</span>` : ''}
      </div>
    </div>
    <div class="mod-card-body">
      <header class="mod-card-head">
        ${catIcon(m.category)}
        <div>
          <div class="mod-title-line">
            <h3 class="mod-name"><button type="button" class="mod-open" data-open="${esc(m.id)}">${esc(m.name)}</button></h3>
            ${owner ? `<span class="mod-author">by <b>${esc(owner)}</b></span>` : ''}
          </div>
          <p class="mod-blurb">${esc(m.fresh ? 'Just listed. Its details from GitHub arrive within 2 hours.' : (g.lead || modBlurb(m) || 'No description on GitHub.'))}</p>
        </div>
        <div class="mod-card-head-right">
          ${devStack(m)}
          ${level() >= 2 ? `<button class="icon-btn" type="button" data-flag="${esc(m.id)}" title="Flag for staff" aria-label="Flag ${esc(m.name)} for staff">${svg(FLAG)}</button>` : ''}
        </div>
      </header>
      ${cardPills(m)}
      <footer class="mod-card-foot">
        <div class="mod-foot-stats">
          <span title="${esc(`${g.stars ?? 0} stars on GitHub${m.trending ? `, +${m.trending} this week` : ''}`)}">${svg(MOD_ICON.star)}${compact(g.stars)}</span>
          <button class="like-btn${liked ? ' is-on' : ''}" type="button" data-like="${esc(m.id)}" aria-pressed="${liked}" title="${liked ? 'Take your like back' : 'Like this mod'}">${svg(MOD_ICON.heart)}<span>${m.likes || 0}</span></button>
        </div>
        <div class="mod-foot-right">
          <button class="card-mini-btn" type="button" data-works="${esc(m.id)}" title="Say whether this mod worked on a port">Works?</button>
          <a class="card-mini-btn" href="https://github.com/${esc(m.repo)}" target="_blank" rel="noopener nofollow" title="github.com/${esc(m.repo)}">${GH}Source</a>
          ${g.pushedAt ? `<span class="mod-foot-time" title="Last commit ${esc(new Date(g.pushedAt).toLocaleString())}">${svg(CLOCK)}${esc(ago(g.pushedAt))}</span>` : ''}
        </div>
      </footer>
    </div>
  </article>`;
}

// ---------- the open card ----------
let openId = null;
function detail(m) {
  const c = modCategory(m.category);
  const g = m.gh || {};
  const liked = mine().liked.includes(m.id);
  const meDev = mine().dev.find((d) => d.mod === m.id);
  const about = g.description && g.lead && g.lead !== g.description ? `${g.lead}\n\n${g.description}` : (g.lead || g.description || modBlurb(m) || '');
  const facts = [
    [MOD_ICON.star, `${compact(g.stars)}${m.trending ? ` <b class="trend">+${compact(m.trending)}</b>` : ''}`, `${g.stars ?? 0} stars on GitHub${m.trending ? `, +${m.trending} this week` : ''}`],
    g.pushedAt && [MOD_ICON.commit, esc(ago(g.pushedAt)), `Last commit ${new Date(g.pushedAt).toLocaleString()}`],
    g.release && [TAG, esc(g.release.tag), `Latest release${g.release.at ? `, ${new Date(g.release.at).toLocaleDateString()}` : ''}`],
    [MOD_ICON.heart, String(m.likes || 0), `${m.likes || 0} like${m.likes === 1 ? '' : 's'} from testers`],
  ].filter(Boolean);
  const devs = m.devs || [];
  const devBlock = devs.length ? `<section class="dev-sec"><h3>From the developer${devs.length > 1 ? 's' : ''}</h3>${devs.map((d) => `<div class="dev-msg">
      ${devAvatar(d, 'lg')}
      <div class="dev-body"><p class="dev-who"><b>${esc(d.name)}</b><span class="dev-badge" title="Staff checked that they make this mod">${svg(MOD_ICON.check)}Mod Dev</span>${d.commentAt ? `<time title="${esc(new Date(d.commentAt).toLocaleString())}">${esc(ago(new Date(d.commentAt).toISOString()))}</time>` : ''}</p>
      ${d.comment ? `<p class="dev-text">${esc(d.comment)}</p>` : '<p class="dev-text is-empty">Nothing written yet.</p>'}</div></div>`).join('')}</section>` : '';
  const editor = meDev ? `<form class="dev-edit" id="dev-edit" data-mod="${esc(m.id)}">
      <label for="dev-text"><b>Your comment</b> <span class="muted small">shows here with your Fluxer name and avatar</span></label>
      <p class="dev-rule" role="note">${svg('<circle cx="12" cy="12" r="9"/><path d="M5.6 5.6l12.8 12.8"/>')}<span><b>No links or files.</b> Plain text only, not even a link to your own repo (the Source button already goes there). A comment with a link is refused, and posting download links breaks the server rules.</span></p>
      <textarea id="dev-text" name="text" rows="5" maxlength="600" placeholder="What it does, what changed in the latest version, known issues, what's next…">${esc(meDev.comment || '')}</textarea>
      <p class="dev-msg-line" id="dev-say" role="status" hidden></p>
      <div class="dlg-foot"><span class="dev-count muted small" id="dev-count"></span>${meDev.comment ? '<button class="btn link" type="button" data-devclear="1">Delete my comment</button>' : ''}<button class="btn primary" type="submit">Save</button></div>
    </form>` : '';
  return `<header class="md-head">${catIcon(m.category, 'mod-ic big')}<div><h2 id="md-title">${esc(m.name)}</h2><span class="mod-cat">${esc(modCats(m).map((k) => modCategory(k).label).join(' + '))}${[g.licence, g.language].filter(Boolean).map((x) => ` <span class="mod-tags"><span>${esc(x)}</span></span>`).join('')}</span></div>
      <button class="icon-btn md-x" type="button" data-mdclose="1" aria-label="Close">${svg('<path d="M6 6l12 12M18 6 6 18"/>')}</button></header>
    ${g.image ? `<div class="md-banner"><img class="mod-banner-img" src="${esc(g.image)}" alt="" referrerpolicy="no-referrer"></div>` : ''}
    ${about ? `<p class="md-about">${esc(m.fresh ? 'Just listed. Its details from GitHub arrive within 2 hours.' : about)}</p>` : ''}
    ${g.topics?.length ? `<div class="md-topics">${g.topics.slice(0, 8).map((t) => `<span>${esc(t)}</span>`).join('')}</div>` : ''}
    <div class="mod-meta md-facts">${facts.map(([ic, v, t]) => `<span title="${esc(t)}">${svg(ic)}${v}</span>`).join('')}</div>
    ${devBlock}${editor}
    <section class="md-works"><h3>Ports</h3>${worksRow(m, true)}</section>
    <footer class="mod-actions">
      <button class="like-btn${liked ? ' is-on' : ''}" type="button" data-like="${esc(m.id)}" aria-pressed="${liked}" title="${liked ? 'Take your like back' : 'Like this mod'}">${svg(MOD_ICON.heart)}<span>${m.likes || 0}</span></button>
      <button class="btn" type="button" data-works="${esc(m.id)}">Did it work?</button>
      <a class="btn src" href="https://github.com/${esc(m.repo)}" target="_blank" rel="noopener nofollow" title="github.com/${esc(m.repo)}">${GH}Source</a>
    </footer>`;
}
function renderDetail() {
  const dlg = $('#mod-detail');
  if (!openId || !dlg.open) return;
  const m = catalogue().listed.find((x) => x.id === openId);
  if (!m) { dlg.close(); return; }
  // Keep what a developer is typing through a re-render (a like, a fresh API answer).
  const typing = $('#dev-text')?.value;
  $('#md-body').innerHTML = detail(m);
  if (typing != null && $('#dev-text')) $('#dev-text').value = typing;
  devCount();
}
function devCount() {
  const t = $('#dev-text');
  if (t) $('#dev-count').textContent = `${t.value.length}/600`;
}
function openMod(id) {
  openId = id;
  const dlg = $('#mod-detail');
  if (!dlg.open) dlg.showModal();
  renderDetail();
  if (location.hash.slice(1) !== id) history.replaceState(null, '', `#${encodeURIComponent(id)}`);
}
$('#mod-detail').addEventListener('close', () => { openId = null; saveHash(); });
// A click on the backdrop closes it.
$('#mod-detail').addEventListener('click', (ev) => { if (ev.target === ev.currentTarget) ev.currentTarget.close(); });
$('#mod-detail').addEventListener('input', (ev) => { if (ev.target.id === 'dev-text') devCount(); });
// The page's notice sits behind the open card, so the editor says how it went itself.
function devSay(text, bad = false) {
  const el = $('#dev-say');
  if (!el) { flash(text, bad); return; }
  el.textContent = text;
  el.classList.toggle('is-bad', bad);
  el.hidden = false;
}
async function saveDevComment(mod, text) {
  try {
    const r = await post('mod-comment', { mod, text });
    const d = mine().dev.find((x) => x.mod === mod);
    if (d) d.comment = r.comment || '';
    if ($('#dev-text')) $('#dev-text').value = r.comment || '';
    await loadLive();
    devSay(r.comment ? 'Saved: players see it when they open the mod.' : 'Your comment is deleted.');
  } catch (e) { devSay(e.message, true); }
}
$('#mod-detail').addEventListener('submit', (ev) => {
  if (ev.target.id !== 'dev-edit') return;
  ev.preventDefault();
  saveDevComment(ev.target.dataset.mod, ev.target.text.value);
});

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

  // A link to one mod (#id) scrolls to it and lights it up once.
  const id = decodeURIComponent(location.hash.slice(1));
  if (id && !id.includes('=') && !state.jumped && state.liveOk) {
    const el = document.getElementById(id);
    if (el) { state.jumped = true; el.scrollIntoView({ block: 'center' }); el.classList.add('is-target'); if (state.liveOk) openMod(id); }
  }
  renderDetail();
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

document.addEventListener('click', (ev) => {
  const b = ev.target.closest('button');
  // A click anywhere on a card that isn't a button or a link opens it.
  if (!b) {
    const c = !ev.target.closest('a') && ev.target.closest('.mod-card[data-open]');
    if (c && !String(getSelection?.() || '')) openMod(c.dataset.open);
    return;
  }
  if (b.dataset.open) { openMod(b.dataset.open); return; }
  if (b.dataset.mdclose) { $('#mod-detail').close(); return; }
  if (b.dataset.devclear) { if (confirm('Delete your comment on this mod?')) saveDevComment(openId, ''); return; }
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
$('#sort').addEventListener('change', (ev) => { state.sort = ev.target.value; state.page = 1; render(); });
$('#per-page')?.addEventListener('change', (ev) => { state.perPage = Number(ev.target.value) || 20; state.page = 1; render(); });
$('#view-toggle')?.addEventListener('click', () => { state.view = state.view === 'grid' ? 'list' : 'grid'; render(); });

// Filters live in the address (#cat=menus&on=victory), so a filtered view can be shared; the homepage's category
// links use it too.
function readHash() {
  const p = new URLSearchParams(location.hash.slice(1));
  state.cat = MOD_CATEGORIES.some((c) => c.key === p.get('cat')) ? p.get('cat') : '';
  state.on = p.get('on') || '';
}
function saveHash() {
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
    if (me?.signedIn && !me.mods) me.mods = { liked: [], endorsed: [], flagged: [], works: [], dev: [] };
    if (me?.mods && !me.mods.dev) me.mods.dev = [];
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
