// The homepage's Mods strip (#mods, between the race and the deals banner): the Pick of the week, four more mods,
// and the categories as links into the full catalogue (mods/). Small on purpose: the catalogue is its own page.
// Everything comes from data/mods.json (scripts/update-mods.mjs), whose repo text is untrusted, so it's escaped.
import { MOD_CATEGORIES, modCategory, modCats, modVerdict } from './mods-shared.js';
import { modeCounts } from './lab-engine.js';

const esc = (s) => String(s ?? '').replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]));
const svg = (d, cls = 'ic') => `<svg class="${cls}" viewBox="0 0 24 24" aria-hidden="true">${d}</svg>`;
export const MOD_ICON = {
  star: '<path d="m12 3 2.7 5.6 6.1.9-4.4 4.3 1 6.1L12 17l-5.4 2.9 1-6.1-4.4-4.3 6.1-.9z"/>',
  heart: '<path d="M12 20s-7.5-4.5-7.5-10A4.3 4.3 0 0 1 12 7.4 4.3 4.3 0 0 1 19.5 10c0 5.5-7.5 10-7.5 10z"/>',
  commit: '<circle cx="12" cy="12" r="3.2"/><path d="M3 12h5.8M15.2 12H21"/>',
  check: '<path d="M20 6 9 17l-5-5"/>',
  cross: '<path d="M18 6 6 18M6 6l12 12"/>',
  half: '<circle cx="12" cy="12" r="8"/><path d="M12 4v16"/>',
  plus: '<path d="M12 5v14M5 12h14"/>',
  trend: '<path d="m3 17 6-6 4 4 8-8"/><path d="M15 7h6v6"/>',
};
export const catIcon = (key, cls = 'mod-ic') => {
  const c = modCategory(key);
  return `<span class="${cls} tone-${c.tone}" aria-hidden="true">${svg(c.mark)}</span>`;
};
// Shown on the shelves: listed, licensed, not archived or deleted.
export const modShown = (m) => !m.hidden && !m.gh?.archived;
// Active mods first, then the most stars gained this week, the most liked, the most starred.
export const byTrending = (a, b) => Number(a.stale) - Number(b.stale) || (b.trending || 0) - (a.trending || 0)
  || (b.likes || 0) - (a.likes || 0) || (b.gh?.stars || 0) - (a.gh?.stars || 0);
export const compact = (n) => (n >= 1000 ? `${(n / 1000).toFixed(n >= 1e4 ? 0 : 1).replace(/\.0$/, '')}k` : String(n || 0));
export const modBlurb = (m) => m.gh?.description || m.gh?.lead || '';

// Where each build stands in the homepage race, from data/community.json: { [build id]: 0 for the leader, 1, … }.
// Builds that count on the board (modeCounts) first, by their better counting mode's score, as the race ranks
// them; builds still collecting testers after them, by score.
export function boardRank(community) {
  const rows = Object.entries(community?.builds || {}).filter(([, b]) => (b.status ?? 'testing') === 'testing').map(([id, b]) => {
    const scores = ['on', 'off'].filter((m) => modeCounts(b, m))
      .map((m) => (m === b.rt ? b.lab?.score : b.modes?.[m]?.lab?.score ?? b.modes?.[m]?.score)).filter(Number.isFinite);
    return { id, counts: scores.length > 0, score: scores.length ? Math.max(...scores) : (b.lab?.score ?? -1), testers: b.testers || 0 };
  });
  rows.sort((a, b) => Number(b.counts) - Number(a.counts) || b.score - a.score || b.testers - a.testers);
  return Object.fromEntries(rows.map((r, i) => [r.id, i]));
}

// Each port's verdict, in the order the ports stand in the race (owner, 2026-12-08: "the ports that are highest
// on the board first"); ports not in the race last, those with more answers first.
export function modVerdicts(m, rank = {}) {
  const at = (w) => rank[w.build] ?? Infinity;
  return (m.works || []).map((w) => ({ ...w, v: modVerdict(w.yes, w.n) })).filter((w) => w.v)
    .sort((a, b) => at(a) - at(b) || b.n - a.n);
}
const VERDICT_MARK = { works: MOD_ICON.check, broken: MOD_ICON.cross, mixed: MOD_ICON.half };

export function renderModsShelf(root, data, { t, tn, ago, rank = {} }) {
  if (!root) return;
  const cat = (key) => t(`mods.cat.${key}`);
  const mods = (data?.mods || []).filter(modShown).sort(byTrending);
  const pick = mods.find((m) => m.id === data?.pick?.id) || null;
  const rest = mods.filter((m) => m !== pick).slice(0, pick ? 4 : 6);
  const counts = Object.fromEntries(MOD_CATEGORIES.map((c) => [c.key, mods.filter((m) => modCats(m).includes(c.key)).length]));

  const worksChip = (m) => {
    const list = modVerdicts(m, rank);
    if (!list.length) return '';
    const tip = list.map((w) => t('mods.worksTip', { yes: w.yes, n: w.n, build: w.name }) + (w.dev ? ` ${t('mods.worksDev')}` : '')).join('\n');
    // The highest port on the board, and how many more are in the tooltip.
    const lead = list[0];
    const more = list.length - 1;
    return `<span class="works-chip v-${lead.v.kind}${lead.v.early ? ' is-early' : ''}" title="${esc(tip)}">${svg(VERDICT_MARK[lead.v.kind])}<span>${esc(lead.name)}</span>${more > 0 ? `<em>+${more}</em>` : ''}</span>`;
  };
  const meta = (m) => `<span class="mod-meta">`
    + `<span title="${esc(t('mods.stars', { n: m.gh?.stars ?? 0 }))}">${svg(MOD_ICON.star)}${compact(m.gh?.stars)}</span>`
    + (m.gh?.pushedAt ? `<span title="${esc(t('mods.updated', { ago: ago(m.gh.pushedAt) }))}">${svg(MOD_ICON.commit)}${esc(ago(m.gh.pushedAt))}</span>` : '')
    + (m.likes ? `<span class="likes" title="${esc(tn('mods.likes', m.likes))}">${svg(MOD_ICON.heart)}${m.likes}</span>` : '')
    + '</span>';

  const tile = (m) => `<a class="mod-tile${m.stale ? ' is-stale' : ''}" href="mods/#${encodeURIComponent(m.id)}">
      ${catIcon(m.category)}
      <span class="mod-body"><b class="mod-name">${esc(m.name)}</b><span class="mod-cat">${esc(modCats(m).map(cat).join(' + '))}</span>
      <span class="mod-blurb">${esc(modBlurb(m))}</span>
      <span class="mod-foot">${meta(m)}${worksChip(m)}</span></span></a>`;

  const pickCard = pick ? `<a class="mod-pick" href="mods/#${encodeURIComponent(pick.id)}">
      <span class="pick-badge">${svg(MOD_ICON.trend)}${esc(t('mods.pick'))}</span>
      <span class="pick-top">${catIcon(pick.category, 'mod-ic big')}<span><b class="mod-name">${esc(pick.name)}</b><span class="mod-cat">${esc(cat(pick.category))}${pick.gh?.licence ? ` | ${esc(pick.gh.licence)}` : ''}</span></span></span>
      <span class="mod-blurb">${esc(pick.gh?.lead || modBlurb(pick))}</span>
      <span class="mod-foot">${meta(pick)}${worksChip(pick)}</span></a>` : '';

  const cats = `<nav class="mod-cats" aria-label="${esc(t('mods.cats'))}">${MOD_CATEGORIES.map((c) => `<a class="mod-cat-link" href="mods/#cat=${c.key}">${catIcon(c.key, 'mod-ic sm')}<span>${esc(cat(c.key))}</span>${counts[c.key] ? `<b>${counts[c.key]}</b>` : ''}</a>`).join('')}</nav>`;

  root.innerHTML = mods.length
    ? `<div class="mods-grid${pick ? '' : ' no-pick'}">${pickCard}<div class="mod-tiles">${rest.map(tile).join('')}</div></div>${cats}`
    : `<div class="mods-empty">
        <div class="mods-empty-icons" aria-hidden="true">${MOD_CATEGORIES.map((c) => catIcon(c.key)).join('')}</div>
        <div><b>${esc(t('mods.emptyTitle'))}</b><p>${esc(t('mods.emptyText'))}</p></div>
        <a class="btn-nominate" href="lab/#nominate/mod">${svg(MOD_ICON.plus)}${esc(t('mods.nominate'))}</a>
      </div>`;
}
