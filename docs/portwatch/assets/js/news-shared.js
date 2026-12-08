// News pieces shared by the homepage (app.js) and the static article pages built at deploy time
// (scripts/lib/site-build.mjs). Keep this file free of DOM and Node APIs so it runs in both.

export const esc = (s) => String(s ?? '').replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]));

// Article ids become file names (news/<id>.html), so only plain slugs get a page.
export const NEWS_ID_RE = /^[a-z0-9][a-z0-9-]{0,80}$/;
export const articlePath = (n) => (NEWS_ID_RE.test(n?.id || '') ? `https://portwatch-vi.xyz/news/${n.id}.html` : null);

// When a post went up: `publishedAt`, a UTC time ("2026-11-25T11:02:05Z"). Older posts that only
// have a `date` (the day) show the day alone.
export const newsTime = (n) => (/^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}(:\d{2})?(\.\d+)?Z$/.test(n?.publishedAt || '') && Number.isFinite(Date.parse(n.publishedAt)) ? n.publishedAt : null);
// Newest first: by time where both have one, else by day; equal keys keep their order in the data.
const newsKey = (n) => newsTime(n) || `${n?.date || ''}T00:00:00Z`;
export const byNewest = (a, b) => (newsKey(a) < newsKey(b) ? 1 : newsKey(a) > newsKey(b) ? -1 : 0);

export const COVER_ICON = {
  Leak: '<svg viewBox="0 0 24 24" aria-hidden="true"><path fill="currentColor" d="M6 2h8l5 5v8.5l-2-2V8h-4V4H6v16h7.5l2 2H6a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2Zm12.5 13.5L21 18l-3 4-3-4 2.5-2.5Z"/></svg>',
  Takedown: '<svg viewBox="0 0 24 24" aria-hidden="true"><path fill="currentColor" d="M12 2a10 10 0 1 1 0 20 10 10 0 0 1 0-20Zm0 2a8 8 0 0 0-6.3 12.9L16.9 5.7A8 8 0 0 0 12 4Zm6.3 3.1L7.1 18.3A8 8 0 0 0 18.3 7.1Z"/></svg>',
  Security: '<svg viewBox="0 0 24 24" aria-hidden="true"><path fill="currentColor" d="M12 2 4 5v6c0 5 3.4 9.4 8 11 4.6-1.6 8-6 8-11V5l-8-3Zm-1 6h2v6h-2V8Zm0 8h2v2h-2v-2Z"/></svg>',
  Legal: '<svg viewBox="0 0 24 24" aria-hidden="true"><path fill="currentColor" d="M11 3h2v2h6v2h-1.2l2.7 6.3A3.5 3.5 0 0 1 17 16a3.5 3.5 0 0 1-3.5-2.7L16.2 7H13v12h4v2H7v-2h4V7H7.8l2.7 6.3A3.5 3.5 0 0 1 7 16a3.5 3.5 0 0 1-3.5-2.7L6.2 7H5V5h6V3Zm-4 6.2L5.6 12.5h2.8L7 9.2Zm10 0-1.4 3.3h2.8L17 9.2Z"/></svg>',
  Safety: '<svg viewBox="0 0 24 24" aria-hidden="true"><path fill="currentColor" d="M12 2 4 5v6c0 5 3.4 9.4 8 11 4.6-1.6 8-6 8-11V5l-8-3Zm-1.2 13.6L7 11.8l1.4-1.4 2.4 2.4 4.8-4.8L17 9.4l-6.2 6.2Z"/></svg>',
  // Mods catalogue announcements: a puzzle piece, in outline like the Lab's flask.
  Mods: '<svg viewBox="0 0 24 24" aria-hidden="true" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linejoin="round"><path d="M4 8h4a2 2 0 1 1 4 0h4v4a2 2 0 1 1 0 4v4h-4a2 2 0 1 0-4 0H4v-4a2 2 0 1 0 0-4V8Z"/></svg>',
  // PortWatch Lab announcements: the Lab's flask, drawn in outline like its tab and bar.
  Lab: '<svg viewBox="0 0 24 24" aria-hidden="true" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M9.5 3h5M10.5 3v6.1L5 18.2A1.9 1.9 0 0 0 6.6 21h10.8a1.9 1.9 0 0 0 1.6-2.8L13.5 9.1V3"/><path d="M7.6 14.5h8.8"/><circle cx="10.4" cy="17.4" r=".9" fill="currentColor" stroke="none"/><circle cx="13.8" cy="16.6" r=".6" fill="currentColor" stroke="none"/></svg>',
};

export const coverHtml = (cat) => `<div class="cover cover-${esc(cat)}">${COVER_ICON[cat] || COVER_ICON.Leak}</div>`;

// A wave of DMCA notices drawn instead of listed (takedown articles): figure tiles on top, then one row per
// notice with a bar sized by how many repositories GitHub applied it to, each row linking the notice itself.
// n.notices = { highlight: 'VIctory family', other: 'Other projects', items: [{ repo: 'owner/name',
//   repos: 2700, approx: true (GitHub rounds it, "2.7k"), url, at: ISO time GitHub blocked it,
//   hi: true (in the highlighted group), board: ['Names on our board'], extra: 37 (more repos listed), note }] }.
// Returns '' when the article has none, so callers can always drop it in after the lede.
const httpsUrl = (u) => (/^https:\/\/[^\s"'<>]+$/.test(u || '') ? u : null);
const kCount = (v) => (v >= 1000 ? `${(Math.round(v / 100) / 10).toString()}k` : String(v));
const utcHm = (iso) => (Number.isFinite(Date.parse(iso || '')) ? `${iso.slice(11, 16)} UTC` : '');
const BOARD_ICON = '<svg viewBox="0 0 16 16" aria-hidden="true"><path fill="currentColor" d="M6 2h4v12H6zM1 7h4v7H1zm10 2h4v5h-4z"/></svg>';
export function noticesHtml(n) {
  const w = n?.notices;
  const items = (w?.items || []).filter((x) => x && /^[\w.-]+\/[\w.-]+$/.test(x.repo || '') && Number(x.repos) > 0);
  if (!items.length) return '';
  const max = Math.max(...items.map((x) => +x.repos));
  const approx = items.some((x) => x.approx);
  const total = items.reduce((s, x) => s + +x.repos, 0);
  const hiItems = items.filter((x) => x.hi);
  const hiTotal = hiItems.reduce((s, x) => s + +x.repos, 0);
  const board = [...new Set(items.flatMap((x) => x.board || []))];
  const roundTip = approx ? ' GitHub rounds its biggest counts (for example 3.4k), so the total is approximate.' : '';
  const tile = (num, label, tip, cls = '') => `<div class="dw-tile ${cls}" title="${esc(tip)}"><b>${esc(num)}</b><span>${esc(label)}</span></div>`;
  const tiles = [
    tile(items.length, items.length === 1 ? 'notice' : 'notices', 'DMCA notices in this wave, each one a row below.'),
    tile(`${approx ? '≈' : ''}${kCount(total)}`, 'repos disabled', `Repositories GitHub applied the notices to, forks included.${roundTip}`),
    hiItems.length && w.highlight ? tile(`${approx ? '≈' : ''}${kCount(hiTotal)}`, w.highlight, `Of those, the repositories in the ${w.highlight} rows.${roundTip}`, 'is-hi') : '',
    board.length ? tile(board.length, 'on our board', `Builds we track that went down: ${board.join(', ')}.`, 'is-board') : '',
  ].join('');
  const rows = items.map((x) => {
    const [owner, name] = x.repo.split('/');
    const url = httpsUrl(x.url);
    const count = x.approx ? kCount(+x.repos) : String(+x.repos);
    const tip = `${url ? 'Open the notice. ' : ''}${x.at ? `GitHub blocked ${x.repo} at ${utcHm(x.at)}. ` : ''}It covers ${count} ${+x.repos === 1 ? 'repository' : 'repositories'}${x.approx ? ' (as GitHub rounds it)' : ''}${x.extra ? `, plus ${x.extra} more listed by name` : ''}.`;
    const inner = `<span class="dw-name"><span class="dw-owner">${esc(owner)}/</span>${esc(name)}</span><span class="dw-bar" aria-hidden="true"><i style="width:${Math.max(0.6, (100 * x.repos) / max).toFixed(1)}%"></i></span><span class="dw-n">${esc(count)}</span>`;
    const tags = [
      ...(x.board || []).map((b) => `<span class="dw-tag is-board" title="${esc(`${b} is a build on our board.`)}">${BOARD_ICON}${esc(b)}</span>`),
      x.extra ? `<span class="dw-tag" title="${esc(`The notice also names ${x.extra} repositories outside this fork network.`)}">+${esc(x.extra)} listed</span>` : '',
      x.note ? `<span class="dw-tag is-note">${esc(x.note)}</span>` : '',
    ].join('');
    return `<li class="dw-row${x.hi ? ' is-hi' : ''}">${url ? `<a class="dw-main" href="${esc(url)}" target="_blank" rel="noopener" title="${esc(tip)}">${inner}</a>` : `<span class="dw-main" title="${esc(tip)}">${inner}</span>`}${tags ? `<span class="dw-tags">${tags}</span>` : ''}</li>`;
  }).join('');
  const legend = hiItems.length && w.highlight
    ? `<div class="dw-legend"><span class="dw-key is-hi">${esc(w.highlight)}</span><span class="dw-key">${esc(w.other || 'Other projects')}</span>${board.length ? `<span class="dw-key is-board">${BOARD_ICON}On our board</span>` : ''}</div>`
    : '';
  return `<figure class="dmca-wave"><div class="dw-tiles">${tiles}</div>${legend}<ol class="dw-rows">${rows}</ol><figcaption>One bar per notice, sized by the repositories GitHub disabled. Tap a row to read the notice.</figcaption></figure>`;
}
