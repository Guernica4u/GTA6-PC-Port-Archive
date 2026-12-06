// One build's stats from PortWatch Lab (GET /api/lab/stats/<id>), drawn for players: on the main page they open
// under the build's card, on the Lab page in the Stats dialog (lab-stats.js). Redesigned 2026-12-06 (owner: the
// old view was hard to read and showed things players don't need), on Storytelling-with-Data lines:
//   - a snapshot card first: RT off and RT on side by side, so the two modes read at a glance, with the build's
//     name, the date and the site's mark, so a screenshot of it can be posted as it is;
//   - every section is titled with what it shows ("Typically 25 fps"), the detail is in a short line and tooltips;
//   - grey marks, colour only where it carries the point (reaching 30 fps, the parts that are broken);
//   - no gridlines, no frame rate by day, no evidence or version counts; the latest reports sit in a dropdown.
// Numbers are what testers reported in the last 30 days, before the Lab's own checks: the score on the card stays
// the number to quote. Everything from the API is escaped (graphics cards and processors are typed by testers).
import { MILESTONES } from './scoring.js';
import { LADDER, FEATURES } from './lab-engine.js';
import { t, tn, tr, locale } from './i18n.js';

const esc = (s) => String(s ?? '').replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]));
const num = (v, digits = 1) => (v == null || !Number.isFinite(+v) ? '–' : Number(v).toLocaleString(locale(), { maximumFractionDigits: digits }));
const share = (n, d) => (d ? n / d : 0);
const pc = (v) => `${Math.round(v * 100)}%`;
const median = (xs) => {
  const s = xs.filter(Number.isFinite).sort((a, b) => a - b);
  return s.length ? (s.length % 2 ? s[(s.length - 1) / 2] : (s[s.length / 2 - 1] + s[s.length / 2]) / 2) : null;
};
const stepName = (k) => (k === 'none' ? t('bs.noStart') : tr(`ms.${k}.label`, MILESTONES.find((m) => m.key === k)?.label || k));
const SMOOTH = 30; // the frame rate the Lab's scale treats as full marks, and players read as smooth

const svg = (d, cls = 'ic') => `<svg class="${cls}" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true" focusable="false">${d}</svg>`;
const IC = {
  gauge: svg('<path d="M4 17a8 8 0 1 1 16 0"/><path d="m12 17 4.2-5.6"/><circle cx="12" cy="17" r="1.2"/>'),
  chip: svg('<rect x="6" y="6" width="12" height="12" rx="2"/><path d="M9.5 9.5h5v5h-5zM9 2.5V6M15 2.5V6M9 18v3.5M15 18v3.5M2.5 9H6M2.5 15H6M18 9h3.5M18 15h3.5"/>'),
  crash: svg('<path d="M13.2 2.8 5 13.4h6l-1.2 7.8L18 10.6h-6z"/>'),
  people: svg('<circle cx="9" cy="8" r="3.2"/><path d="M3 19.5c.6-3.3 3-5.2 6-5.2s5.4 1.9 6 5.2"/><path d="M16 5.2a3 3 0 0 1 0 5.6M18 14.6c1.6.7 2.7 2.4 3 4.9"/>'),
  rayOn: svg('<circle cx="12" cy="12" r="3.6"/><path d="M12 2.5v3M12 18.5v3M2.5 12h3M18.5 12h3M5.3 5.3l2.1 2.1M16.6 16.6l2.1 2.1M5.3 18.7l2.1-2.1M16.6 7.4l2.1-2.1"/>'),
  rayOff: svg('<circle cx="12" cy="12" r="3.6"/><path d="M12 2.5v3M2.5 12h3M5.3 5.3l2.1 2.1M3 21 21 3"/>'),
  chev: svg('<path d="m6 9 6 6 6-6"/>', 'ic chev'),
};
// The site's mark (the same ring as the nav's), for the snapshot's corner.
const MARK = '<svg class="bs-mark" viewBox="0 0 32 32" aria-hidden="true"><defs><linearGradient id="bs-mark-g" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="#7a5cff"/><stop offset=".55" stop-color="#ff2e7e"/><stop offset="1" stop-color="#ff8a3d"/></linearGradient></defs><circle cx="16" cy="16" r="12" fill="none" stroke="currentColor" stroke-opacity=".18" stroke-width="5"/><circle cx="16" cy="16" r="12" fill="none" stroke="url(#bs-mark-g)" stroke-width="5" stroke-linecap="round" stroke-dasharray="52 76" transform="rotate(-90 16 16)"/></svg>';
const modeName = (m) => t('lab.rt', { mode: t(m === 'on' ? 'lab.rtOn' : 'lab.rtOff') });
const modePill = (m) => `<span class="rt-pill is-${m}">${m === 'on' ? IC.rayOn : IC.rayOff}${esc(modeName(m))}</span>`;

// ---------- loading ----------

export async function fetchBuildStats(id, base = '/api/lab/stats/') {
  const res = await fetch(`${base}${encodeURIComponent(id)}`, { credentials: 'same-origin' });
  if (!(res.headers.get('content-type') || '').includes('application/json')) throw new Error(`HTTP ${res.status}`);
  const data = await res.json();
  if (!res.ok) throw new Error(data.error || `HTTP ${res.status}`);
  return data;
}

export const statsSkeleton = () => `<div class="bs-skel" aria-busy="true" aria-label="${esc(t('bs.loading'))}"><i></i><i></i><i></i></div>`;
export const statsError = (msg) => `<p class="bs-error">${esc(t('bs.error'))} <small>${esc(msg)}</small> <button type="button" class="bs-retry" data-bs-retry>${esc(t('bs.retry'))}</button></p>`;

// ---------- the view ----------

// Draws the stats into `box`. opts: { mode, name, avatar, score, scoreMode, labUrl }. The mode picked in the
// snapshot drives the sections under it; charts are drawn at the width they have and redrawn when it changes.
export function renderStats(box, data, opts = {}) {
  const has = (m) => data.modes?.[m]?.reports > 0;
  const mode = has(opts.mode) ? opts.mode : has('on') && data.modes.on.reports >= (data.modes.off?.reports || 0) ? 'on' : 'off';
  const state = { data, opts, mode };
  box._bs = state;
  box.innerHTML = `<div class="bs-top">${snapshot(state)}${rtCompare(data)}</div><div class="bs-detail"></div>`;
  drawDetail(box);
  if (!box._bsWired) {
    box._bsWired = true;
    box.addEventListener('click', (ev) => {
      const b = ev.target.closest('[data-bs-mode]');
      if (!b || !box._bs || b.dataset.bsMode === box._bs.mode) return;
      box._bs.mode = b.dataset.bsMode;
      box.querySelectorAll('[data-bs-mode]').forEach((x) => { const on = x === b; x.classList.toggle('is-on', on); x.setAttribute('aria-checked', String(on)); });
      drawDetail(box);
    });
    let w = 0;
    new ResizeObserver(() => {
      const now = box.clientWidth;
      if (box._bs && now && Math.abs(now - w) > 24) { w = now; drawCharts(box); }
    }).observe(box);
  }
}

// RT off and RT on side by side: frame rate, memory use, crashes and testers, the better figure of
// each row picked out. Each column is a button that shows that mode's details below.
function snapshot({ data, opts, mode }) {
  const modes = ['off', 'on'];
  const col = (m) => {
    const s = data.modes[m];
    return { m, s, fps: s.fps?.n ? s.fps.median : null, vram: s.vram?.median ?? null, ram: s.ram?.median ?? null, crash: s.crashes?.perHour ?? null, testers: s.testers };
  };
  const cols = modes.map(col);
  const both = cols.every((c) => c.s.reports > 0);
  const best = (key, higher) => {
    if (!both) return null;
    const [a, b] = cols.map((c) => c[key]);
    if (a == null || b == null || Math.abs(a - b) < (key === 'fps' ? 1 : key === 'vram' ? 0.5 : 0.1)) return null;
    return (higher ? a > b : a < b) ? 'off' : 'on';
  };
  const win = { fps: best('fps', true), vram: best('vram', false), crash: best('crash', false) };
  const rows = [
    { k: 'fps', icon: IC.gauge, label: t('bs.rowFps'), val: (c) => (c.fps == null ? '–' : `${num(c.fps)}<small>fps</small>`) },
    { k: 'vram', icon: IC.chip, label: t('bs.rowMemory'), val: (c) => (c.vram == null && c.ram == null ? '–'
      : `${c.vram == null ? `${num(c.ram)}<small>GB RAM</small>` : `${num(c.vram)}<small>GB</small>`}${c.vram != null && c.ram != null ? `<span class="bs-cell-sub">${esc(t('bs.ramSub', { n: num(c.ram, 0) }))}</span>` : ''}`) },
    { k: 'crash', icon: IC.crash, label: t('bs.rowCrashes'), val: (c) => (c.crash == null ? '–' : num(c.crash)) },
    { k: 'testers', icon: IC.people, label: t('bs.rowTesters'), val: (c) => num(c.testers, 0) },
  ];
  const day = new Date(data.at || Date.now()).toLocaleDateString(locale(), { day: 'numeric', month: 'short', year: 'numeric' });
  const name = opts.name || data.build?.name || '';
  return `<div class="bs-snap">
    <div class="bs-snap-head">
      ${opts.avatar ? `<img class="bs-avatar" src="${esc(opts.avatar)}" alt="" loading="lazy" data-hide-on-error>` : `<span class="bs-avatar" aria-hidden="true">${esc(name.slice(0, 2))}</span>`}
      <div class="bs-snap-title"><b>${esc(name)}</b><span title="${esc(t('bs.daysTip'))}"><i class="bs-pulse" aria-hidden="true"></i>${esc(t('bs.days'))}<span class="vsep" aria-hidden="true"></span>${esc(day)}</span></div>
      ${Number.isFinite(opts.score) ? `<div class="bs-snap-score"><b>${num(opts.score)}<small>%</small></b>${opts.scoreMode ? modePill(opts.scoreMode) : ''}</div>` : ''}
    </div>
    <div class="bs-glance" role="radiogroup" aria-label="${esc(t('race.rtLabel'))}">
      <div class="bs-glance-labels" aria-hidden="true"><span></span>${rows.map((r) => `<span>${r.icon}${esc(r.label)}</span>`).join('')}</div>
      ${cols.map((c) => `<button type="button" class="bs-col${c.m === mode ? ' is-on' : ''}" role="radio" aria-checked="${c.m === mode}" data-bs-mode="${c.m}" ${c.s.reports ? '' : 'disabled'} title="${esc(t('bs.pick', { mode: modeName(c.m) }))}">
        <span class="bs-col-head">${modePill(c.m)}</span>
        ${rows.map((r) => `<span class="bs-cell${win[r.k] === c.m ? ' is-best' : ''}" aria-label="${esc(r.label)}">${r.val(c)}</span>`).join('')}
      </button>`).join('')}
    </div>
    <p class="bs-snap-foot">${MARK}<b>PortWatch<em>VI</em></b><span>portwatch-vi.xyz</span><span class="bs-snap-rule">${esc(t('lab.rule'))}</span></p>
  </div>`;
}

// The same graphics cards tested both ways, as a dumbbell per card: what turning ray tracing on costs (or gains).
function rtCompare(data) {
  const rows = (data.sameCards || []).filter((r) => r.off?.median != null && r.on?.median != null).slice(0, 6);
  if (rows.length < 2) return '';
  const diff = median(rows.map((r) => r.on.median - r.off.median));
  const title = Math.abs(diff) < 1 ? t('bs.rtSame') : diff < 0 ? t('bs.rtCost', { n: num(-diff, 0) }) : t('bs.rtGain', { n: num(diff, 0) });
  const max = Math.max(SMOOTH, ...rows.flatMap((r) => [r.off.median, r.on.median])) * 1.08;
  const x = (v) => `${(v / max) * 100}%`;
  return `<section class="bs-sec bs-rt">
    <h4>${esc(title)}</h4>
    <p class="bs-sub">${esc(t('bs.rtSub'))}<span class="bs-legend"><span><i class="bs-dot is-off"></i>${esc(modeName('off'))}</span><span><i class="bs-dot is-on"></i>${esc(modeName('on'))}</span></span></p>
    <div class="bs-rows">${rows.map((r) => {
      const lo = Math.min(r.off.median, r.on.median), hi = Math.max(r.off.median, r.on.median);
      return `<div class="bs-row" title="${esc(`${r.card}: ${modeName('off')} ${num(r.off.median)} fps (${tn('bs.reports', r.off.n)}) | ${modeName('on')} ${num(r.on.median)} fps (${tn('bs.reports', r.on.n)})`)}">
        <span class="bs-name">${esc(r.card)}</span>
        <span class="bs-dumb"><i class="bs-ref" style="left:${x(SMOOTH)}"></i><i class="bs-link" style="left:${x(lo)};width:calc(${x(hi)} - ${x(lo)})"></i><i class="bs-dot is-off" style="left:${x(r.off.median)}"></i><i class="bs-dot is-on" style="left:${x(r.on.median)}"></i></span>
        <span class="bs-val">${num(r.off.median)} <small>→</small> <b>${num(r.on.median)}</b></span>
      </div>`;
    }).join('')}</div>
  </section>`;
}

function drawDetail(box) {
  const { data, mode } = box._bs;
  const s = data.modes[mode];
  const el = box.querySelector('.bs-detail');
  if (!s?.reports) { el.innerHTML = `<p class="bs-empty">${esc(t('bs.none', { mode: modeName(mode) }))}</p>`; return; }
  el.innerHTML = `
    <p class="bs-detail-head">${esc(t('bs.details'))} ${modePill(mode)}${s.reports < 5 ? `<span class="bs-early">${esc(tn('bs.early', s.reports))}</span>` : ''}</p>
    <div class="bs-grid">
      ${fpsSection(s)}
      ${cardsSection(s)}
      ${reachSection(s)}
      ${crashSection(s)}
      ${memorySection(s)}
      ${looksSection(s, mode)}
    </div>
    ${recentList(data.recent || [])}`;
  drawCharts(box);
}

// ---------- frame rate: the typical figure, the middle half on a 0-60 scale, then the histogram ----------

const verdict = (fps) => (fps < 20 ? 'rough' : fps < SMOOTH ? 'okay' : fps < 60 ? 'smooth' : 'great');
// Reports at 30 fps or more, from the histogram's groups (a group that straddles 30 counts in proportion).
function atLeast30(f) {
  const g = f.groups;
  if (!g?.counts?.length) return null;
  const total = g.counts.reduce((a, b) => a + b, 0);
  let n = 0;
  g.counts.forEach((c, i) => {
    const lo = g.start + i * g.width, hi = g.openTop && i === g.counts.length - 1 ? Infinity : lo + g.width;
    n += lo >= SMOOTH ? c : hi > SMOOTH ? c * ((hi - SMOOTH) / (hi - lo)) : 0;
  });
  return total ? n / total : null;
}

function fpsSection(s) {
  const f = s.fps;
  if (!f?.n) return `<section class="bs-sec bs-wide"><h4>${esc(t('bs.rowFps'))}</h4><p class="bs-empty">${esc(t('bs.fpsNone'))}</p></section>`;
  const v = verdict(f.median);
  const top = Math.max(60, Math.ceil((f.p75 * 1.25) / 10) * 10);
  const x = (n) => `${Math.min(100, (n / top) * 100)}%`;
  const hit = atLeast30(f);
  return `<section class="bs-sec bs-wide bs-fps">
    <h4>${esc(t('bs.fpsTitle', { n: num(f.median) }))} <span class="bs-verdict is-${v}">${esc(t(`bs.verdict.${v}`))}</span></h4>
    <p class="bs-sub">${esc(t('bs.fpsMiddle', { lo: num(f.p25), hi: num(f.p75) }))}${hit != null ? `<span class="vsep" aria-hidden="true"></span>${esc(t('bs.fps30', { p: pc(hit) }))}` : ''}</p>
    <div class="bs-range" role="img" aria-label="${esc(`${t('bs.fpsTitle', { n: num(f.median) })}. ${t('bs.fpsMiddle', { lo: num(f.p25), hi: num(f.p75) })}`)}">
      <span class="bs-range-track"><i class="bs-range-zone" style="left:${x(SMOOTH)}"></i><i class="bs-range-band" style="left:${x(f.p25)};width:calc(${x(f.p75)} - ${x(f.p25)})"></i><i class="bs-range-dot" style="left:${x(f.median)}"><b>${num(f.median)}</b></i></span>
      <span class="bs-range-ticks">${[0, SMOOTH, 60, top > 60 ? top : null].filter((n) => n != null).map((n) => `<i style="left:${x(n)}">${n}</i>`).join('')}</span>
    </div>
    <div class="bs-chart" data-chart="hist"></div>
  </section>`;
}

// Columns of reports per frame-rate group, counts on top, no axis lines: the groups from 30 fps up in colour.
function histogram(f, W) {
  const { width: bw, counts, start, openTop } = f.groups || { ...f.hist, start: 0 };
  if (!counts?.length) return '';
  const H = 150, T = 18, B = 22, L = 4, R = 4;
  const ph = H - T - B, pw = W - L - R;
  const max = Math.max(...counts, 1);
  const band = pw / counts.length;
  const barW = Math.max(3, Math.min(40, band - 4));
  const label = (i) => (openTop && i === counts.length - 1 ? `${start + i * bw}+` : `${start + i * bw}–${start + (i + 1) * bw}`);
  const every = Math.ceil(counts.length / Math.max(2, Math.floor(pw / 52)));
  const xAt = (fps) => L + ((fps - start) / (bw * counts.length)) * pw;
  const cols = counts.map((n, i) => {
    const h = (n / max) * ph;
    const bx = L + i * band + (band - barW) / 2;
    const smooth = start + i * bw >= SMOOTH;
    return `<g class="bs-col-g" data-tip="${esc(`${label(i)} fps: ${tn('bs.reports', n)}`)}"><rect x="${L + i * band}" y="${T}" width="${band}" height="${ph + B}" fill="transparent"/>
      ${h > 0 ? `<rect class="bs-bar${smooth ? ' is-smooth' : ''}" x="${bx}" y="${T + ph - h}" width="${barW}" height="${h}" rx="${Math.min(4, barW / 2)}"/>` : ''}
      ${n && band >= 16 ? `<text class="bs-n" x="${bx + barW / 2}" y="${T + ph - h - 5}" text-anchor="middle">${n}</text>` : ''}
      ${i % every === 0 ? `<text class="bs-tick" x="${L + i * band}" y="${H - 6}">${start + i * bw}</text>` : ''}</g>`;
  }).join('');
  const m = xAt(f.median);
  const ref = SMOOTH > start && SMOOTH < start + bw * counts.length ? xAt(SMOOTH) : null;
  return `<svg class="bs-svg" width="${W}" height="${H}" viewBox="0 0 ${W} ${H}" role="img" aria-label="${esc(t('bs.histLabel', { n: num(f.median) }))}">
    <line class="bs-base" x1="${L}" x2="${W - R}" y1="${T + ph}" y2="${T + ph}"/>${cols}
    ${ref != null ? `<line class="bs-ref-line" x1="${ref}" x2="${ref}" y1="${T - 6}" y2="${T + ph}"/><text class="bs-ref-label" x="${ref + 4}" y="${T - 8}">30 fps</text>` : ''}
    <line class="bs-med-line" x1="${m}" x2="${m}" y1="${T - 2}" y2="${T + ph}"/></svg>`;
}

function drawCharts(box) {
  const { mode, data } = box._bs || {};
  const s = data?.modes?.[mode];
  box.querySelectorAll('[data-chart="hist"]').forEach((el) => {
    el.innerHTML = s?.fps?.n ? histogram(s.fps, Math.max(260, Math.floor(el.clientWidth))) : '';
  });
}

// Median frame rate by graphics card, fastest first: cards that average 30 fps in colour, a line at 30.
function cardsSection(s) {
  const rows = [...(s.fps?.byCard || [])].filter((r) => r.median != null).sort((a, b) => b.median - a.median).slice(0, 10);
  if (!rows.length) return '';
  const smooth = rows.filter((r) => r.median >= SMOOTH).length;
  const max = Math.max(SMOOTH, ...rows.map((r) => r.median)) * 1.05;
  const x = (v) => `${(v / max) * 100}%`;
  return `<section class="bs-sec bs-cards">
    <h4>${esc(smooth ? t('bs.cardsTitle', { n: smooth, total: rows.length }) : t('bs.cardsNone'))}</h4>
    <p class="bs-sub">${esc(t('bs.cardsSub'))}</p>
    <div class="bs-rows">${rows.map((r) => `<div class="bs-row" title="${esc(`${r.card}: ${tn('bs.cardTip', r.n, { fps: num(r.median) })}`)}">
      <span class="bs-name">${esc(r.card)}</span>
      <span class="bs-track"><i class="bs-ref" style="left:${x(SMOOTH)}"></i><i class="bs-fill${r.median >= SMOOTH ? ' is-smooth' : ''}" style="--w:${x(r.median)}"></i></span>
      <span class="bs-val"><b>${num(r.median)}</b> <small>fps</small></span>
    </div>`).join('')}</div>
  </section>`;
}

// How far testers get, in one bar: Playable in colour, the steps where the rest stop in greys.
function reachSection(s) {
  const total = s.ladder.reduce((a, b) => a + b, 0);
  if (!total) return '';
  const segs = LADDER.map((k, i) => ({ k, n: s.ladder[i] })).reverse().filter((x) => x.n > 0);
  const playable = share(s.ladder[s.ladder.length - 1], total);
  const rest = segs.filter((x) => x.k !== 'playable').sort((a, b) => b.n - a.n)[0];
  return `<section class="bs-sec">
    <h4>${esc(t('bs.reachTitle', { p: pc(playable) }))}</h4>
    <p class="bs-sub">${rest ? esc(t('bs.reachRest', { step: stepName(rest.k), p: pc(share(rest.n, total)) })) : esc(t('bs.reachAll'))}</p>
    <div class="bs-stack">${segs.map((x, i) => `<i class="bs-seg s-${x.k}" style="flex:${x.n}" title="${esc(t('bs.reachTip', { step: stepName(x.k), n: num(x.n, 0), total: num(total, 0) }))}">${share(x.n, total) >= 0.12 ? `<b>${pc(share(x.n, total))}</b>` : ''}</i>`).join('')}</div>
    <p class="bs-keys">${segs.slice(0, 4).map((x) => `<span><i class="bs-key s-${x.k}"></i>${esc(stepName(x.k))}</span>`).join('')}</p>
  </section>`;
}

// Crashes as players say it ("about 1 crash every 2 hours"), with the share of sessions that had none.
function crashSection(s) {
  const c = s.crashes;
  if (!c?.sessions) return '';
  const free = share(c.crashFree, c.sessions);
  const ph = c.perHour;
  const title = ph == null ? t('bs.crashNone') : ph < 0.2 ? t('bs.crashRare') : ph < 1 ? t('bs.crashEvery', { n: num(1 / ph, 0) }) : t('bs.crashHour', { n: num(ph) });
  return `<section class="bs-sec">
    <h4>${esc(title)}</h4>
    <p class="bs-sub">${esc(t('bs.crashFree', { p: pc(free) }))}</p>
    <div class="bs-stack bs-crash"><i class="bs-seg is-ok" style="flex:${c.crashFree}">${free >= 0.12 ? `<b>${pc(free)}</b>` : ''}</i><i class="bs-seg is-bad" style="flex:${c.sessions - c.crashFree}">${1 - free >= 0.12 ? `<b>${pc(1 - free)}</b>` : ''}</i></div>
    <p class="bs-keys"><span><i class="bs-key is-ok"></i>${esc(t('bs.noCrash'))}</span><span><i class="bs-key is-bad"></i>${esc(t('bs.crashed'))}</span></p>
  </section>`;
}

// Memory: what it uses, then how often each size of card ran out of video memory.
function memorySection(s) {
  const v = s.vram, r = s.ram;
  if (!v?.answered && !r?.answered) return '';
  const title = v?.median != null ? t('bs.memTitle', { n: num(v.median) }) : t('bs.memTitleRam', { n: num(r.median) });
  const sub = v?.median != null && r?.median != null ? t('bs.memRam', { n: num(r.median), p: pc(share(r.out, r.answered)) }) : '';
  const caps = (v?.byCap || []).filter((c) => c.reports >= 2);
  return `<section class="bs-sec">
    <h4>${esc(title)}</h4>
    ${sub ? `<p class="bs-sub">${esc(sub)}</p>` : ''}
    ${caps.length ? `<p class="bs-mini">${esc(t('bs.memCaps'))}</p><div class="bs-rows">${caps.map((c) => {
      const out = share(c.out, c.reports);
      return `<div class="bs-row" title="${esc(t('bs.memCapTip', { out: num(c.out, 0), n: num(c.reports, 0) }))}">
        <span class="bs-name">${esc(t('bs.memCard', { gb: num(c.gb) }))}</span>
        <span class="bs-track"><i class="bs-fill${out >= 0.25 ? ' is-bad' : ''}" style="--w:${pc(out)}"></i></span>
        <span class="bs-val"><b>${pc(out)}</b> <small>${esc(t('bs.ranOut'))}</small></span>
      </div>`;
    }).join('')}</div>` : ''}
  </section>`;
}

// How it looks: what most testers say about the picture, then the parts that work least often first.
function looksSection(s, mode) {
  const pics = (s.picture || []).map((n, i) => ({ i, n }));
  const ratings = pics.reduce((a, b) => a + b.n, 0);
  const feats = FEATURES.filter((f) => !(mode === 'off' && f.key === 'raytracing')) // with RT off there are none, by design
    .map((f) => { const c = s.features?.[f.key] || [0, 0, 0]; const n = c[0] + c[1] + c[2]; return { key: f.key, c, n, yes: share(c[0], n), part: share(c[1], n) }; })
    .filter((f) => f.n > 0).sort((a, b) => a.yes - b.yes);
  if (!ratings && !feats.length) return '';
  const most = pics.slice().sort((a, b) => b.n - a.n)[0];
  const weak = feats.filter((f) => f.yes < 0.6);
  return `<section class="bs-sec">
    ${ratings ? `<h4>${esc(t('bs.lookTitle', { label: t(`bs.pic.${most.i}`) }))}</h4>
    <p class="bs-sub">${esc(t('bs.lookSub'))}</p>
    <div class="bs-stack bs-pic">${pics.slice().reverse().filter((p) => p.n).map((p) => `<i class="bs-seg p-${p.i}" style="flex:${p.n}" title="${esc(`${t(`bs.pic.${p.i}`)}: ${pc(share(p.n, ratings))}`)}">${share(p.n, ratings) >= 0.12 ? `<b>${pc(share(p.n, ratings))}</b>` : ''}</i>`).join('')}</div>` : ''}
    ${feats.length ? `<p class="bs-mini">${esc(weak.length ? t('bs.featWeak', { list: weak.slice(0, 3).map((f) => t(`bs.feat.${f.key}`)).join(', ') }) : t('bs.featOk'))}</p>
    <div class="bs-rows bs-feats">${feats.map((f) => `<div class="bs-row${f.yes < 0.6 ? ' is-weak' : ''}" title="${esc(t('bs.featTip', { yes: num(f.c[0], 0), partly: num(f.c[1], 0), no: num(f.c[2], 0) }))}">
      <span class="bs-name">${esc(t(`bs.feat.${f.key}`))}</span>
      <span class="bs-track"><i class="bs-fill" style="--w:${pc(f.yes)}"></i><i class="bs-fill is-part" style="--w:${pc(f.part)};--at:${pc(f.yes)}"></i></span>
      <span class="bs-val"><b>${pc(f.yes)}</b></span>
    </div>`).join('')}</div>
    <p class="bs-keys"><span><i class="bs-key is-yes"></i>${esc(t('bs.works'))}</span><span><i class="bs-key is-part"></i>${esc(t('bs.partly'))}</span></p>` : ''}
  </section>`;
}

// The latest reports, folded away: who sent them is never shown, times are rounded down to the hour.
function recentList(rows) {
  if (!rows.length) return '';
  const when = (ms) => new Date(ms).toLocaleString(locale(), { day: 'numeric', month: 'short', hour: '2-digit', minute: '2-digit' });
  return `<details class="bs-recent"><summary>${esc(t('bs.recent'))} <small>${rows.length}</small>${IC.chev}</summary>
    <div class="bs-scroll"><table><thead><tr><th>${esc(t('bs.colWhen'))}</th><th>${esc(t('bs.colCard'))}</th><th>${esc(t('bs.colCpu'))}</th><th class="num">${esc(t('bs.colFps'))}</th><th>${esc(t('bs.colRt'))}</th><th>${esc(t('bs.colReached'))}</th></tr></thead>
    <tbody>${rows.map((r) => `<tr><td>${esc(when(r.at))}</td><td>${esc(r.gpu || '–')}</td><td>${esc(r.cpu || '–')}</td><td class="num">${num(r.fps)}</td><td>${modePill(r.rt === 'on' ? 'on' : 'off')}</td><td>${esc(stepName(r.reached))}</td></tr>`).join('')}</tbody></table></div>
  </details>`;
}
