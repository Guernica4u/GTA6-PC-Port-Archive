#!/usr/bin/env node
// Automated diagnosis of logs attached to GitHub issues.
//
// Two modes, run as separate workflow steps so the (slow) Rust build only
// happens when there is something to diagnose:
//
//   node .github/scripts/issue-diagnose.mjs prepare
//     Reads the event payload, refuses to run for bots / pull requests /
//     issues that already have a diagnosis comment, finds user-attachment
//     links in the issue body and the new comment, and downloads up to two
//     attachments into $WORK_DIR.
//
//   node .github/scripts/issue-diagnose.mjs analyze
//     Runs `bin/larp.exe diagnose <file> --markdown` on each downloaded file,
//     asks `diagnose --json` for a crash fingerprint (falling back to the
//     Markdown `fingerprint <hex>` line), searches existing issues for it, and
//     writes a comment body to $WORK_DIR/comment.md. The workflow posts that
//     file with `gh issue comment`.
//
// Both modes deliberately exit 0 for every expected "cannot diagnose"
// condition: this workflow must stay green on main before the `diagnose`
// command itself has merged (see #1870). Only unexpected programmer errors
// would fail, and those are logged as warnings instead.
//
// No third-party npm packages: Node 20+ globals (`fetch`, `AbortController`)
// and the standard library only.

import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import fsp from 'node:fs/promises';
import path from 'node:path';

const MARKER = '<!-- larp-diagnose -->';
const MAX_ATTACHMENTS = 2;
const MAX_DOWNLOAD_BYTES = 100 * 1024 * 1024; // 100 MB
const DOWNLOAD_TIMEOUT_MS = 60_000;
const DIAGNOSE_TIMEOUT_MS = 180_000;
const MAX_COMMENT_CHARS = 12_000;
const MAX_REPORT_CHARS = 11_000;

const API_ROOT = (process.env.GITHUB_API_URL || 'https://api.github.com').replace(/\/+$/, '');
const USER_AGENT = 'larp-issue-diagnose/1.0';

const ATTACHMENT_URL_RE = /https:\/\/github\.com\/user-attachments\/files\/[^\s<>"'`]+/gi;
const LOG_REFERENCE_RE = /(?:larp-logs-[A-Za-z0-9._-]*\.zip|\bplay\.log\b|\bcrashes\.log\b)/i;

const token = process.env.GITHUB_TOKEN || process.env.GH_TOKEN || '';

// ---------------------------------------------------------------------------
// Small helpers
// ---------------------------------------------------------------------------

function info(message) {
  console.log(message);
}

function warn(message) {
  // Workflow command values must not contain raw newlines.
  const oneLine = String(message).replace(/\r?\n/g, ' ');
  console.log(`::warning title=Issue diagnosis skipped::${oneLine}`);
}

function setOutput(name, value) {
  const file = process.env.GITHUB_OUTPUT;
  if (!file) {
    console.log(`[output] ${name}=${value}`);
    return;
  }
  fs.appendFileSync(file, `${name}=${value}\n`);
}

function workDir() {
  return process.env.WORK_DIR || path.join(process.env.RUNNER_TEMP || '.', 'issue-diagnose');
}

function loadEvent() {
  const eventPath = process.env.GITHUB_EVENT_PATH;
  if (!eventPath || !fs.existsSync(eventPath)) {
    throw new Error('GITHUB_EVENT_PATH is not available');
  }
  return JSON.parse(fs.readFileSync(eventPath, 'utf8'));
}

function repoParts() {
  const full = process.env.GITHUB_REPOSITORY || '';
  const slash = full.indexOf('/');
  if (slash <= 0) throw new Error('GITHUB_REPOSITORY is not set');
  return { owner: full.slice(0, slash), repo: full.slice(slash + 1) };
}

function isBot(user) {
  if (!user) return true;
  const login = user.login || '';
  return user.type === 'Bot' || login.endsWith('[bot]') || login === 'github-actions[bot]';
}

function issueTexts(payload, issue, comments, eventName) {
  const parts = [issue.body || ''];
  if (eventName === 'issue_comment') {
    parts.push(payload.comment?.body || '');
  } else if (eventName === 'workflow_dispatch') {
    // A maintainer can re-run against an issue whose logs are in any comment.
    for (const comment of comments) parts.push(comment.body || '');
  }
  return parts.join('\n\n');
}

function extractAttachmentUrls(text) {
  const urls = [];
  const seen = new Set();
  for (const raw of text.match(ATTACHMENT_URL_RE) || []) {
    // Markdown prose commonly wraps URLs in parentheses/backticks/punctuation.
    const cleaned = raw.replace(/[),.;:!?\]]+$/u, '');
    if (!cleaned) continue;
    let parsed;
    try {
      parsed = new URL(cleaned);
    } catch {
      continue;
    }
    const pathname = parsed.pathname.toLowerCase();
    if (!pathname.endsWith('.zip') && !pathname.endsWith('.log')) continue;
    if (!parsed.hostname.endsWith('github.com')) continue;
    // Keep the query string out of the dedupe key, but keep it for the GET.
    const key = `${parsed.origin}${parsed.pathname}`;
    if (seen.has(key)) continue;
    seen.add(key);
    urls.push(parsed.toString());
  }
  return urls;
}

async function api(pathname, options = {}) {
  const headers = {
    Accept: 'application/vnd.github+json',
    'X-GitHub-Api-Version': '2022-11-28',
    'User-Agent': USER_AGENT,
    ...(options.headers || {}),
  };
  if (token) headers.Authorization = `Bearer ${token}`;
  const response = await fetch(`${API_ROOT}${pathname}`, { ...options, headers });
  if (!response.ok) {
    const body = await response.text().catch(() => '');
    throw new Error(`GitHub API ${options.method || 'GET'} ${pathname} -> ${response.status}: ${body.slice(0, 300)}`);
  }
  return response;
}

async function getIssue(owner, repo, issueNumber) {
  const response = await api(`/repos/${owner}/${repo}/issues/${issueNumber}`);
  return response.json();
}

async function listComments(owner, repo, issueNumber) {
  const comments = [];
  // 10 pages of 100 is far beyond any issue this bot should be commenting on.
  for (let page = 1; page <= 10; page += 1) {
    const response = await api(
      `/repos/${owner}/${repo}/issues/${issueNumber}/comments?per_page=100&page=${page}`,
    );
    const batch = await response.json();
    comments.push(...batch);
    if (batch.length < 100) break;
  }
  return comments;
}

function hasMarker(comments) {
  return comments.some((comment) => (comment.body || '').includes(MARKER));
}

// ---------------------------------------------------------------------------
// Attachment download
// ---------------------------------------------------------------------------

function attachmentFileName(url, index) {
  let base = `attachment-${index}`;
  try {
    const parsed = new URL(url);
    base = path.basename(decodeURIComponent(parsed.pathname)) || base;
  } catch {
    // Keep the fallback name.
  }
  const cleaned = base.replace(/[^A-Za-z0-9._-]+/g, '_').replace(/^_+|_+$/g, '').slice(0, 90);
  return `${index}-${cleaned || 'attachment'}`;
}

async function downloadAttachment(url, destination) {
  // User attachments in public repositories work unauthenticated, but a token
  // is harmless and helps when the repository is private. Retry anonymously if
  // the authenticated request is rejected.
  const attempts = token ? [true, false] : [false];
  let lastError = null;

  for (const useAuth of attempts) {
    const controller = new AbortController();
    const timer = setTimeout(() => controller.abort(), DOWNLOAD_TIMEOUT_MS);
    try {
      const headers = {
        Accept: '*/*',
        'User-Agent': USER_AGENT,
      };
      if (useAuth) headers.Authorization = `Bearer ${token}`;
      const response = await fetch(url, {
        headers,
        redirect: 'follow',
        signal: controller.signal,
      });
      if (!response.ok) {
        throw new Error(`HTTP ${response.status}`);
      }
      // A redirect to the login page means the attachment is not public.
      if (/\/login(?:[/?]|$)/.test(response.url)) {
        throw new Error('redirected to GitHub login');
      }
      const declared = Number(response.headers.get('content-length') || 0);
      if (declared > MAX_DOWNLOAD_BYTES) {
        throw new Error(`attachment is ${declared} bytes (limit ${MAX_DOWNLOAD_BYTES})`);
      }
      if (!response.body) throw new Error('response had no body');

      const reader = response.body.getReader();
      const handle = await fsp.open(destination, 'w');
      let total = 0;
      try {
        for (;;) {
          const { done, value } = await reader.read();
          if (done) break;
          total += value.byteLength;
          if (total > MAX_DOWNLOAD_BYTES) {
            throw new Error(`attachment exceeds ${MAX_DOWNLOAD_BYTES} bytes`);
          }
          await handle.write(value);
        }
      } catch (error) {
        await handle.close().catch(() => {});
        await fsp.unlink(destination).catch(() => {});
        throw error;
      }
      await handle.close();
      if (total === 0) {
        await fsp.unlink(destination).catch(() => {});
        throw new Error('attachment was empty');
      }
      return total;
    } catch (error) {
      lastError = error;
      await fsp.unlink(destination).catch(() => {});
      if (useAuth) {
        info(`authenticated download failed (${error.message}); retrying anonymously`);
        continue;
      }
    } finally {
      clearTimeout(timer);
    }
  }
  throw lastError || new Error('download failed');
}

// ---------------------------------------------------------------------------
// prepare
// ---------------------------------------------------------------------------

async function prepare() {
  const payload = loadEvent();
  const eventName = process.env.GITHUB_EVENT_NAME || payload.action || '';

  const issueNumber = Number(
    process.env.ISSUE_NUMBER || payload.issue?.number || payload.inputs?.issue_number || '',
  );
  if (!Number.isInteger(issueNumber) || issueNumber <= 0) {
    info('No issue number in the event payload; nothing to do.');
    setOutput('run', 'false');
    return;
  }

  const { owner, repo } = repoParts();

  // `issues` and `issue_comment` payloads already carry the issue, but fetching
  // it keeps the body fresh and supports workflow_dispatch.
  let issue = payload.issue;
  if (!issue || issueNumber !== payload.issue?.number) {
    issue = await getIssue(owner, repo, issueNumber);
  }

  if (issue.pull_request) {
    info('Pull requests are not diagnosed by this workflow.');
    setOutput('run', 'false');
    return;
  }

  const actor = eventName === 'issue_comment' ? payload.comment?.user : issue.user;
  if (isBot(actor)) {
    info(`Skipping bot author ${actor?.login || '(unknown)'}.`);
    setOutput('run', 'false');
    return;
  }

  const comments = await listComments(owner, repo, issueNumber);
  if (hasMarker(comments)) {
    info('A diagnosis comment already exists; skipping.');
    setOutput('run', 'false');
    return;
  }

  const text = issueTexts(payload, issue, comments, eventName);
  const urls = extractAttachmentUrls(text);
  if (!urls.length) {
    if (LOG_REFERENCE_RE.test(text)) {
      info('The report mentions logs but has no downloadable user-attachment link; skipping.');
    } else {
      info('No log attachment links found; skipping.');
    }
    setOutput('run', 'false');
    return;
  }

  const dir = workDir();
  const attachmentsDir = path.join(dir, 'attachments');
  await fsp.rm(dir, { recursive: true, force: true });
  await fsp.mkdir(attachmentsDir, { recursive: true });

  const downloaded = [];
  for (const [index, url] of urls.slice(0, MAX_ATTACHMENTS).entries()) {
    const file = path.join(attachmentsDir, attachmentFileName(url, index + 1));
    try {
      const bytes = await downloadAttachment(url, file);
      info(`Downloaded ${path.basename(file)} (${bytes} bytes).`);
      downloaded.push({ url, file, name: path.basename(file) });
    } catch (error) {
      info(`Could not download ${url}: ${error.message}`);
    }
  }

  if (!downloaded.length) {
    info('No attachment could be downloaded; skipping.');
    setOutput('run', 'false');
    return;
  }

  const plan = { issue: issueNumber, event: eventName, attachments: downloaded };
  await fsp.writeFile(path.join(dir, 'plan.json'), JSON.stringify(plan, null, 2), 'utf8');
  setOutput('run', 'true');
  setOutput('issue', String(issueNumber));
  info(`Prepared ${downloaded.length} attachment(s) for issue #${issueNumber}.`);
}

// ---------------------------------------------------------------------------
// analyze
// ---------------------------------------------------------------------------

function diagnoseAvailable(exe) {
  const result = spawnSync(exe, ['diagnose', '--help'], {
    encoding: 'utf8',
    timeout: 30_000,
    maxBuffer: 2 * 1024 * 1024,
    windowsHide: true,
  });
  if (result.error || result.status !== 0) {
    return false;
  }
  // Some older builds may have a different command with a similar name; make
  // sure the subcommand really exists rather than printing a usage error.
  const output = `${result.stdout || ''}\n${result.stderr || ''}`;
  return !/unrecognized subcommand|unexpected argument|invalid subcommand/i.test(output);
}

function runDiagnose(exe, file, format = '--markdown') {
  const result = spawnSync(exe, ['diagnose', file, format], {
    encoding: 'utf8',
    timeout: DIAGNOSE_TIMEOUT_MS,
    maxBuffer: 32 * 1024 * 1024,
    windowsHide: true,
  });
  if (result.error) {
    return { status: null, stdout: '', stderr: result.error.message };
  }
  return {
    status: result.status,
    stdout: result.stdout || '',
    stderr: result.stderr || '',
  };
}

// Crash fingerprints are hex strings emitted by `diagnose`; keep the accepted
// shape strict so a malformed value can never become a search query.
const FINGERPRINT_RE = /^[0-9a-fA-F]{8,128}$/;

function normalizeFingerprint(value) {
  if (typeof value !== 'string') return null;
  const trimmed = value.trim();
  return FINGERPRINT_RE.test(trimmed) ? trimmed : null;
}

function fingerprintFromMarkdown(markdown) {
  const match = String(markdown || '').match(
    /(?:^|\n)\s*(?:[-*]\s*)?fingerprint\s*[:=]?\s*([0-9a-fA-F]{8,128})\b/i,
  );
  return match ? normalizeFingerprint(match[1]) : null;
}

function getFingerprint(exe, file, markdown) {
  // Prefer the machine-readable output; it is stable and needs no Markdown
  // parsing. Older builds without --json still work via the fallback.
  const json = runDiagnose(exe, file, '--json');
  if (json.status === 0) {
    try {
      const parsed = JSON.parse(json.stdout.replace(/^\uFEFF/, ''));
      const fingerprint = normalizeFingerprint(parsed?.fingerprint);
      if (fingerprint) return fingerprint;
      info('diagnose --json did not contain a valid fingerprint; checking Markdown.');
    } catch (error) {
      info(`Could not parse diagnose --json output (${error.message}); checking Markdown.`);
    }
  } else {
    info(
      `diagnose --json exited ${json.status ?? 'without a status'}; ` +
        'falling back to the Markdown fingerprint.',
    );
  }
  return fingerprintFromMarkdown(markdown);
}

function codeFence(text) {
  const fence = text.includes('```') ? '````' : '```';
  return `${fence}\n${text.trimEnd()}\n${fence}`;
}

function formatReport(result) {
  const stdout = sanitizeReport(result.stdout);
  const stderr = sanitizeReport(result.stderr);
  const parts = [];
  if (stdout) parts.push(stdout);
  if (stderr) {
    parts.push(
      [
        '<details>',
        '<summary>diagnose stderr</summary>',
        '',
        codeFence(stderr),
        '',
        '</details>',
      ].join('\n'),
    );
  } else if (!stdout && result.status !== 0) {
    parts.push(`Diagnosis failed (exit ${result.status ?? 'unknown'}).`);
  }
  return parts.join('\n\n');
}

function sanitizeReport(text) {
  if (!text) return '';
  // The marker is hidden, but never let tool output fake an existing comment.
  return text
    .replaceAll(MARKER, '<!-- larp-diagnose output -->')
    .replace(/\r\n/g, '\n')
    .trim();
}

function truncateReport(text) {
  if (text.length <= MAX_REPORT_CHARS) return text;
  return `${text.slice(0, MAX_REPORT_CHARS)}\n\n_… output truncated …_`;
}

function displayName(name) {
  return name.replace(/[`<>]/g, '_');
}

async function searchRelatedIssues(owner, repo, fingerprints, currentIssue) {
  const matches = [];
  const seen = new Set([currentIssue]);

  for (const fingerprint of fingerprints) {
    const query = `"${fingerprint}" repo:${owner}/${repo} is:issue`;
    const response = await api(
      `/search/issues?q=${encodeURIComponent(query)}&per_page=20&sort=updated&order=desc`,
    );
    const data = await response.json();
    for (const item of data.items || []) {
      if (!item || item.pull_request || !Number.isInteger(item.number)) continue;
      if (seen.has(item.number)) continue;
      seen.add(item.number);
      matches.push(item);
      if (matches.length >= 5) return matches;
    }
  }

  return matches;
}

function relatedLinkLabel(item) {
  const title = String(item.title || '(untitled)')
    .replace(/\s+/g, ' ')
    .replace(/[\[\]]/g, '\\$&')
    .trim()
    .slice(0, 160);
  return `#${item.number} ${title}`;
}

function formatRelatedSection(matches, owner, repo) {
  if (!matches.length) return '';
  const lines = matches.map((item) => {
    const fallback = `https://github.com/${owner}/${repo}/issues/${item.number}`;
    const url = /^https:\/\/github\.com\//.test(item.html_url || '') ? item.html_url : fallback;
    return `- [${relatedLinkLabel(item)}](${url}) (${item.state || 'unknown'})`;
  });
  return `### Possibly related reports\n\n${lines.join('\n')}`;
}

function buildComment(sections, relatedMatches = [], owner = '', repo = '') {
  const header = `${MARKER}\n### Automated log diagnosis\n\n`;
  const footer =
    '\n\n---\n' +
    '_This diagnosis was generated automatically by the LARP issue triage workflow and may be ' +
    'incomplete or wrong. If the report is missing data, attach the archive from ' +
    '`bin\\larp.exe zip-logs` (`larp-logs-*.zip`)._\n';
  const relatedText = formatRelatedSection(relatedMatches, owner, repo);
  const relatedPart = relatedText ? `\n\n${relatedText}` : '';

  let budget = MAX_COMMENT_CHARS - header.length - footer.length - relatedPart.length;
  let body = '';
  for (const section of sections) {
    const block = `**\`${displayName(section.name)}\`**\n\n${section.report}\n\n`;
    if (block.length <= budget) {
      body += block;
      budget -= block.length;
      continue;
    }
    if (budget > 200) {
      body += `${block.slice(0, Math.max(0, budget - 80)).trimEnd()}\n\n_… comment truncated …_\n\n`;
    }
    break;
  }

  const comment = `${header}${body.trimEnd()}${relatedPart}${footer}`;
  if (comment.length <= MAX_COMMENT_CHARS) return comment;

  // Belt and braces: keep the header, related links, and footer; hard-trim the
  // report body instead.
  const notice = '\n\n_… comment truncated …_';
  const room = Math.max(
    0,
    MAX_COMMENT_CHARS - header.length - footer.length - relatedPart.length - notice.length,
  );
  return `${header}${body.slice(0, room).trimEnd()}${notice}${relatedPart}${footer}`;
}

async function analyze() {
  const dir = workDir();
  const planPath = path.join(dir, 'plan.json');
  if (!fs.existsSync(planPath)) {
    info('No plan.json from the prepare step; nothing to diagnose.');
    setOutput('post', 'false');
    return;
  }

  const plan = JSON.parse(fs.readFileSync(planPath, 'utf8'));
  const issueNumber = Number(plan.issue);
  if (!Number.isInteger(issueNumber) || issueNumber <= 0) {
    info('Plan has no issue number; nothing to do.');
    setOutput('post', 'false');
    return;
  }

  const exe = process.env.LARP_EXE || path.join(process.env.GITHUB_WORKSPACE || '.', 'bin', 'larp.exe');
  if (!fs.existsSync(exe)) {
    info(`larp.exe was not built (${exe}); skipping diagnosis.`);
    setOutput('post', 'false');
    return;
  }
  if (!diagnoseAvailable(exe)) {
    info('`larp.exe diagnose` is not available in this build yet; skipping diagnosis.');
    setOutput('post', 'false');
    return;
  }

  const { owner, repo } = repoParts();
  const sections = [];
  const fingerprints = new Set();
  for (const attachment of plan.attachments || []) {
    if (!attachment.file || !fs.existsSync(attachment.file)) continue;
    const name = attachment.name || path.basename(attachment.file);
    info(`Diagnosing ${name}…`);
    const result = runDiagnose(exe, attachment.file);
    if (result.status !== 0) {
      info(`diagnose exited ${result.status ?? 'without a status'} for ${name}`);
    }
    const report = formatReport(result);
    if (!report) {
      info(`No diagnosis output for ${name}; dropping it.`);
      continue;
    }
    if (result.status === 0) {
      const fingerprint = getFingerprint(exe, attachment.file, result.stdout);
      if (fingerprint) {
        fingerprints.add(fingerprint);
        info(`Crash fingerprint: ${fingerprint}`);
      } else {
        info(`No crash fingerprint for ${name}; skipping fingerprint dedup.`);
      }
    }
    sections.push({
      name,
      report: truncateReport(report),
    });
  }

  if (!sections.length) {
    info('No usable diagnosis output; not commenting.');
    setOutput('post', 'false');
    return;
  }

  let related = [];
  if (fingerprints.size) {
    try {
      related = await searchRelatedIssues(owner, repo, [...fingerprints], issueNumber);
      info(`Fingerprint search matched ${related.length} related issue(s).`);
    } catch (error) {
      info(`Fingerprint search failed (${error.message}); continuing without related reports.`);
    }
  }

  // Re-check just before commenting: two events for the same issue could race
  // even with concurrency groups (e.g. a dispatch started in parallel).
  const comments = await listComments(owner, repo, issueNumber);
  if (hasMarker(comments)) {
    info('A diagnosis comment appeared while running; not commenting again.');
    setOutput('post', 'false');
    return;
  }

  const commentFile = path.join(dir, 'comment.md');
  await fsp.writeFile(commentFile, buildComment(sections, related, owner, repo), 'utf8');
  setOutput('post', 'true');
  setOutput('comment_file', commentFile);
  info(
    `Wrote diagnosis comment (${sections.length} attachment(s), ` +
      `${related.length} related issue(s)) to ${commentFile}.`,
  );
}

// ---------------------------------------------------------------------------

async function main() {
  const mode = process.argv[2];
  if (mode === 'prepare') {
    await prepare();
  } else if (mode === 'analyze') {
    await analyze();
  } else {
    throw new Error(`unknown mode: ${mode || '(none)'}; expected "prepare" or "analyze"`);
  }
}

main().catch((error) => {
  // Never turn an infrastructure hiccup into a red workflow on every issue.
  warn(error?.stack || error?.message || String(error));
  if (process.argv[2] === 'prepare') setOutput('run', 'false');
  if (process.argv[2] === 'analyze') setOutput('post', 'false');
});
