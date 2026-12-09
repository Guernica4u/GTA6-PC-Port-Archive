// PortWatch Lab scoring run (.github/workflows/lab.yml, every 15 minutes).
//  1. Downloads the last 30 days of reports from the Lab API (functions/api/lab, admin token).
//  2. Runs the engine (assets/js/lab-engine.js) over all of them.
//  3. Writes data/community.json, which the site reads (the main bar, the race and the Lab page).
//  4. Sends each tester's new reliability back to the API (it weights their reports in the next run; since
//     2026-12-01 it pays no bonus and gates no level), which updates levels and queues their Fluxer roles.
//     Reports are no longer flagged (owner, 2026-12-01); the first call asks the API to lift any flag still
//     standing, with its points.
//  5. Posts score changes to #results and anything odd (a burst of new accounts, a big jump) to #owner-desk.
// Steps 1-3 take seconds; step 4 took about 15 minutes when it relevelled every tester (~1,300 on 2026-12-01)
// and over 40 by 2026-12-07, so since 12-08 it sends only testers whose reliability changed. Run
// in one go, the scores waited for it before they could be committed, so the workflow runs two parts
// (2026-12-01, after the owner saw cards up to 2.5 hours old):
//   --publish            steps 1-3 and 5, and saves step 4's input to lab-users.json; the workflow then
//                        commits and deploys the scores. --hourly also posts the "burst of new accounts"
//                        warnings, which would otherwise repeat every 15 minutes. --all-levels puts every
//                        tester in lab-users.json, not just those whose reliability changed.
//   --levels             step 4 from lab-users.json (a separate job, once an hour).
//   (no flag)            everything in one go, as before.
// Usage: LAB_ADMIN_TOKEN=… node scripts/lab-aggregate.mjs [--publish [--hourly] | --levels] [--dry-run]
import { readFile, writeFile } from 'node:fs/promises';
import { scoreBuilds } from '../assets/js/lab-engine.js';
import { scoreEffort } from '../assets/js/scoring.js';

const LAB = (process.env.LAB_API || 'https://portwatch-vi.xyz/api/lab').replace(/\/$/, '');
const TOKEN = process.env.LAB_ADMIN_TOKEN;
const args = process.argv.slice(2);
const DRY = args.includes('--dry-run');
const PUBLISH = args.includes('--publish');
const LEVELS = args.includes('--levels');
const HOURLY = !PUBLISH || args.includes('--hourly');
const OUT = new URL('../data/community.json', import.meta.url);
const USERS = new URL('../lab-users.json', import.meta.url); // git-ignored; handed to the levels job as an artifact
if (!TOKEN) { console.log('No LAB_ADMIN_TOKEN: the Lab isn\'t set up yet, nothing to do.'); process.exit(0); }

async function lab(path, init = {}) {
  const res = await fetch(`${LAB}${path}`, { ...init, headers: { Authorization: `Bearer ${TOKEN}`, 'Content-Type': 'application/json' }, signal: AbortSignal.timeout(60_000) });
  const body = await res.json().catch(() => ({}));
  if (!res.ok) throw new Error(`${path}: HTTP ${res.status} ${body.error || ''}`);
  return body;
}
async function post(url, content) {
  if (!url || DRY) { if (content) console.log(`[webhook] ${content}`); return; }
  for (let i = 0; i < content.length; i += 1900) {
    await fetch(url, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ content: content.slice(i, i + 1900), allowed_mentions: { parse: [] } }) }).catch((e) => console.log('webhook failed', e.message));
  }
}

// 4. Reliability and levels back to the Lab, 40 testers per call, then drain the Fluxer role queue.
async function sendLevels(users) {
  const entries = Object.entries(users);
  if (DRY) { console.log(`Would send levels for ${entries.length} testers.`); return; }
  for (let i = 0; i < entries.length; i += 40) {
    const r = await lab('/admin/apply', { method: 'POST', body: JSON.stringify({ users: Object.fromEntries(entries.slice(i, i + 40)), liftAll: i === 0 }) });
    if (r.lifted) console.log(`Lifted ${r.lifted} old flags and gave their points back.`);
  }
  for (let i = 0; i < 20; i++) { const r = await lab('/admin/roles', { method: 'POST', body: '{}' }); if (!r.done || r.waiting) break; }
  console.log(`Sent levels for ${entries.length} testers.`);
}

if (LEVELS) {
  await sendLevels(JSON.parse(await readFile(USERS, 'utf8')));
  process.exit(0);
}

// 1. Export, page by page.
let page = await lab('/admin/export');
const { users, builds } = page;
const reports = [...page.reports];
while (page.next) { page = await lab(`/admin/export?after=${page.next}`); reports.push(...page.reports); }
console.log(`${reports.length} reports from ${Object.keys(users).length} testers on ${builds.length} builds.`);

// 2. Score. Held builds keep what they had: their reports still count towards testers' reliability.
const result = scoreBuilds({ reports, users });
const previous = JSON.parse(await readFile(OUT, 'utf8').catch(() => '{}'));
const tracker = JSON.parse(await readFile(new URL('../data/tracker.json', import.meta.url), 'utf8'));
const efforts = Object.fromEntries((tracker.efforts || []).map((e) => [e.id, e]));

// This file is public (/data/community.json), so it carries scores only: no scale, weights or the engine's
// learned settings for anyone to quote or game (owner's call, 2026-11-29). `reference` names the PC that
// fps is put on, which the Lab page shows.
const out = {
  updated: new Date().toISOString(),
  note: 'Scores from PortWatch Lab reports. Since 2026-11-30 they are the site\'s main progress bar and race.',
  reference: result.model?.reference || null,
  totals: { testers: Object.keys(result.users).length, reports: result.model?.reportsUsed ?? 0 },
  builds: {},
};
for (const b of builds) {
  if (b.status === 'held' && previous.builds?.[b.id]) { out.builds[b.id] = { ...previous.builds[b.id], status: 'held' }; continue; }
  // Retired builds stay in the file (owner, 2026-12-09), scored from the reports they had, for the Lab's Retired
  // tab; the homepage race and the mods shelf only take builds in testing. Totals above count every report.
  if (!['testing', 'held', 'retired'].includes(b.status)) continue;
  const r = result.builds[b.id];
  const effort = b.effort_id && efforts[b.effort_id];
  out.builds[b.id] = {
    name: b.name, repo: b.repo, effortId: b.effort_id || null, status: b.status,
    // The site's own score for the same build, for comparison while the Lab is on trial.
    siteScore: effort ? scoreEffort(effort).score : null,
    ...(r || { testers: 0, reports: 0 }),
  };
}

// 3. What changed, for #results and #owner-desk. A burst stays true run after run, so its warning goes out
// with the hourly run only; a big jump is news at once.
const lines = [], flags = [];
for (const [id, b] of Object.entries(out.builds)) {
  const before = previous.builds?.[id]?.lab?.score;
  const now = b.lab?.score;
  if (now == null) continue;
  if (before == null) lines.push(`🆕 **${b.name}**: first trial score, **${now}%** from ${b.testers} testers`);
  else if (Math.abs(now - before) >= 1) lines.push(`${now > before ? '📈' : '📉'} **${b.name}**: ${before}% → **${now}%** (${b.testers} testers)`);
  if (before != null && Math.abs(now - before) >= 10) flags.push(`⚠️ **${b.name}** moved ${Math.round((now - before) * 10) / 10} points in one run. Check #evidence and recent reports; \`!hold ${id}\` freezes it.`);
  if (b.burst && HOURLY) flags.push(`⚠️ **${b.name}**: many of its reports come from accounts a few days old. That's what a brigade looks like. Their reports already count less; \`!hold ${id}\` freezes the score while you look.`);
}

if (DRY) { console.log(JSON.stringify(out, null, 2)); process.exit(0); }
// Only a real change is written. A new timestamp alone would mean a commit and a site deploy every run
// with nothing to show.
const same = JSON.stringify({ ...out, updated: null }) === JSON.stringify({ ...previous, updated: null });
if (same) console.log('Scores unchanged: community.json left as it is.');
else await writeFile(OUT, `${JSON.stringify(out, null, 2)}\n`);

// Only testers whose reliability moved are sent (2026-12-08). Sending all ~2,000+ every hour had outgrown the
// levels job's 40-minute limit (cut off 4 times on 12-07/08). Nothing else in the send matters: levels come
// from reports, builds, evidence and points alone, and every route that changes those relevels the tester
// itself; no level needs account age. --all-levels (a manual run) still sends everyone.
const ALL_LEVELS = !PUBLISH || args.includes('--all-levels');
const toSend = ALL_LEVELS ? result.users : Object.fromEntries(Object.entries(result.users).filter(([id, u]) => {
  const stored = Number(users[id]?.reliability);
  return !Number.isFinite(stored) || Math.abs(stored - u.reliability) >= 0.0005;
}));
console.log(`Levels: ${Object.keys(toSend).length} of ${Object.keys(result.users).length} testers to send.`);
if (PUBLISH) await writeFile(USERS, JSON.stringify(toSend));
else await sendLevels(toSend);

// 5. Tell the server.
if (lines.length) await post(process.env.LAB_WEBHOOK_RESULTS, ['**Lab scoring run**', ...lines].join('\n'));
if (flags.length) await post(process.env.LAB_WEBHOOK_STAFF, flags.join('\n'));
console.log(`Wrote ${Object.keys(out.builds).length} builds; ${lines.length} changes, ${flags.length} flags.`);
