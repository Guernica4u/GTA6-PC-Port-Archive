// PortWatch Lab page (lab/index.html): builds being tested, the report form, specs, nominations, profile.
// Talks to functions/api/lab (same site) and reads the scores from data/community.json (the main bar and the race on the homepage since 2026-11-30).
import { GPUS, CPUS, parseDxDiag, parseFrameLog, parseBenchmarkSummary, LOG_RULE } from './lab-hardware.js';
import { LADDER, LADDER_LABELS, PICTURE_STEPS, FEATURES, SETTINGS_RULE, UPSCALERS, LAB_TRACKS, RT_CHOICES, FIDELITY_FULL_FPS, POINTS, LAB_MIN_TESTERS, LAB_ENOUGH_TESTERS, modeTesters, modeMissing, modeCounts, modeToGo, LAB_PART_MARKS, testerPoints, labNotice, labGpus, labSystems, labSystemMark, checkReport } from './lab-engine.js';
import { openStats, statsOpenFor, closeStats, ago } from './lab-stats.js';
import { shouldAskLab, labAnswered } from './lab-session.js';
import { MOD_CATEGORIES } from './mods-shared.js';

const $ = (s, el = document) => el.querySelector(s);
const $$ = (s, el = document) => [...el.querySelectorAll(s)];
const esc = (s) => String(s ?? '').replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]));
const state = { me: null, builds: [], community: null, log: null, gate: null };
// Small line icons (24×24, drawn in currentColor), so the cards show counts with a picture instead of words.
const svg = (d, cls = '') => `<svg class="ic${cls ? ` ${cls}` : ''}" viewBox="0 0 24 24" aria-hidden="true">${d}</svg>`;
// A build's code: GitHub `owner/name`, or `host/owner/name` when its official repository is elsewhere
// (2026-12-02: Darner on codefloe.com; its GitHub copy is an unofficial mirror).
const repoLink = (repo) => {
  const other = /^[a-z0-9-]+(?:\.[a-z0-9-]+)+\/[A-Za-z0-9_.-]+\/[A-Za-z0-9_.-]+$/i.test(repo);
  const host = other ? repo.split('/')[0].toLowerCase() : 'github.com';
  const name = other ? host.replace(/^git\./, '').replace(/\.[^.]+$/, '').replace(/^./, (c) => c.toUpperCase()) : 'GitHub';
  return { url: `https://${other ? repo : `github.com/${repo}`}`, label: other ? repo : `github.com/${repo}`, name, icon: other ? ICON.code : ICON.gh };
};
const ICON = {
  code: svg('<path d="m16 18 6-6-6-6M8 6l-6 6 6 6"/>'),
  gh: '<svg class="ic gh" viewBox="0 0 16 16" aria-hidden="true"><path fill="currentColor" stroke="none" d="M8 0C3.58 0 0 3.58 0 8c0 3.54 2.29 6.53 5.47 7.59.4.07.55-.17.55-.38 0-.19-.01-.82-.01-1.49-2.01.37-2.53-.49-2.69-.94-.09-.23-.48-.94-.82-1.13-.28-.15-.68-.52-.01-.53.63-.01 1.08.58 1.23.82.72 1.21 1.87.87 2.33.66.07-.52.28-.87.51-1.07-1.78-.2-3.64-.89-3.64-3.95 0-.87.31-1.59.82-2.15-.08-.2-.36-1.02.08-2.12 0 0 .67-.21 2.2.82.64-.18 1.32-.27 2-.27.68 0 1.36.09 2 .27 1.53-1.04 2.2-.82 2.2-.82.44 1.1.16 1.92.08 2.12.51.56.82 1.27.82 2.15 0 3.07-1.87 3.75-3.65 3.95.29.25.54.73.54 1.48 0 1.07-.01 1.93-.01 2.2 0 .21.15.46.55.38A8.01 8.01 0 0 0 16 8c0-4.42-3.58-8-8-8z"/></svg>',
  users: svg('<path d="M16 21v-2a4 4 0 0 0-4-4H6a4 4 0 0 0-4 4v2"/><circle cx="9" cy="7" r="4"/><path d="M22 21v-2a4 4 0 0 0-3-3.87M16 3.13a4 4 0 0 1 0 7.75"/>'),
  camera: svg('<path d="M23 19a2 2 0 0 1-2 2H3a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h4l2-3h6l2 3h4a2 2 0 0 1 2 2z"/><circle cx="12" cy="13" r="4"/>'),
  crash: svg('<path d="M10.3 3.9 1.8 18a2 2 0 0 0 1.7 3h17a2 2 0 0 0 1.7-3L13.7 3.9a2 2 0 0 0-3.4 0z"/><path d="M12 9v4M12 17h.01"/>'),
  flag: svg('<path d="M4 15s1-1 4-1 5 2 8 2 4-1 4-1V3s-1 1-4 1-5-2-8-2-4 1-4 1z"/><path d="M4 22v-7"/>'),
  clock: svg('<circle cx="12" cy="12" r="9"/><path d="M12 7v5l3 2"/>'),
  chart: svg('<path d="M3 3v18h18"/><path d="M8 16v-4M13 16V8M18 16v-6"/>'),
  gauge: svg('<path d="M4 17a8 8 0 1 1 16 0"/><path d="m12 17 4.2-5.6"/><circle cx="12" cy="17" r="1.2" fill="currentColor" stroke="none"/>'),
  file: svg('<path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8z"/><path d="M14 2v6h6"/>'),
  lock: svg('<rect x="5" y="11" width="14" height="10" rx="2"/><path d="M8 11V8a4 4 0 0 1 8 0v3"/>'),
  out: svg('<path d="M9 21H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h4"/><path d="m16 17 5-5-5-5M21 12H9"/>'),
  log: svg('<path d="M3 12h4l3-8 4 16 3-8h4"/>'),
  check: svg('<path d="M20 6 9 17l-5-5"/>'),
  cross: svg('<path d="M18 6 6 18M6 6l12 12"/>'),
  chevron: svg('<path d="m6 9 6 6 6-6"/>'),
};
// The parts of a score a build still lacks (modeMissing): their mark, short name on the card and full name.
const PART_ICON = Object.fromEntries(Object.entries(LAB_PART_MARKS).map(([k, d]) => [k, svg(d)]));
const PART_SHORT = { perf: 'Frame rate', render: 'Fidelity', memory: 'Memory' };
const PART_NAMES = Object.fromEntries(LAB_TRACKS.map((tr) => [tr.key, tr.label]));
// A ladder step's name without its explanation: "In the world (drawn, however broken)" → "In the world".
const stepName = (k) => String(LADDER_LABELS[k] || k).replace(/\s*\(.*\)$/, '');
const stepHint = (k) => String(LADDER_LABELS[k] || '').match(/\((.*)\)$/)?.[1] || '';

async function getJson(url) {
  const res = await fetch(url, { credentials: 'same-origin', cache: 'no-cache' });
  const type = res.headers.get('content-type') || '';
  if (!type.includes('application/json')) throw new Error(res.status === 404 ? 'The Lab API isn\'t running here.' : `HTTP ${res.status}`);
  const body = await res.json();
  if (!res.ok) throw new Error(body.error || `HTTP ${res.status}`); // e.g. 503 "The Lab is not set up yet."
  return body;
}
async function post(path, body) {
  const res = await fetch(`../api/lab/${path}`, { method: 'POST', credentials: 'same-origin', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) });
  const data = await res.json().catch(() => ({ error: `HTTP ${res.status}` }));
  if (!res.ok) throw Object.assign(new Error(data.error || 'Failed'), { data });
  return data;
}
function flash(html, bad = false) {
  const el = $('#flash');
  el.innerHTML = html;
  el.classList.toggle('danger', bad);
  el.classList.remove('hidden');
  el.scrollIntoView({ block: 'nearest', behavior: 'smooth' });
}

// "It worked": a dialog with a checkmark that draws itself, after a report, a PC or a nomination is saved.
// The first real tester (2026-11-29) missed the banner at the top of the page and took the emptied form
// for lost work. Errors still use the banner. `actions`: [{ label, go }], the first one is the main button.
const doneDlg = document.createElement('dialog');
doneDlg.className = 'lab-done';
doneDlg.setAttribute('aria-labelledby', 'lab-done-title');
document.body.append(doneDlg);
doneDlg.addEventListener('click', (ev) => { if (ev.target === doneDlg) doneDlg.close(); });
function done(title, html, actions = [{ label: 'Done' }]) {
  if (doneDlg.open) doneDlg.close();
  doneDlg.innerHTML = `
    <svg class="done-check" viewBox="0 0 52 52" aria-hidden="true"><circle cx="26" cy="26" r="23"/><path d="M15 27l7.5 7.5L37.5 19"/></svg>
    <h2 id="lab-done-title">${esc(title)}</h2>
    <div class="done-body">${html}</div>
    <div class="done-actions">${actions.map((a, i) => `<button type="button" class="btn${i === 0 ? ' primary' : ''}" data-i="${i}">${esc(a.label)}</button>`).join('')}</div>`;
  doneDlg.querySelectorAll('[data-i]').forEach((b) => b.addEventListener('click', () => { doneDlg.close(); actions[Number(b.dataset.i)].go?.(); }));
  doneDlg.showModal();
  doneDlg.querySelector('.btn.primary')?.focus();
}

// ---------- loading ----------

async function load() {
  const [me, builds, community] = await Promise.all([
    shouldAskLab()
      ? getJson('../api/lab/me').then((m) => { labAnswered(); return m; }).catch((e) => ({ signedIn: false, offline: e.message }))
      : { signedIn: false },
    getJson('../api/lab/builds').catch((e) => ({ builds: [], offline: e.message })),
    getJson(`../data/community.json`).catch(() => null),
  ]);
  // Signed-out visitors skip /me, so a failed builds call is what tells them the API is down.
  if (!me.signedIn && builds.offline) me.offline ||= builds.offline;
  Object.assign(state, { me, builds: builds.builds || [], endorsementsNeeded: builds.endorsementsNeeded || 5, community });
  // Who's signed in lives in the header (a chip with name, level and points, in the "Me" tab's place). The banner
  // under it is only for what needs saying: the API is down, a ban, or "log in first" on the pages that need it.
  const box = $('#signin');
  const login = `../api/lab/login?next=${encodeURIComponent('/lab/' + location.hash)}`;
  const who = $('#who');
  box.classList.remove('danger', 'gate');
  if (me.offline) {
    state.gate = 'always';
    box.innerHTML = `The Lab's server side isn't available here (${esc(me.offline)}). You can still look around.`;
    who.innerHTML = '<a href="#me" data-nav="me">Me</a>';
  } else if (!me.signedIn) {
    state.gate = 'forms';
    box.innerHTML = `${ICON.lock}<span><b>Log in to take part.</b> <span class="muted">For members of the PortWatch Lab server on Fluxer.</span></span><a class="btn primary" href="${login}">Log in with Fluxer</a>`;
    box.classList.add('gate');
    who.innerHTML = `<a class="login" href="${login}">Log in</a>`;
  } else {
    state.gate = me.banned != null ? 'always' : null;
    if (me.banned != null) {
      box.innerHTML = `<b>You're banned from the PortWatch Lab${me.banned ? ` (${esc(me.banned)})` : ''}</b>, so you can't send reports, PCs, nominations or flags.`;
      box.classList.add('danger');
    }
    who.innerHTML = `<a class="who" href="#me" data-nav="me" title="${esc(me.user.name)}: ${esc(me.user.level.name)}, ${me.user.points} points">
      <span class="who-name">${esc(me.user.name)}</span><span class="lvl lvl-${Number(me.user.level.level) || 0}">${esc(me.user.level.name)}</span><span class="who-pts">${me.user.points}<small>pts</small></span></a>`;
  }
  // The sign-in callback sends problems back as #error=<message>.
  const err = location.hash.match(/^#error=(.*)$/)?.[1];
  if (err) { let text = err; try { text = decodeURIComponent(err); } catch { /* keep it raw */ } flash(esc(text), true); }
  renderBuilds(); renderSpecs(); renderReportForm(); renderMe();
  route();
}

// ---------- builds ----------

const pct = (v) => `${Math.round(v * 100)}%`;
// Points a plain report earns (testerPoints): the most on a build still short of LAB_MIN_TESTERS, less as its
// testers in the RT mode tested rise (the homepage's race shows the same).
const NEED_EARN = POINTS.newBuild;
const CURVE = `Builds with fewer testers pay more: ${POINTS.newBuild} points under ${LAB_MIN_TESTERS} testers in the RT mode you test, ${testerPoints(LAB_ENOUGH_TESTERS)} at ${LAB_ENOUGH_TESTERS}, never under ${POINTS.floor}.`;
const needTip = `A report here earns ${NEED_EARN} points, the most any build pays, while the build has under ${LAB_MIN_TESTERS} testers in that RT mode, and ${POINTS.screenshot} more with a 4K screenshot.`;
// Not on the site's bar yet: no RT mode has LAB_MIN_TESTERS testers and every part of its score measured (modeCounts).
const isShort = (b) => !modeCounts(state.community?.builds?.[b.id], '');
// What a plain report on build `id` earns now in each RT mode.
const pointsFor = (id) => {
  const entry = state.community?.builds?.[id];
  return { off: testerPoints(modeTesters(entry, 'off')), on: testerPoints(modeTesters(entry, 'on')) };
};
// The points a build's pill shows: its better-paying RT mode, leaving out one a known issue is about (no sending
// testers there for points).
const shownPoints = (id) => {
  const pts = pointsFor(id);
  const noted = labNotice(id)?.mode;
  return Math.max(...['off', 'on'].filter((m) => m !== noted).map((m) => pts[m]));
};
// The systems and graphics-card brands a build runs on, from testers' reports (labSystems and labGpus in
// lab-engine.js), as on the homepage: a chip for each, struck through where it runs badly; figures in the tooltips.
function runsTags(id) {
  const entry = state.community?.builds?.[id];
  const chip = (g, few, cls, cards, mark = '') => {
    const on = cards ? ' cards' : '';
    const note = few.map((v) => `Not enough reports from ${v}${on} yet.`).join(' ');
    const tip = g.only ? `Runs on ${g.name} only.`
      : g.assumed ? `Counted as a ${g.name} build: fewer than 5 reports from ${g.name} yet to measure it.`
      : g.works ? `Runs on ${g.name}${on}: ${g.fps} fps with RT ${g.mode}, from ${g.reports} reports.`
      : `Runs badly on ${g.name}${on}: ${g.fps} fps with RT ${g.mode} from ${g.reports} reports, against ${g.best.fps} fps on ${g.best.name}${on}.`;
    return `<span class="${cls}${g.works ? '' : ' is-poor'}" title="${esc(note ? `${tip} ${note}` : tip)}">${mark}<span>${esc(g.name)}</span></span>`;
  };
  const os = labSystems(entry, id), gpu = labGpus(entry);
  return os.cards.map((g) => chip(g, os.few, `plat-tag plat-${g.name.toLowerCase()}`, false, labSystemMark(g.name))).join('')
    + gpu.cards.map((g) => chip(g, gpu.few, `gpu-tag gpu-${g.name.toLowerCase()}`, true)).join('');
}
function renderBuilds() {
  const c = state.community?.builds || {};
  // Open builds by the points a report earns, most first (owner, 2026-12-01), so the builds that need testers
  // lead. Among equal points, the best score so far first (owner, 2026-12-01: the most promising untested builds
  // get testers first), then those not on the bar yet, closest to it first (fewest reports to go, then most
  // testers). Nominations: closest to opening first. Newest first breaks ties (the API's own order).
  const scoreOf = (b) => c[b.id]?.lab?.score ?? -1;
  const trusted = Boolean(state.me?.signedIn && state.me.user.level.level >= 2);
  // Nominations only: a grey flag on every build card read as "this build is flagged" (owner, 2026-12-03: removed).
  const flagButton = (b) => ((state.me?.flagged || []).includes(b.id)
    ? `<span class="btn icon flagged" title="You flagged this" aria-label="You flagged this">${ICON.flag}</span>`
    : `<button class="btn icon" type="button" data-flag="${esc(b.id)}" data-name="${esc(b.name)}" title="Flag this build" aria-label="Flag ${esc(b.name)}">${ICON.flag}</button>`);
  // Split in two (owner, 2026-12-09: "split into needs testers and popular, then sort by how promising it is"):
  // builds still short of the site's bar, and builds on it. Both sorted by promise: the score so far (on a short
  // build only the parts already measured count), then the furthest step reached, then the share of PCs it runs
  // on, then most testers, newest first.
  const stepOf = (b) => LADDER.indexOf(c[b.id]?.lab?.reached ?? '');
  const promising = (a, b) => scoreOf(b) - scoreOf(a) || stepOf(b) - stepOf(a)
    || (c[b.id]?.worksShare ?? 0) - (c[a.id]?.worksShare ?? 0)
    || (b.testers || 0) - (a.testers || 0) || (b.created_at || 0) - (a.created_at || 0);
  const open = state.builds.filter((b) => b.status === 'testing');
  const needs = open.filter(isShort).sort(promising);
  const popular = open.filter((b) => !isShort(b)).sort(promising);
  // Retired by staff (owner, 2026-12-09): far behind and no longer tested. Shown greyed out, with their stats,
  // and closed to reports; their reports still count in testers' points and the site's totals.
  const retired = state.builds.filter((b) => b.status === 'retired').sort(promising);
  // Endorsement points, as the API counts them to open a build (an older cached answer has only the head count).
  const pointsOf = (b) => b.endorse_points ?? b.endorsements ?? 0;
  const waiting = state.builds.filter((b) => b.status === 'nominated')
    .sort((a, b) => pointsOf(b) - pointsOf(a) || (b.created_at || 0) - (a.created_at || 0));
  // A build card, drawn rather than written (owner, 2026-12-01: "too much text, too many dots"): the score as a big
  // number with its RT mode, the furthest step as a 5-step ladder, the testers still needed as a meter, the three
  // tracks as bars, and the counts as icon chips. The exact wording of each is in its tooltip.
  const ref = state.community?.reference || 'a reference PC';
  // The builds the signed-in tester has reported on (owner, 2026-12-09): greyed out, with a "Tested" chip, so the
  // ones they haven't tried stand out. An older API answer has only the 50 latest reports.
  const tested = new Set(state.me?.signedIn ? (state.me.tested || (state.me.reports || []).map((x) => x.build_id)) : []);
  const card = (b) => {
    const entry = c[b.id];
    // The scoring run also lists builds that have no reports yet, with only testers: 0, reports: 0 (no
    // `lab`, `gta` or `need`). Those show as "no score yet"; reading `need` on them stopped the whole page.
    const r = entry?.lab ? entry : null;
    const g = r?.gta || {};
    const tr = r?.lab?.tracks || {};
    const needText = (n, cards) => `needs ${n} more report${n === 1 ? '' : 's'}${cards ? ` on ${cards} more card${cards === 1 ? '' : 's'}` : ''}`;
    // One track: its name, a bar (a faint "ghost" behind it when fidelity counts less below FIDELITY_FULL_FPS), the figure.
    const track = (t) => {
      const has = t.key === 'perf' ? g.fps != null : t.key === 'render' ? g.render != null : g.vramGb != null || g.ramGb != null;
      const need = r.need?.[t.key] ?? 0;
      if (!has) return `<div class="trk wait" title="${esc(`${t.label}: ${needText(need, t.key === 'perf' ? r.need?.cards : 0)}`)}"><span>${esc(t.label)}</span><span class="bar"><i></i></span><span class="val muted">needs ${need}</span></div>`;
      const v = t.key === 'render' ? tr.renderCounted ?? tr.render : tr[t.key];
      const ghost = t.key === 'render' && tr.render != null && tr.renderCounted < tr.render - 0.005 ? tr.render : null;
      let val, tip;
      if (t.key === 'perf') {
        val = `<span><b>${g.fps}</b> fps</span>`;
        tip = `${g.fps} fps${r.fpsRange ? ` (likely ${r.fpsRange[0]}–${r.fpsRange[1]})` : ''} on ${ref}`;
      } else if (t.key === 'render') {
        val = `<b>${pct(g.render)}</b>`;
        tip = `${pct(g.render)} of the Series X picture${ghost != null ? `; counts ${pct(tr.renderCounted)} below ${FIDELITY_FULL_FPS} fps` : ''}`;
      } else {
        const gb = (n, over) => `<b>${n}${over ? '+' : ''}</b> GB`;
        val = [g.vramGb != null ? `<span>${gb(g.vramGb, r.memoryAtLeast?.vram)} <small>VRAM</small></span>` : '', g.ramGb != null ? `<span>${gb(g.ramGb, r.memoryAtLeast?.ram)} <small>RAM</small></span>` : ''].join('');
        tip = [g.vramGb != null ? `${r.memoryAtLeast?.vram ? 'over ' : ''}${g.vramGb} GB video memory` : '', g.ramGb != null ? `${r.memoryAtLeast?.ram ? 'over ' : ''}${g.ramGb} GB RAM` : ''].filter(Boolean).join(', ');
      }
      return `<div class="trk" title="${esc(`${t.label}: ${tip}`)}"><span>${esc(t.label)}</span><span class="bar">${ghost != null ? `<i class="ghost" style="width:${ghost * 100}%"></i>` : ''}<i style="width:${(v || 0) * 100}%"></i></span><span class="val">${val}</span></div>`;
    };
    // The furthest step testers confirmed, as five steps that light up.
    const reached = r ? (LADDER.slice(1).reverse().find((k) => g[k] >= 1) || 'none') : null;
    const at = reached ? LADDER.indexOf(reached) : 0;
    const ladder = r ? `<div class="ladder" title="${esc(`Furthest confirmed step: ${LADDER_LABELS[reached] || reached}${r.worksShare ? `, on ${pct(r.worksShare)} of tested PCs` : ''}`)}">
        <span class="steps5" aria-hidden="true">${LADDER.slice(1).map((k, i) => `<i class="${i + 1 <= at ? 'on' : ''}" title="${esc(stepName(k))}"></i>`).join('')}</span>
        <span class="ladder-name">${esc(stepName(reached))}</span>${r.worksShare ? `<span class="muted small">${pct(r.worksShare)} of PCs</span>` : ''}
      </div>` : '';
    const short = isShort(b);
    // One meter per RT mode; the one closest to counting (modeToGo, and not about a known issue) is outlined with
    // how many reports it still needs, so testers who can choose go where a report ranks the build soonest (as
    // on the homepage). A mode with its testers whose score still lacks a part shows a tick and one chip per
    // missing part instead of "n/25". A build already on the bar keeps the meters while its other mode is still
    // short (owner, 2026-12-11: vodka's RT off had the best score but 19 of 25 testers, and nothing said so):
    // reports there put that mode's score in the race.
    const count = (m) => modeTesters(entry, m);
    const noted = labNotice(b.id)?.mode;
    const waits = (m) => count(m) > 0 && !modeCounts(entry, m);
    const goal = (m) => (short ? "the build goes on the site's bar" : `its RT ${m} score counts in the race`);
    const next = ['on', 'off'].filter((m) => m !== noted && waits(m)).sort((x, y) => modeToGo(entry, x) - modeToGo(entry, y) || count(y) - count(x))[0];
    const needMeter = short || ['on', 'off'].some(waits) ? `<div class="need-meters">${['on', 'off'].map((m) => {
        const n = count(m);
        const missing = modeMissing(entry, m);
        const left = modeToGo(entry, m);
        const toGo = m === next ? `<span class="need-next" title="${esc(`At least ${left} more ${left === 1 ? 'report' : 'reports'} with RT ${m} and ${goal(m)}.`)}">${left} to go</span>` : '';
        const lacks = missing.map((p) => PART_NAMES[p.part]).join(', ');
        if (n >= LAB_MIN_TESTERS) {
          const parts = missing.map((p) => `<span class="need-part" title="${esc(`${PART_NAMES[p.part]}: about ${p.need || 1} more ${(p.need || 1) === 1 ? 'report that measures' : 'reports that measure'} it${p.cards ? `, from at least ${p.cards} more kinds of graphics card` : ''}, and this part counts. Until then it counts as 0, so the score would show too low.`)}">${PART_ICON[p.part]}${esc(PART_SHORT[p.part])}${p.need ? `<b>${p.need}</b>` : ''}</span>`).join('');
          return `<div class="need-meter is-parts${m === next ? ' is-next' : ''}">
            <span class="need-mode">RT ${m}</span>
            <span class="need-ok" title="${esc(missing.length ? `RT ${m}: ${n} testers, enough (it needs ${LAB_MIN_TESTERS}). What's left is part of its score.` : `RT ${m}: ${n} testers, its score counts on the site.`)}">${ICON.check}${n}</span>
            ${parts}${toGo}
          </div>`;
        }
        return `<div class="need-meter${m === next ? ' is-next' : ''}" title="${esc(`RT ${m}: ${n} of ${LAB_MIN_TESTERS} testers${lacks ? `, and its score still lacks ${lacks}` : ''}. At least ${left} more ${left === 1 ? 'report' : 'reports'} and ${goal(m)}.`)}">
          <span class="need-mode">RT ${m}</span>
          <span class="need-track"><i style="width:${Math.min(100, (n / LAB_MIN_TESTERS) * 100)}%"></i></span>
          <span><b>${n}</b>/${LAB_MIN_TESTERS}</span>${toGo}
        </div>`;
      }).join('')}</div>` : '';
    const pts = pointsFor(b.id);
    const shown = shownPoints(b.id);
    const ptsTip = short && shown >= NEED_EARN ? needTip : `A report now earns ${pts.off} points with RT off and ${pts.on} with RT on, plus ${POINTS.screenshot} with a 4K screenshot. ${CURVE}`;
    const chips = r ? [
      `<span class="chip" title="${esc(`${r.testers} testers: ${modeTesters(entry, 'off')} with RT off, ${modeTesters(entry, 'on')} with RT on`)}">${ICON.users}${r.testers}</span>`,
      `<span class="chip" title="${esc(`${r.withEvidence} RT ${r.rt} ${r.withEvidence === 1 ? 'report' : 'reports'} with a screenshot or frame-time log`)}">${ICON.camera}${r.withEvidence}</span>`,
      r.crashesPerHour != null ? `<span class="chip" title="${esc(`${r.crashesPerHour} crashes an hour`)}">${ICON.crash}${r.crashesPerHour}/h</span>` : '',
      r.burst ? '<span class="chip warn" title="Many new accounts reported this build: staff are checking">Under review</span>' : '',
    ].join('') : `<span class="chip" title="Testers so far">${ICON.users}${b.testers || 0}</span>`;
    const score = r?.lab
      ? `<div class="b-score" title="${esc(`Lab score ${r.lab.score}%${r.rt ? `, from RT ${r.rt} reports` : ''}`)}"><b>${r.lab.score}<small>%</small></b>${r.rt ? `<span class="rt-tag${r.rt === 'on' ? ' on' : ''}">RT ${r.rt}</span>` : ''}</div>`
      : '<div class="b-score none" title="No score yet: scores are worked out about every 15 minutes"><b>–</b></div>';
    // Small by default (owner, 2026-12-09: "too much for my eyes, smaller cards with only the most important
    // info, click expands"): name, systems, score, furthest step, then one row of icon chips (fps, testers,
    // reports to go, a known issue) and the report button. A click anywhere else on the card opens the rest.
    const toGo = next ? modeToGo(entry, next) : 0;
    const done = tested.has(b.id);
    const gone = b.status === 'retired';
    const note = labNotice(b.id);
    const sum = [
      done ? `<span class="chip done-chip" title="You've reported on this build">${ICON.check}Tested</span>` : '',
      g.fps != null ? `<span class="chip" title="${esc(`${g.fps} fps on ${ref}`)}">${ICON.gauge}<b>${g.fps}</b>&nbsp;fps</span>` : '',
      `<span class="chip" title="${esc(`${r?.testers ?? b.testers ?? 0} testers`)}">${ICON.users}${r?.testers ?? b.testers ?? 0}</span>`,
      gone ? '<span class="chip retired-chip" title="Retired: far behind the others and no longer open for reports. Its reports still count.">Retired</span>' : '',
      toGo && !gone ? `<span class="chip need-chip" title="${esc(`${toGo} more ${toGo === 1 ? 'report' : 'reports'} with RT ${next} and ${goal(next)}`)}">RT ${next}: ${toGo} to go</span>` : '',
      note ? `<span class="chip warn" title="${esc(note.text)}">${ICON.crash}Issue</span>` : '',
    ].join('');
    return `<article class="card bcard${short && !gone ? ' need' : ''}${done ? ' is-tested' : ''}${gone ? ' is-retired' : ''}" data-card="${esc(b.id)}">
      <div class="b-top">
        <div class="b-id">
          <h3>${esc(b.name)}${b.repo ? ((l) => ` <a class="b-repo" href="${esc(l.url)}" target="_blank" rel="noopener nofollow" title="${esc(l.label)}" aria-label="${esc(b.name)} on ${esc(l.name)}">${l.icon}</a>`)(repoLink(b.repo)) : ''}</h3>
          <div class="b-tags">${runsTags(b.id)}</div>
          ${ladder}
        </div>
        ${score}
      </div>
      <div class="b-sum">
        <div class="chips">${sum}</div>
        ${gone ? '' : `<a class="btn primary" href="#report/${esc(b.id)}">Report <span class="earn${short ? ' hot' : ''}" title="${esc(ptsTip)}">+${shown}</span></a>`}
        <button class="btn icon b-toggle" type="button" aria-expanded="false" aria-controls="more-${esc(b.id)}" title="More about ${esc(b.name)}" aria-label="More about ${esc(b.name)}">${ICON.chevron}</button>
      </div>
      <div class="b-more" id="more-${esc(b.id)}" hidden>
        ${b.source ? `<p class="b-source">${ICON.file}<span>${esc(b.source)}</span></p>` : ''}
        ${note ? `<p class="lab-notice" role="note">${esc(note.text)}</p>` : ''}
        ${gone ? '' : needMeter}
        ${r?.lab?.playable ? `<div class="tracks">${LAB_TRACKS.map(track).join('')}</div>` : ''}
        <div class="b-foot">
          <div class="chips">${chips}</div>
          <div class="b-actions">
            <a class="btn" href="#stats/${esc(b.id)}">${ICON.chart}Stats</a>
            <a class="btn fps-pill" href="../fps/#build=${encodeURIComponent(b.id)}${r?.rt === 'on' || r?.rt === 'off' ? `&amp;rt=${r.rt}` : ''}" title="How this build runs on your PC, from testers with PCs like yours">${ICON.gauge}Estimate fps</a>
          </div>
        </div>
      </div>
    </article>`;
  };
  // A nomination as a square card (owner, 2026-11-30): the build, where it's from, and a bar of squares, one per
  // endorsement point needed, that fill as Trusted Testers endorse it (a Veteran fills two). Full bar: it opens.
  const need = state.endorsementsNeeded;
  const waitCard = (b) => {
    const pts = Math.min(pointsOf(b), need);
    const mine = Boolean(state.me?.signedIn && (state.me.endorsed || []).includes(b.id));
    return `<div class="nom-cell"><article class="nom-card${mine ? ' is-mine' : ''}">
      ${mine ? `<span class="nom-you" title="You endorsed this nomination">${ICON.check}</span>` : ''}
      <h3>${esc(b.name)}</h3>
      ${b.repo ? ((l) => `<a class="nom-repo" href="${esc(l.url)}" title="${esc(l.label)}" target="_blank" rel="noopener nofollow">${l.icon}<span>${esc(b.repo)}</span></a>`)(repoLink(b.repo)) : ''}
      ${b.source ? `<p class="nom-source">${esc(b.source)}</p>` : ''}
      <div class="nom-progress" title="${esc(`${pts} of ${need} endorsement points. A Trusted Tester's endorsement fills one square, a Veteran's two; a full bar opens it for testing.`)}">
        <div class="endorse-bar" role="img" aria-label="${pts} of ${need} endorsement points">${Array.from({ length: need }, (_, i) => `<i${i < pts ? ` class="on" style="--i:${i}"` : ''}></i>`).join('')}</div>
        <p class="nom-count"><b>${pts}</b>/${need}</p>
      </div>
      ${trusted ? `<div class="nom-actions">${mine
        ? `<button class="btn" type="button" data-unendorse="${esc(b.id)}" title="Take back your endorsement">Take back</button>`
        : `<button class="btn primary" type="button" data-endorse="${esc(b.id)}">Endorse</button>`}${flagButton(b)}</div>` : ''}
    </article></div>`;
  };
  // The cards' numbers come from the last scoring run (about every 15 minutes; GitHub skips some), the Stats
  // views are live: the chip by the heading says how old the cards are, its tooltip why Stats can differ
  // (2026-12-01: "35 testers on the card, 25 in the stats").
  const scored = state.community?.updated ? Date.parse(state.community.updated) : null;
  $('#scored-at').innerHTML = scored ? `<span class="chip" title="${esc(`Cards are from the last scoring run (${new Date(scored).toLocaleString()}, ${state.community.totals?.reports ?? 0} reports). It runs about every 15 minutes; each build's Stats are live, so new reports show there first.`)}">${ICON.clock}${esc(ago(Date.now() - scored))}</span>` : '';
  // One section at a time behind tabs, so the long "needs testers" list doesn't bury the scored builds; the
  // choice is kept for the next visit.
  const tabs = [
    { key: 'needs', label: 'Needs testers', list: needs, tip: `Not on the site's bar yet: under ${LAB_MIN_TESTERS} testers in both RT modes, or a part of the score still unmeasured. Reports here earn the most points.`, empty: 'Every open build has its testers.' },
    { key: 'popular', label: 'Popular', list: popular, tip: `On the site's bar: ${LAB_MIN_TESTERS}+ testers and every part of the score measured.`, empty: 'No build is on the bar yet.' },
    { key: 'nominated', label: 'Nominated', list: waiting, tip: 'Waiting for endorsements from Trusted Testers before they open for testing.', empty: 'No nominations waiting.' },
    { key: 'retired', label: 'Retired', list: retired, tip: 'Far behind the others and no longer open for reports. Their reports still count in points and totals.', empty: 'No retired builds.' },
  ];
  let tab = (() => { try { return localStorage.getItem('lab-builds-tab'); } catch { return null; } })();
  if (!tabs.some((t) => t.key === tab)) tab = 'needs';
  const body = (t) => (!t.list.length ? `<p class="muted">${esc(t.empty)}</p>`
    : t.key === 'nominated' ? `<div class="nom-grid">${t.list.map(waitCard).join('')}</div>` : `<div class="build-grid">${t.list.map(card).join('')}</div>`);
  $('#builds-list').innerHTML = `<div class="build-tabs" role="tablist" aria-label="Builds">${tabs.map((t) => `<button type="button" role="tab" class="build-tab" data-tab="${t.key}" aria-selected="${t.key === tab}" title="${esc(t.tip)}">${esc(t.label)}<span class="build-tab-n">${t.list.length}</span></button>`).join('')}</div>`
    + tabs.map((t) => `<div class="build-pane" data-pane="${t.key}" role="tabpanel"${t.key === tab ? '' : ' hidden'}>${body(t)}</div>`).join('');
  $$('[data-tab]').forEach((btn) => btn.addEventListener('click', () => {
    const key = btn.dataset.tab;
    try { localStorage.setItem('lab-builds-tab', key); } catch { /* private mode */ }
    $$('[data-tab]').forEach((b) => b.setAttribute('aria-selected', String(b.dataset.tab === key)));
    $$('[data-pane]').forEach((p) => { p.hidden = p.dataset.pane !== key; });
  }));
  // Open and close a card: its chevron, or a click anywhere on it that isn't a link or another button.
  $$('[data-card]').forEach((el) => el.addEventListener('click', (e) => {
    if (e.target.closest('a, button:not(.b-toggle), input, select, textarea') || getSelection().toString()) return;
    const more = el.querySelector('.b-more'), btn = el.querySelector('.b-toggle');
    const open = more.hidden;
    more.hidden = !open; btn.setAttribute('aria-expanded', String(open)); el.classList.toggle('is-open', open);
  }));
  // The Nominate page's "how it opens" strip: a bar of the same squares, part filled.
  $('#flow-bar').innerHTML = Array.from({ length: need }, (_, i) => `<i${i < Math.ceil(need / 2) ? ' class="on"' : ''}></i>`).join('');
  $('#flow-bar').title = `${need} endorsement points from Trusted Testers; a Veteran's counts double`;
  $$('[data-endorse]').forEach((btn) => btn.addEventListener('click', async () => {
    try { const r = await post('endorse', { build: btn.dataset.endorse }); flash(r.status === 'testing' ? 'Endorsed. That was the last one needed: the build is now open for testing.' : `Endorsed (${r.points} of ${r.needed} points).`); load(); } catch (e) { flash(esc(e.message), true); }
  }));
  $$('[data-unendorse]').forEach((btn) => btn.addEventListener('click', async () => {
    try { await post('unendorse', { build: btn.dataset.unendorse }); flash('Endorsement taken back.'); load(); } catch (e) { flash(esc(e.message), true); }
  }));
  $$('[data-flag]').forEach((btn) => btn.addEventListener('click', () => openFlag(btn.dataset.flag, btn.dataset.name)));
}

// Flagging a build: why, plus an optional note. It goes to staff, never to the public channels.
const FLAG_CHOICES = {
  fake: 'Fake or a joke', copy: 'A copy of another build', lure: 'Malware or a download lure',
  'not-gta': 'Not a GTA VI build', dead: 'Abandoned or broken repository',
};
const flagDlg = document.createElement('dialog');
flagDlg.className = 'lab-done lab-flag';
flagDlg.setAttribute('aria-labelledby', 'lab-flag-title');
document.body.append(flagDlg);
flagDlg.addEventListener('click', (ev) => { if (ev.target === flagDlg) flagDlg.close(); });
function openFlag(id, name) {
  flagDlg.innerHTML = `<form method="dialog">
    <h2 id="lab-flag-title">Flag ${esc(name)}</h2>
    <p class="small muted">Goes to staff with your name, and they decide. Flagging builds you just don't like costs you your level.</p>
    <div class="choices">${Object.entries(FLAG_CHOICES).map(([k, l]) => `<label><input type="radio" name="reason" value="${k}" required> ${esc(l)}</label>`).join('')}</div>
    <label>What did you see? (optional) <textarea name="note" rows="2" maxlength="300"></textarea></label>
    <div class="done-actions"><button class="btn primary" type="submit" value="send">Send to staff</button><button class="btn" type="submit" value="cancel" formnovalidate>Cancel</button></div>
  </form>`;
  const form = flagDlg.querySelector('form');
  form.addEventListener('submit', async (ev) => {
    if (ev.submitter?.value !== 'send') return;
    ev.preventDefault();
    if (!form.reason.value) { form.querySelector('input[name="reason"]').focus(); return; }
    try {
      await post('flag', { build: id, reason: form.reason.value, note: form.note.value });
      flagDlg.close();
      done('Flag sent', '<p>Staff will look at it. Thanks for keeping the Lab clean.</p>');
      load();
    } catch (e) { flagDlg.close(); flash(esc(e.message), true); }
  });
  flagDlg.showModal();
}

// ---------- specs ----------

function renderSpecs() {
  const f = $('#rig-form');
  const byVendor = ['NVIDIA', 'AMD', 'Intel'].map((v) => `<optgroup label="${v}">${GPUS.filter((g) => g.vendor === v).map((g) => `<option>${esc(g.name)}</option>`).join('')}</optgroup>`).join('');
  f.gpu.innerHTML = `<option value="">Pick one</option>${byVendor}`;
  f.cpu.innerHTML = `<option value="">Pick one</option>${CPUS.map((c) => `<option>${esc(c.name)}</option>`).join('')}`;
  f.ram.innerHTML = '<option value="">Pick one</option>' + [8, 12, 16, 24, 32, 48, 64, 96, 128].map((n) => `<option value="${n}">${n} GB</option>`).join('');
  const rigs = state.me?.rigs || [];
  // Each saved PC as a spec card: what it is, labelled, one line each.
  $('#rigs').innerHTML = rigs.length ? `<div class="grid rigs">${rigs.map((r) => `<div class="rig"><b>${esc(r.label)}</b><dl>
      <dt>GPU</dt><dd>${esc(r.gpu)} <small>${r.gpu_vram} GB</small></dd>
      <dt>CPU</dt><dd>${esc(r.cpu)}</dd>
      <dt>RAM</dt><dd>${r.ram} GB</dd>
      ${r.os ? `<dt>OS</dt><dd>${esc(r.os)}</dd>` : ''}
    </dl></div>`).join('')}</div>` : '';
  f.dxdiag.onchange = async () => {
    const file = f.dxdiag.files[0];
    if (!file) return;
    const info = parseDxDiag(await file.text());
    if (info.gpu) f.gpu.value = info.gpu;
    if (info.cpu) f.cpu.value = info.cpu;
    if (info.ram) f.ram.value = [8, 12, 16, 24, 32, 48, 64, 96, 128].reduce((a, b) => (Math.abs(b - info.ram) < Math.abs(a - info.ram) ? b : a));
    if (info.os) f.os.value = info.os;
    flash(`Read from DxDiag: ${esc(info.gpuText || 'no card found')}${info.gpu ? ` → ${esc(info.gpu)}` : ' (pick it by hand)'}; ${esc(info.cpuText || 'no processor found')}${info.cpu ? ` → ${esc(info.cpu)}` : ' (pick it by hand)'}; ${info.ram ?? '?'} GB RAM. Check them before saving.`);
  };
  f.onsubmit = async (ev) => {
    ev.preventDefault();
    const pc = { label: f.label.value, gpu: f.gpu.value, cpu: f.cpu.value, ram: Number(f.ram.value), os: f.os.value };
    try {
      await post('rig', pc);
      await load();
      done('PC saved', `<p><b>${esc(pc.label || 'My PC')}</b>: ${esc(pc.gpu)}, ${esc(pc.cpu)}, ${pc.ram} GB RAM</p><p class="muted">You can report tests on this PC now.</p>`,
        [{ label: 'Report a test', go: () => { location.hash = '#report'; } }, { label: 'Done' }]);
    } catch (e) { flash(esc(e.message), true); }
  };
}

// ---------- report form ----------

function renderReportForm() {
  const f = $('#report-form');
  $('#rule-text').textContent = SETTINGS_RULE;
  // Locked until the rule is ticked. Browsers can restore a ticked box on reload, so set it now too.
  f.native1440.onchange = () => { $('#report-body').disabled = !f.native1440.checked; };
  $('#report-body').disabled = !f.native1440.checked;
  // No build is picked for you (unless you came from a build's "Report a test" button): defaulting to the first
  // one sent a VIctory-NVIDIA report in under foxhound on 2026-11-30.
  const open = state.builds.filter((b) => b.status === 'testing');
  f.build.innerHTML = open.length ? `<option value="">Pick the build you tested</option>${open.map((b) => `<option value="${esc(b.id)}">${esc(b.name)} (+${shownPoints(b.id)})</option>`).join('')}` : '<option value="">Nothing open for testing</option>';
  f.rig.innerHTML = (state.me?.rigs || []).map((r) => `<option value="${r.id}">${esc(r.label)}: ${esc(r.gpu)}, ${esc(r.cpu)}, ${r.ram} GB</option>`).join('') || '<option value="">Add your PC first</option>';
  $('#upscaler').innerHTML = Object.entries(UPSCALERS).map(([k, l]) => `<label><input type="radio" name="upscaler" value="${k}" required> ${esc(l)}</label>`).join('');
  // RT tiles: On or Off, a few words, and (once a build is picked) the points a report in that mode earns.
  const RT_SUB = { off: 'Missing RT lighting counts against fidelity', on: 'As on the Series X' };
  $('#rt').innerHTML = Object.keys(RT_CHOICES).map((k) => `<label title="${esc(RT_CHOICES[k])} The two modes are scored separately, never averaged."><input type="radio" name="rt" value="${k}" required> <span><b>${k === 'on' ? 'On' : 'Off'}</b><small>${esc(RT_SUB[k] || '')}</small></span><em class="earn-chip" data-earn="${k}" hidden></em></label>`).join('');
  $('#reached').innerHTML = LADDER.map((k) => `<label><input type="radio" name="reached" value="${k}" required> <span>${esc(stepName(k))}${stepHint(k) ? `<small>${esc(stepHint(k))}</small>` : ''}</span></label>`).join('');
  $('#shot-earn').textContent = `+${POINTS.screenshot}`;
  $('#shot-earn').title = `A checked 4K screenshot adds ${POINTS.screenshot} points`;
  $('#log-earn').textContent = `+${POINTS.log}`;
  $('#log-earn').title = `A frame-time log adds ${POINTS.log} points and counts for more in the score. Our server checks its frames, and one recording backs one report.`;
  $('#picture').innerHTML = PICTURE_STEPS.map((s) => `<label><input type="radio" name="picture" value="${s.v}"> ${esc(s.label)}</label>`).join('');
  $('#features').innerHTML = FEATURES.map((ft) => `<span>${esc(ft.label)}</span><span class="seg">${[['1', 'Yes'], ['0.5', 'Partly'], ['0', 'No'], ['', 'Not sure']].map(([v, l]) => `<label><input type="radio" name="f_${ft.key}" value="${v}" ${v === '' ? 'checked' : ''}>${l}</label>`).join('')}</span>`).join('');
  // What this report will earn, once the build and RT mode are picked (the API pays the same: testerPoints),
  // and the build's known issue (LAB_NOTICES) as soon as it's picked, next to the RT choice it's usually about.
  const syncPoints = () => {
    const b = state.builds.find((x) => x.id === f.build.value);
    const note = b ? labNotice(b.id) : null;
    $('#build-notice').hidden = !note;
    $('#build-notice').textContent = note?.text || '';
    $$('[data-earn]', f).forEach((chip) => {
      chip.hidden = !b;
      if (!b) return;
      const n = modeTesters(state.community?.builds?.[b.id], chip.dataset.earn);
      chip.textContent = `+${testerPoints(n)}`;
      chip.classList.toggle('hot', n < LAB_MIN_TESTERS);
      chip.title = `${n} ${n === 1 ? 'tester' : 'testers'} in this mode so far. ${CURVE} Correcting a report keeps the points it first earned.`;
    });
  };
  f.build.onchange = syncPoints; // renderReportForm runs on every reload: a handler, not a pile of listeners
  $$('input[name=rt]', f).forEach((r) => r.addEventListener('change', syncPoints));
  const syncWorld = () => { const k = f.reached.value; $('#world-only').classList.toggle('hidden', LADDER.indexOf(k) < LADDER.indexOf('world')); };
  $$('input[name=reached]', f).forEach((r) => r.addEventListener('change', syncWorld));
  syncWorld();
  // Empty frame-rate and time boxes are filled in from a log or a benchmark summary; what the tester typed stays.
  const fill = (el, v) => { if (!el.value && v != null && Number.isFinite(+v)) el.value = v; };
  f.log.onchange = async () => {
    state.log = null;
    const file = f.log.files[0];
    if (!file) { $('#log-out').textContent = ''; return; }
    try {
      const text = await file.text();
      // MSI Afterburner's Benchmark.txt (a tester sent one on 2026-12-01 after a 10-minute run and only got "no
      // frame-time column"): it has the run's totals but not its frames, so it fills the boxes and says why it
      // isn't a log.
      const sum = parseBenchmarkSummary(text);
      if (sum) {
        fill(f.fpsAvg, sum.avg); fill(f.fpsLow, sum.low1 ?? sum.min); fill(f.fpsMax, sum.max);
        fill(f.minutes, Math.max(1, Math.round(sum.seconds / 60)));
        $('#log-out').innerHTML = `This is ${esc(sum.source)}'s benchmark summary: ${sum.frames.toLocaleString()} frames over ${Math.round(sum.seconds / 60)} min from <b>${esc(sum.app)}</b>, average <b>${sum.avg} fps</b>${sum.low1 != null ? `, 1% low ${sum.low1} fps` : ''}. Its numbers are in the frame-rate boxes. <span class="bad">It only has totals, not each frame's time, so it can't count as a frame-time log (+${POINTS.log}).</span> For that, record the same run with CapFrameX or PresentMon (both free) and pick their file here.`;
        f.log.value = '';
        return;
      }
      const log = parseFrameLog(text, file.name);
      const short = log.seconds < LOG_RULE.minSeconds;
      if (!short) state.log = log;
      $('#log-out').innerHTML = `Read ${log.frames.toLocaleString()} frames over ${log.seconds} s from <b>${esc(log.app)}</b>: average <b>${log.avg} fps</b>, 1% low ${log.low1} fps.${log.generated > 0.01 ? ' <b class="bad">It shows generated frames: frame generation was on, so this can\'t be used.</b>' : ''}${short ? ` <span class="bad">That's under ${LOG_RULE.minSeconds} seconds of play, so it can't count as a log. Capture a minute or more.</span>` : ' Our server checks every frame when you send the report.'}`;
      fill(f.fpsAvg, log.avg); fill(f.fpsLow, log.low1);
    } catch (e) { $('#log-out').innerHTML = `<span class="bad">${esc(e.message)}</span>`; }
  };
  const routeBuild = location.hash.match(/^#report\/([a-z0-9-]+)/)?.[1];
  if (routeBuild) f.build.value = routeBuild;
  syncPoints();
  f.onsubmit = async (ev) => {
    ev.preventDefault();
    const num = (el) => (el.value === '' ? null : Number(el.value));
    const body = {
      native1440: f.native1440.checked, upscaler: f.upscaler.value || null, frameGen: 'none', rt: f.rt.value || null,
      build: f.build.value, rig: Number(f.rig.value), version: f.version.value,
      reached: f.reached.value, minutes: num(f.minutes), crashes: num(f.crashes),
      fps: { avg: num(f.fpsAvg), low: num(f.fpsLow), max: num(f.fpsMax) },
      vramUsed: num(f.vramUsed), vramOut: f.vramOut.checked, ramUsed: num(f.ramUsed), ramOut: f.ramOut.checked,
      picture: f.picture.value === '' ? null : Number(f.picture.value),
      features: Object.fromEntries(FEATURES.map((ft) => [ft.key, f[`f_${ft.key}`].value === '' ? null : Number(f[`f_${ft.key}`].value)]).filter(([, v]) => v != null)),
      screenshot: f.screenshot.value.trim() || null, note: f.note.value,
      // The frames themselves: the API works the log's numbers out again and doesn't take ours (2026-12-01).
      log: state.log ? { app: state.log.app, times: state.log.times, kinds: state.log.kinds } : null,
    };
    // Same checks as the server, before sending, so mistakes show at once.
    const rig = (state.me?.rigs || []).find((r) => r.id === body.rig);
    const pre = checkReport({ ...body, log: state.log, rig: rig ? { gpu: rig.gpu, gpuVram: rig.gpu_vram, cpu: rig.cpu, ram: rig.ram } : {} });
    if (!body.build) pre.issues.unshift({ t: 'Pick the build you tested.', hard: true });
    $('#report-issues').innerHTML = pre.issues.map((i) => `<li class="${i.hard ? 'hard' : ''}">${esc(i.t)}</li>`).join('');
    if (!body.build || !pre.ok) return;
    // One send at a time: a slow answer (a screenshot check waits on Fluxer) used to invite more clicks, and each
    // one counted as a try.
    const send = f.querySelector('button[type="submit"]');
    if (send.disabled) return;
    const label = send.textContent;
    send.disabled = true;
    send.textContent = 'Sending…';
    try {
      const r = await post('report', body);
      const build = state.builds.find((x) => x.id === body.build);
      const proof = r.evidence >= 2 ? `<span class="chip">${ICON.log}Frame-time log</span>` : r.evidence ? `<span class="chip">${ICON.camera}Screenshot</span>` : '';
      done(r.replaced ? 'Report updated' : 'Report submitted', `
        <p class="done-points">${r.points > 0 ? `+${r.points} points` : 'Saved'}</p>
        <p class="chips done-tags"><span class="chip"><b>${esc(build?.name || body.build)}</b></span><span class="chip">RT ${body.rt === 'on' ? 'on' : 'off'}</span>${proof}<span class="lvl">${esc(r.level.name)}</span></p>
        ${r.replaced ? '<p class="muted small">Replaces your earlier report for this build, PC and RT mode.</p>' : ''}
        ${r.warnings.length ? `<ul class="issues">${r.warnings.map((w) => `<li>${esc(w)}</li>`).join('')}</ul>` : ''}`,
        [{ label: 'See the builds', go: () => { location.hash = '#builds'; } }, { label: 'Report another', go: () => { location.hash = '#report'; window.scrollTo({ top: 0 }); } }]);
      f.reset(); state.log = null; $('#report-body').disabled = true; $('#report-issues').innerHTML = '';
      $('#log-out').textContent = '';
      load();
    } catch (e) {
      flash(esc(e.message), true);
      // Also next to the button, where the tester is looking; the banner is at the top of a long form.
      $('#report-issues').innerHTML = [{ t: e.message, hard: true }, ...(e.data?.issues || [])].map((i) => `<li class="${i.hard ? 'hard' : ''}">${esc(i.t)}</li>`).join('');
    } finally {
      send.disabled = false;
      send.textContent = label;
    }
  };
}

// ---------- nominate and me ----------

$('#nominate-form').onsubmit = async (ev) => {
  ev.preventDefault();
  const f = ev.target;
  try {
    const r = await post('nominate', { repo: f.repo.value, exeName: f.elements.exeName.value, reason: f.reason.value });
    done(r.status === 'testing' ? 'Open for testing' : 'Nomination sent',
      r.status === 'testing' ? '<p>It\'s already on PortWatch, so it\'s open for testing now.</p>' : '<p>It opens for testing once Trusted Testers endorse it.</p>',
      [{ label: 'See the builds', go: () => { location.hash = '#builds'; } }, { label: 'Done' }]);
    f.reset(); load();
  } catch (e) { flash(esc(e.message), true); }
};

// Mods for the catalogue (mods/), on the same Nominate page behind a Build | Mod switch.
$('#mod-nominate-form').category.innerHTML = '<option value="">Pick one</option>'
  + MOD_CATEGORIES.map((c) => `<option value="${c.key}">${esc(c.label)}: ${esc(c.blurb.toLowerCase())}</option>`).join('');
$('#mod-nominate-form').onsubmit = async (ev) => {
  ev.preventDefault();
  const f = ev.target;
  try {
    await post('mod-nominate', { repo: f.repo.value, category: f.category.value, reason: f.reason.value });
    done('Mod nominated', '<p>It goes on the shelf once Trusted Testers endorse it.</p>',
      [{ label: 'See it waiting', go: () => { location.href = '../mods/#waiting'; } }, { label: 'Done' }]);
    f.reset();
  } catch (e) { flash(esc(e.message), true); }
};

// The tester's page: four numbers, the next level as progress bars (one per thing it needs), how points are
// earned as four chips, and their reports with evidence shown as icons.
function renderMe() {
  const m = state.me;
  if (!m?.signedIn) { $('#me-box').innerHTML = ''; return; }
  const s = m.stats || {};
  let next = '<p class="muted">You\'re at the top level.</p>';
  if (m.next) {
    const needs = m.next.next.needs || {};
    const rows = [];
    if (needs.specs) rows.push({ label: 'PC saved', ok: Boolean(s.specs) });
    const bar = (label, have, need) => rows.push({ label, have: Math.min(have || 0, need), need });
    if (needs.builds) bar('Builds tested', s.builds, needs.builds);
    if (needs.reports) bar('Reports', s.reports, needs.reports);
    if (needs.evidence) bar('With evidence', s.evidence, needs.evidence);
    if (needs.points) bar('Points', s.points ?? m.user.points, needs.points);
    next = `<h2>Next: ${esc(m.next.next.name)}</h2><div class="lvl-bars">${rows.map((r) => (r.need
      ? `<div class="trk${r.have >= r.need ? ' done' : ''}"><span>${esc(r.label)}</span><span class="bar"><i style="width:${(r.have / r.need) * 100}%"></i></span><span class="val"><span><b>${r.have}</b>/${r.need}</span></span></div>`
      : `<div class="trk${r.ok ? ' done' : ''}"${r.tip ? ` title="${esc(r.tip)}"` : ''}><span>${esc(r.label)}</span><span class="mark">${r.ok ? ICON.check : ICON.cross}</span><span class="val"></span></div>`)).join('')}</div>`;
  }
  const ev = [
    { title: 'No evidence', html: '<span class="muted">–</span>' },
    { title: 'Screenshot', html: ICON.camera },
    { title: 'Frame-time log', html: ICON.log },
    { title: 'Checked by staff', html: ICON.check },
  ];
  const when = (at) => new Date(at).toLocaleString(undefined, { day: 'numeric', month: 'short', hour: '2-digit', minute: '2-digit' });
  $('#me-box').innerHTML = `
    <div class="grid stats4">
      <div class="stat"><b>${m.user.points}</b><span>points</span></div>
      <div class="stat"><b>${esc(m.user.level.name)}</b><span>level</span></div>
      <div class="stat"><b>${s.builds ?? 0}</b><span>builds tested</span></div>
      <div class="stat"><b>${s.evidence ?? 0}</b><span>with evidence</span></div>
    </div>
    ${next}
    <div class="earn-legend" title="${esc(`${CURVE} A corrected report keeps what it first earned. Matching other testers' numbers earns nothing: report what your own PC did.`)}">
      <span class="chip">Report <b>${POINTS.newBuild}→${POINTS.floor}</b></span>
      <span class="chip">${ICON.camera}Screenshot <b>+${POINTS.screenshot}</b></span>
      <span class="chip">${ICON.log}Frame-time log <b>+${POINTS.log}</b></span>
    </div>
    <h2>Your reports</h2>
    ${m.reports.length ? `<table class="my-reports"><thead><tr><th>#</th><th>Build</th><th>When</th><th class="num">Points</th><th class="num">Evidence</th></tr></thead><tbody>${m.reports.map((r) => `<tr><td class="muted">${r.id}</td><td>${esc(r.build_name)}</td><td>${esc(when(r.at))}</td><td class="num">${r.points + r.bonus || `<span class="muted" title="Back with the next scoring run">${ICON.clock}</span>`}</td><td class="num ev" title="${ev[r.evidence]?.title || ''}">${ev[r.evidence]?.html || ''}</td></tr>`).join('')}</tbody></table>` : '<p class="muted">None yet.</p>'}
    <p class="me-out"><button class="btn" id="logout" type="button">${ICON.out}Sign out</button></p>`;
  $('#logout').onclick = async () => { await post('logout', {}); location.reload(); };
}

// ---------- routing ----------

function route() {
  const name = (location.hash.slice(1).split(/[/=]/)[0] || 'builds').replace('error', 'builds');
  const view = ['builds', 'report', 'specs', 'nominate', 'me'].includes(name) ? name : 'builds';
  const modTab = location.hash.startsWith('#nominate/mod');
  $('#nominate-build').hidden = modTab;
  $('#nominate-mod').hidden = !modTab;
  $$('.kind-switch [data-kind]').forEach((a) => a.setAttribute('aria-selected', String((a.dataset.kind === 'mod') === modTab)));
  $$('.view').forEach((v) => v.classList.toggle('hidden', v.id !== `view-${view}`));
  $$('[data-nav]').forEach((a) => (a.dataset.nav === view ? a.setAttribute('aria-current', 'page') : a.removeAttribute('aria-current')));
  // "Log in first" shows on the pages that need a login; the builds list has the header's Log in for that.
  $('#signin').classList.toggle('hidden', !(state.gate === 'always' || (state.gate === 'forms' && view !== 'builds')));
  const b = location.hash.match(/^#report\/([a-z0-9-]+)/)?.[1];
  if (b && $('#report-form').build.querySelector(`option[value="${b}"]`)) $('#report-form').build.value = b;
  // #stats/<build> opens that build's stats over the builds list; closing it goes back to #builds.
  const s = location.hash.match(/^#stats\/([a-z0-9-]+)/)?.[1];
  if (!s && statsOpenFor()) closeStats(); // Back, or a link inside the stats, left the stats route
  if (s && statsOpenFor() !== s) {
    const entry = state.community?.builds?.[s];
    const build = state.builds.find((x) => x.id === s);
    const ownerName = /^[A-Za-z0-9_.-]+\/[A-Za-z0-9_.-]+$/.test(build?.repo || '') ? build.repo.split('/')[0] : '';
    openStats(s, {
      preferMode: entry?.rt,
      card: { name: build?.name || entry?.name, score: entry?.lab?.score, avatar: ownerName ? `https://github.com/${encodeURIComponent(ownerName)}.png?size=88` : '' },
      onClose: () => { if (location.hash.startsWith('#stats/')) history.replaceState(null, '', `${location.pathname}${location.search}#builds`); },
    });
  }
}
window.addEventListener('hashchange', route);
load();
