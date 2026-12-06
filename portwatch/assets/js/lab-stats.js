// PortWatch Lab: the Stats dialog for one build (lab/#stats/<id>). The view itself is build-stats.js, shared with
// the main page, where the same stats open under each build's card. Redesigned 2026-12-06 (owner): RT off and on
// side by side, each section titled with what it shows, no frame rate by day, evidence or version counts, and the
// latest reports in a dropdown. Until then this file drew its own, longer view.
import { fetchBuildStats, statsSkeleton, statsError, renderStats } from './build-stats.js';
import { useEnglish } from './i18n.js';

// How long ago, in words: "5 min ago", "1 h 20 min ago". Used by the Lab page for the scores' age.
export const ago = (ms) => {
  const m = Math.max(0, Math.round(ms / 60e3));
  if (m < 1) return 'just now';
  if (m < 60) return `${m} min ago`;
  const h = Math.floor(m / 60);
  return h >= 48 ? `${Math.round(h / 24)} days ago` : `${h} h${m % 60 ? ` ${m % 60} min` : ''} ago`;
};

const dlg = document.createElement('dialog');
dlg.className = 'lab-stats';
dlg.setAttribute('aria-label', 'Stats');
dlg.innerHTML = `
  <header class="ls-head"><p class="ls-kicker">Stats</p><button type="button" class="ls-close" aria-label="Close">×</button></header>
  <div class="ls-body bs" id="ls-body"></div>
  <div class="ls-tip" role="tooltip" hidden></div>`;
document.body.append(dlg);
const body = dlg.querySelector('#ls-body');
const tip = dlg.querySelector('.ls-tip');
let current = null; // { id }
let onClosed = null;

dlg.querySelector('.ls-close').addEventListener('click', () => dlg.close());
dlg.addEventListener('click', (ev) => { if (ev.target === dlg) dlg.close(); });
dlg.addEventListener('close', () => { tip.hidden = true; const cb = onClosed; current = null; onClosed = null; cb?.(); });

// Opens the stats for a build. `preferMode` is the build's published RT mode, shown first when it has reports.
// `card`: { name, score, avatar } from the build's card, for the snapshot at the top.
export async function openStats(id, { preferMode, onClose, card } = {}) {
  if (current?.id === id && dlg.open) return;
  current = { id };
  onClosed = onClose || null;
  await useEnglish();
  body.innerHTML = statsSkeleton();
  if (!dlg.open) dlg.showModal();
  try {
    const data = await fetchBuildStats(id, '../api/lab/stats/');
    if (current?.id !== id) return;
    dlg.setAttribute('aria-label', `Stats: ${data.build.name}`);
    renderStats(body, data, { mode: preferMode, name: card?.name || data.build.name, avatar: card?.avatar, score: card?.score, scoreMode: card?.score != null ? preferMode : null });
  } catch (e) {
    if (current?.id !== id) return;
    body.innerHTML = statsError(e.message);
    body.querySelector('[data-bs-retry]').onclick = () => { current = null; openStats(id, { preferMode, onClose: onClosed, card }); };
  }
}
export const statsOpenFor = () => (dlg.open ? current?.id : null);
export const closeStats = () => { if (dlg.open) dlg.close(); };

// One tooltip for the dialog's marks that carry `data-tip` (the histogram's columns).
dlg.addEventListener('pointermove', (ev) => {
  const el = ev.target.closest('[data-tip]');
  if (!el) { tip.hidden = true; return; }
  tip.textContent = el.dataset.tip;
  tip.hidden = false;
  const tw = tip.offsetWidth, th = tip.offsetHeight;
  tip.style.left = `${Math.max(8, Math.min(window.innerWidth - tw - 8, ev.clientX - tw / 2))}px`;
  tip.style.top = `${ev.clientY - th - 12 < 8 ? ev.clientY + 16 : ev.clientY - th - 12}px`;
});
dlg.addEventListener('pointerleave', () => { tip.hidden = true; });
dlg.addEventListener('scroll', () => { tip.hidden = true; }, true);
