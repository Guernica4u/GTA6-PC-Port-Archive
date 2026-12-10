// Private dashboard, Mods Queue tab: manual + AI-assisted malware review for open mod submissions
// and ownership claims on legacy unclaimed mods. Reuses LAB_ADMIN_TOKEN from the Lab tab.
const LAB_API = 'https://portwatch-vi.xyz/api/lab';
const TOKEN_KEY = 'pw-lab-admin-token';

const $ = (s, r = document) => r.querySelector(s);
const esc = (s) => String(s ?? '').replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]));
const ago = (ms) => {
  if (!ms) return '–';
  const s = (Date.now() - ms) / 1000;
  if (s < 60) return 'just now';
  if (s < 3600) return `${Math.round(s / 60)}m ago`;
  if (s < 86400) return `${Math.round(s / 3600)}h ago`;
  return `${Math.round(s / 86400)}d ago`;
};
const token = () => { try { return localStorage.getItem(TOKEN_KEY) || ''; } catch { return ''; } };

const panel = $('#panel-mods');
let data = null;
let loading = false;

async function api(path, opts = {}) {
  const res = await fetch(`${LAB_API}/${path}`, {
    ...opts,
    headers: { Authorization: `Bearer ${token()}`, ...(opts.body ? { 'Content-Type': 'application/json' } : {}), ...(opts.headers || {}) },
    cache: 'no-store',
  });
  const body = await res.json().catch(() => ({}));
  if (!res.ok) throw new Error(body.error || `HTTP ${res.status}`);
  return body;
}

async function load() {
  if (!token()) {
    $('#mods-q-status').textContent = 'Save LAB_ADMIN_TOKEN in the Lab tab first to load the Mods Queue.';
    return;
  }
  if (loading) return;
  loading = true;
  $('#mods-q-status').textContent = 'Loading Mods Queue…';
  try {
    data = await api('admin/mods-queue');
    render();
    $('#mods-q-status').textContent = `Updated ${new Date(data.at).toLocaleTimeString()}`;
  } catch (e) {
    $('#mods-q-status').textContent = `Could not load Mods Queue: ${e.message}`;
  } finally {
    loading = false;
  }
}

function render() {
  if (!data) return;
  const subs = data.submissions || [];
  const claims = data.claims || [];
  const counts = data.counts || {};
  $('#mods-q-tiles').innerHTML = [
    ['Pending review', subs.filter((s) => s.status === 'pending' || s.status === 'nominated').length, subs.length > 0],
    ['Legacy claims', claims.length, claims.length > 0],
    ['Listed mods', counts.listed || 0, false],
    ['Needs changes', counts.changes || 0, false],
  ].map(([l, v, alert]) => `<div class="db-tile ${alert ? 'is-alert' : ''}"><b>${v}</b><small>${l}</small></div>`).join('');

  $('#mods-sub-count').textContent = String(subs.length);
  $('#mods-sub-list').innerHTML = subs.length ? subs.map((m) => `
    <article class="db-item" data-sub-id="${esc(m.id)}" style="display:grid;gap:10px;padding:14px;border:1px solid var(--line);border-radius:14px;margin-top:10px">
      <div style="display:flex;justify-content:space-between;align-items:flex-start;gap:12px;flex-wrap:wrap">
        <div>
          <b>${esc(m.name)}</b> <span class="db-pill">${esc(m.category)}</span> <span class="db-pill">${esc(m.status)}</span>
          <p class="fine" style="margin:4px 0 0">By <b>${esc(m.submitterName)}</b> · ${esc(ago(m.createdAt))} · <a href="${esc(m.repoUrl)}" target="_blank" rel="noopener">${esc(m.repoUrl)} &nearr;</a>${m.licence ? ` · ${esc(m.licence)}` : ''}</p>
        </div>
        <button type="button" class="toggle" data-copy-ai="${esc(m.id)}">Copy AI malware check prompt</button>
      </div>
      ${(m.bannerUrl || (m.gallery || []).length) ? `<div style="display:flex;gap:8px;flex-wrap:wrap">${[...new Set([m.bannerUrl, ...(m.gallery || [])].filter(Boolean))].map((u) => `<a href="${esc(u)}" target="_blank" rel="noopener"><img src="${esc(u)}" alt="" referrerpolicy="no-referrer" style="height:100px;max-width:200px;border-radius:10px;border:1px solid var(--line);object-fit:cover"></a>`).join('')}</div>` : ''}
      <p style="margin:0;font-size:14px">${esc(m.summary)}</p>
      ${m.body && m.body !== m.summary ? `<details><summary class="fine" style="cursor:pointer">Full description</summary><p class="fine" style="white-space:pre-line;margin-top:6px">${esc(m.body)}</p></details>` : ''}
      <div style="display:flex;gap:8px;flex-wrap:wrap;align-items:center">
        <input type="text" class="mod-review-note" placeholder="Optional note for dev (required if requesting changes)" value="${esc(m.reviewNote)}" style="flex:1;min-width:220px;padding:8px 10px;border-radius:8px;border:1px solid var(--line);background:var(--bg);color:var(--ink)">
        <button type="button" class="ok" data-mod-decision="approve" data-id="${esc(m.id)}">Approve &amp; List</button>
        <button type="button" class="toggle" data-mod-decision="changes" data-id="${esc(m.id)}">Request changes</button>
        <button type="button" class="no" data-mod-decision="reject" data-id="${esc(m.id)}">Reject</button>
      </div>
    </article>`).join('') : '<p class="fine">No mods waiting for review.</p>';

  $('#mods-claim-count').textContent = String(claims.length);
  $('#mods-claim-list').innerHTML = claims.length ? claims.map((c) => `
    <article class="db-item" style="display:flex;justify-content:space-between;align-items:center;gap:12px;flex-wrap:wrap;padding:12px 14px;border:1px solid var(--line);border-radius:14px;margin-top:10px">
      <div>
        <b>${esc(c.modName)}</b> — claimed by <b>${esc(c.userName)}</b> <span class="fine">(${esc(ago(c.createdAt))})</span>
        <p class="fine" style="margin:4px 0 0"><a href="https://github.com/${esc(c.modRepo)}" target="_blank" rel="noopener">github.com/${esc(c.modRepo)} &nearr;</a></p>
        <p style="margin:6px 0 0;font-size:13.5px">${esc(c.note)}</p>
      </div>
      <div class="db-actions">
        <button type="button" class="ok" data-claim-decision="approve" data-id="${esc(c.id)}">Approve claim</button>
        <button type="button" class="no" data-claim-decision="reject" data-id="${esc(c.id)}">Reject</button>
      </div>
    </article>`).join('') : '<p class="fine">No pending legacy ownership claims.</p>';
}

panel?.addEventListener('click', async (ev) => {
  const b = ev.target.closest('button');
  if (!b) return;
  if (b.id === 'mods-q-refresh') { load(); return; }
  if (b.dataset.copyAi) {
    const m = (data?.submissions || []).find((x) => x.id === b.dataset.copyAi);
    if (!m) return;
    const prompt = `Audit this GTA VI PC mod submission for malware, credential stealers, obfuscated binaries, online cheating, or copyrighted game files:\nName: ${m.name}\nCategory: ${m.category}\nRepository: ${m.repoUrl}\nSummary: ${m.summary}\nReport any red flags clearly.`;
    await navigator.clipboard?.writeText(prompt).catch(() => {});
    const prev = b.textContent;
    b.textContent = 'Copied!';
    setTimeout(() => { b.textContent = prev; }, 1500);
    return;
  }
  if (b.dataset.modDecision) {
    const card = b.closest('[data-sub-id]');
    const note = card?.querySelector('.mod-review-note')?.value?.trim() || '';
    b.disabled = true;
    try {
      const r = await api('admin/mod-review', { method: 'POST', body: JSON.stringify({ id: b.dataset.id, decision: b.dataset.modDecision, note }) });
      await load();
      roleNote(r);
    } catch (e) {
      $('#mods-q-status').textContent = `Review failed: ${e.message}`;
      b.disabled = false;
    }
    return;
  }
  if (b.dataset.claimDecision) {
    b.disabled = true;
    try {
      const r = await api('admin/claim-review', { method: 'POST', body: JSON.stringify({ id: b.dataset.id, decision: b.dataset.claimDecision }) });
      await load();
      roleNote(r);
    } catch (e) {
      $('#mods-q-status').textContent = `Claim review failed: ${e.message}`;
      b.disabled = false;
    }
  }
});

// Approvals give the developer the Mod Dev role on Fluxer; say whether that worked.
function roleNote(r) {
  const role = r && r.role;
  if (!role) return;
  const el = $('#mods-q-status');
  if (role.failed?.length) el.textContent = `Approved, but the Mod Dev role couldn't be given${role.error ? ` (${role.error})` : ''}: give it by hand on Fluxer.`;
  else if (role.granted?.length) el.textContent = `Approved: Mod Dev role given on Fluxer (${role.granted.length}).`;
  else el.textContent = 'Approved: no linked developer to give the Mod Dev role to.';
}

window.addEventListener('db-tab', (ev) => { if (ev.detail === 'mods') load(); });
if (panel && !panel.hidden) load();
