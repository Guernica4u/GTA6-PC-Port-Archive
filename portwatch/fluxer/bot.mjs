// PortWatch Lab bot for Fluxer. Needs Node 22 or later (built-in WebSocket and fetch) and one package, Anthropic's SDK,
// for the AI automod in automod.mjs (npm install in this folder; Railway does it on deploy).
//   FLUXER_BOT_TOKEN=… FLUXER_GUILD_ID=… LAB_ADMIN_TOKEN=… ANTHROPIC_API_KEY=… node fluxer/bot.mjs
// It must run all the time, so it lives on a small always-on machine (see LAB.md), not on the owner's PC.
//
// What it does:
//  - Welcomes new members by DM with the way in: log in at the Lab, add your PC, test.
//  - Answers !report, !specs, !nominate, !me, !top, !builds, !rule, !4k, !claim and !help (Fluxer has no slash commands yet).
//  - Keeps a leaderboard of the top 15 testers as the newest message in #results, checked every 15 minutes.
//  - Keeps #evidence to screenshots, and reacts ✅ to a 4K (3840×2160) image or ❌ to any other size.
//  - Automod, because Fluxer has none (new and edited messages, staff exempt): deletes magnet links, torrent
//    and repack sites, file hosts, invites to other servers, link shorteners, executables, archives and
//    .torrent files, and requests for builds, executables or game files; each is a warning, stored in the
//    Lab database, and every third in 30 days mutes (1 h, 24 h, a week). Links of any other kind are for
//    Trusted Testers and up: below that they're removed with an explanation but no warning.
//    Helpers (any role with "helper" in its name) are never warned or muted by automod, and banned words and
//    the request check don't apply to them; download links and files are still removed.
//  - Then automod.mjs: spam and raid checks, and an AI (Claude Haiku 5.5) that reads every other message in context
//    and enforces the server's rules in any language, including whatever staff post in #rules and #automod-notes.
//    Every removal is a case in #mod-log that staff undo with a ↩️ reaction; members can !appeal a warning.
//  - Every two minutes, asks the Lab API to send queued role changes (levels → roles).
//  - Banned words staff add with !banword (removed + a warning) or !censor (removed only), !unbanword and
//    !bannedwords: kept in the Lab database, read every 2 minutes.
//  - Developer role claims: !claim lead-dev|mod-dev posts a ticket for staff, who !approve or !deny it.
//  - Modmail (modmail.mjs): a DM to the bot that isn't a command opens a ticket channel only staff see, and any
//    moderator answers there; !close ends it with a transcript in #modmail-log. !tickets, !contact <@user>.
//  - Staff commands: !open, !hold, !reject, !retire, !mod, !modcat, !untrust, !trust, !grant, !verify, !warn, !warnings,
//    !clearwarns, !mute, !unmute, !banword, !censor, !unbanword, !bannedwords, !claims, !approve, !deny, !revoke, !moddev.
//
// Optional settings: FLUXER_API (default https://fluxer.com/api/v1, the "api_public" address in
// https://fluxer.com/.well-known/fluxer), LAB_API (default
// https://portwatch-vi.xyz/api/lab), LAB_SITE (default https://portwatch-vi.xyz), STAFF_ROLE_IDS (comma
// separated), HELPER_ROLE_IDS (comma separated, on top of the roles named "helper"), TESTER_ROLE_ID,
// TRUSTED_ROLE_ID, LAB_EVIDENCE_CHANNEL, LAB_MODLOG_CHANNEL, LAB_LEADERBOARD_CHANNEL
// (default: the channel named "results"), LAB_CLAIMS_CHANNEL (default: "role-claims"), LEAD_DEV_ROLE_ID,
// MOD_DEV_ROLE_ID (default: the roles named "Lead Dev" and "Mod Dev"), LAB_BOTCMD_CHANNEL
// (commands are answered only there and in DMs, staff excepted, so busy chat channels stay readable), and the
// automod's (see automod.mjs): ANTHROPIC_API_KEY, AUTOMOD_DAILY_USD, LAB_RULES_CHANNEL, LAB_AUTOMOD_NOTES_CHANNEL,
// and modmail's (see modmail.mjs): LAB_MODMAIL_CATEGORY, LAB_MODMAIL_LOG, LAB_MODMAIL_PING.
//
// Fluxer's gateway is documented as Discord-like (docs.fluxer.com/gateway). The op codes below are
// Discord's (0 dispatch, 1 heartbeat, 2 identify, 6 resume, 7 reconnect, 9 invalid session, 10 hello,
// 11 ack); check them against the docs on first run, it logs every op it doesn't know.

import { createAutomod } from './automod.mjs';
import { createModmail } from './modmail.mjs';

const env = process.env;
const API = (env.FLUXER_API || 'https://fluxer.com/api/v1').replace(/\/$/, '');
const LAB = (env.LAB_API || 'https://portwatch-vi.xyz/api/lab').replace(/\/$/, '');
const SITE = (env.LAB_SITE || 'https://portwatch-vi.xyz').replace(/\/$/, '');
const TOKEN = env.FLUXER_BOT_TOKEN;
const GUILD = env.FLUXER_GUILD_ID;
const STAFF = new Set((env.STAFF_ROLE_IDS || '').split(',').map((s) => s.trim()).filter(Boolean));
if (!TOKEN || !GUILD) { console.error('Set FLUXER_BOT_TOKEN and FLUXER_GUILD_ID.'); process.exit(1); }

const RULE = 'Test at **1440p upscaled to 4K**: a **3840×2160 output**, rendered at 2560×1440 with **DLSS or FSR on Quality, XeSS on Ultra Quality**, or the game\'s own upscaler at a 67% render scale. No 4K screen? Turn on DSR (NVIDIA) or VSR (AMD): type `!4k` for how. No driver upscaling (RSR, NIS) and **no frame generation** of any kind (DLSS FG, FSR FG, AFMF, Smooth Motion, Lossless Scaling). Reports that break this are refused, and hidden frame generation stands out against every other card like yours. **Ray tracing** can be on or off, but say which: the two are scored separately, and only RT on can reach full Series X parity.';
const HELP = [
  '**PortWatch Lab**: community testing for GTA VI PC builds.',
  `• \`!report [build]\`: report how a build ran on your PC → ${SITE}/lab/#report`,
  `• \`!specs\`: add your PC (needed for the Tester role) → ${SITE}/lab/#specs`,
  `• \`!nominate\`: put a build forward (Trusted Testers) → ${SITE}/lab/#nominate`,
  '• `!builds`: what\'s being tested and the trial scores',
  '• `!me`: your points and level',
  '• `!top`: the top testers (the full board is in #results)',
  '• `!rule`: the testing rule',
  '• `!4k`: how to play and take screenshots at 4K on a 1440p or 1080p screen',
  '• `!claim lead-dev <your build and evidence>` or `!claim mod-dev <your mod and evidence>`: ask staff for a developer role',
  'Commands work in #bot-commands and in DMs with the bot.',
  'Never post or ask for download links, game files or executables: they\'re deleted and count as a warning (every third warning mutes you). Copies of builds are a common way to spread malware.',
  'Links unlock at Trusted Tester.',
  'Got a warning you think was a mistake? DM the bot `!appeal <case> <what you meant>` within 48 hours.',
  'Need a moderator? DM the bot a message (not a command): it goes to the whole staff team as a ticket, and their answers come back to you there.',
].join('\n');
// Most testers have 1440p or 1080p screens (#evidence, 2026-11-30: ~90% of screenshots), which can't output
// 4K without driver supersampling. The same steps are on the Lab's report form under "No 4K screen?".
const FOURK = [
  '**Playing and taking screenshots at 4K on a 1440p or 1080p screen**',
  '1. **Turn on driver supersampling** (allowed: it scales down, not up).',
  '   • NVIDIA: NVIDIA App → Graphics → Global settings → DSR - Factors. 1440p screen: tick **2.25x DL** (2.25x on GTX). 1080p screen: tick **4.00x**.',
  '   • AMD: AMD Software → Gaming → Display → **Virtual Super Resolution** on.',
  '   • Intel Arc on Windows: no such setting as far as we know, so you need a 4K screen.',
  '   • Linux (any card): run the game in gamescope: `gamescope -w 3840 -h 2160 -W 2560 -H 1440 -f -- (command)` on a 1440p screen, or `-W 1920 -H 1080` on a 1080p one (`%command%` in Steam\'s launch options). Screenshot with gamescope\'s **Super+S**: the PNG in /tmp/gamescope_*.png stays 4K.',
  '2. **Set Windows itself to 3840×2160** (Settings → System → Display → Display resolution; it\'s listed once step 1 is on), then start the build with DLSS or FSR on Quality (XeSS on Ultra Quality). Most builds draw at the desktop\'s size, so DSR or VSR alone doesn\'t make them 4K. Set Windows back afterwards.',
  '3. **Screenshot in the world with your fps overlay**: **Win+PrtScn** (Pictures → Screenshots) or Xbox Game Bar Win+Alt+PrtScn. The NVIDIA overlay often doesn\'t count these builds as games, and Steam F12 saves the window\'s size. Check the file is 3840×2160.',
  '4. **Post it in #evidence** (I react ✅ to 4K), then Copy message link → paste it in your report.',
  'Test the whole run like this, not just the screenshot: the Lab measures your fps at a 4K output.',
].join('\n');

const log = (...a) => console.log(new Date().toISOString(), ...a);
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

// ---------- REST ----------

// Fluxer is moving from fluxer.app to fluxer.com. If the API address can't be reached at all (a network error,
// not an HTTP answer), the next published address is tried. Seen 2026-11-30 01:06 UTC: from Railway every call
// to fluxer.com/api failed with "fetch failed" while the same address answered elsewhere, and the bot, which
// quit on a failed start, stayed down.
// (web.fluxer.app is Fluxer's own app's address: it answers bots with "Invalid API origin", so it isn't listed.)
// When neither address can be reached, the call goes through the Lab API on Cloudflare, which holds the same
// bot token (that was the case on 2026-11-30 from 01:05 UTC), and stays on that route for five minutes.
const API_BASES = [...new Set([API, 'https://fluxer.com/api/v1', 'https://api.fluxer.app/v1'])];
let apiBase = API;
let directDownUntil = 0;
const GATEWAY = (env.FLUXER_GATEWAY || 'wss://gateway.fluxer.com').replace(/\/$/, '');

async function viaLab(path, init) {
  const r = await lab('/admin/fluxer', { method: 'POST', body: JSON.stringify({ method: init.method || 'GET', path, body: init.body ? JSON.parse(init.body) : null }) });
  if (r.status >= 400) throw Object.assign(new Error(`${init.method || 'GET'} ${path} → ${r.status} (via Lab) ${r.body?.code || ''} ${r.body?.message || ''}`), { status: r.status });
  return r.body ?? null;
}

async function rest(path, init = {}, tries = 3) {
  if (Date.now() < directDownUntil && env.LAB_ADMIN_TOKEN) return viaLab(path, init);
  for (let i = 0, net = 0; i < tries; i++) {
    let res;
    try {
      res = await fetch(`${apiBase}${path}`, { ...init, headers: { Authorization: `Bot ${TOKEN}`, 'Content-Type': 'application/json', 'User-Agent': 'PortWatchLabBot (portwatch-vi.xyz, 1.0)', ...(init.headers || {}) }, signal: AbortSignal.timeout(15000) });
    } catch (e) {
      const why = e.cause?.code || e.cause?.message || e.message;
      if (++net >= API_BASES.length) {
        if (!env.LAB_ADMIN_TOKEN) throw new Error(`${init.method || 'GET'} ${path}: ${why}`);
        log('Fluxer API unreachable from here', why, '→ going through the Lab API for 5 minutes');
        directDownUntil = Date.now() + 300e3;
        return viaLab(path, init);
      }
      const next = API_BASES[(API_BASES.indexOf(apiBase) + 1) % API_BASES.length];
      log('API unreachable', apiBase, why, '→ trying', next);
      apiBase = next;
      i--;
      continue;
    }
    if (res.status === 429) { const b = await res.json().catch(() => ({})); await sleep(Math.ceil((b.retry_after || 1) * 1000) + 50); continue; }
    if (res.status === 204) return null;
    const body = await res.json().catch(() => null);
    if (!res.ok) throw Object.assign(new Error(`${init.method || 'GET'} ${path} → ${res.status} ${body?.code || ''} ${body?.message || ''}`), { status: res.status });
    return body;
  }
  throw new Error(`${path}: still rate limited`);
}
const send = (channelId, content) => rest(`/channels/${channelId}/messages`, { method: 'POST', body: JSON.stringify({ content: content.slice(0, 3900), allowed_mentions: { parse: [] } }) }).catch((e) => log('send failed', e.message));
const dmChannels = new Map();
async function dm(userId, content) {
  try {
    if (!dmChannels.has(userId)) dmChannels.set(userId, (await rest('/users/@me/channels', { method: 'POST', body: JSON.stringify({ recipient_id: userId }) })).id);
    await send(dmChannels.get(userId), content);
  } catch (e) { log('dm failed', userId, e.message); }
}
async function lab(path, init = {}) {
  const res = await fetch(`${LAB}${path}`, { ...init, headers: { 'Content-Type': 'application/json', ...(path.startsWith('/admin/') ? { Authorization: `Bearer ${env.LAB_ADMIN_TOKEN}` } : {}), ...(init.headers || {}) } });
  const body = await res.json().catch(() => ({}));
  if (!res.ok) throw new Error(body.error || `HTTP ${res.status}`);
  return body;
}

// ---------- link and file policy ----------

const FILE_HOSTS = /\b(mega\.(nz|io)|mediafire\.com|gofile\.io|pixeldrain\.com|1fichier\.com|anonfiles|bayfiles|workupload\.com|krakenfiles\.com|buzzheavier\.com|qiwi\.gg|catbox\.moe|terabox\.com|dropbox\.com|drive\.google\.com|docs\.google\.com\/uc|onedrive\.live\.com|1drv\.ms|sendspace\.com|uploadhaven\.com|rapidgator|nitroflare|filecrypt|zippyshare|wetransfer\.com|we\.tl|transfer\.sh|send\.cm|dbree|uptobox|ufile\.io|file\.io|fex\.net|disk\.yandex|cdn\.discordapp\.com\/attachments\/.*\.(exe|zip|rar|7z))/i;
const INVITES = /\b(discord\.(gg|com\/invite)|fluxer\.(gg|app\/invite)|t\.me|chat\.whatsapp\.com|guilded\.gg)\//i;
const SHORTENERS = /\b(bit\.ly|tinyurl\.com|is\.gd|cutt\.ly|rb\.gy|shorturl\.at|t\.ly|ow\.ly|rebrand\.ly|linktr\.ee|grabify|iplogger)\b/i;
const BAD_FILES = /\.(exe|msi|bat|cmd|com|scr|ps1|vbs|js|jar|dll|sys|zip|rar|7z|tar|gz|iso|img|apk|xex|xvc|torrent)$/i;
// Torrent and repack sites (owner, 2026-11-30: "ban magnets, torrents").
const TORRENTS = /\b(thepiratebay|piratebay|pirate-bay|1337x|rarbg|nyaa\.si|yts\.(mx|am|lt|rs)|torrentgalaxy|limetorrents|kickass\w*\.|katcr|fitgirl-repacks|dodi-repacks|steamunlocked|igg-games|skidrowreloaded|ovagames|cs\.rin\.ru|online-fix\.me|elamigos|gog-games|torrent\w*\.(com|org|net|to|io|cc|me))\b|\.torrent\b/i;
// Links are for Trusted Testers and up (owner, 2026-11-30: "all links except trusted testers"). Only links to
// PortWatch itself and to messages in this server stay open to everyone.
const OWN_LINKS = new RegExp(`^(https?:\\/\\/)?(www\\.)?(portwatch-vi\\.xyz\\b|fluxer\\.(app|com)\\/channels\\/${GUILD}\\/)`, 'i');
const URLS = /\b((?:https?:\/\/|www\.)[^\s<>]+|magnet:\?[^\s]+)/gi;
// Asking for builds, executables or game files (owner, 2026-11-30). Tested on real-looking requests and on
// ordinary build talk ("the exe crashes", "anyone have the build running?", "you need your own game files").
const REQUESTS = [
  /\b(send|share|upload|give|drop|dm|pm|post|leak)\w*\s+(me\s+|us\s+|it\s+)?(pls\s+|please\s+|plz\s+)?(the\s+|a\s+|ur\s+|your\s+|ya\s+)?(compiled\s+)?(exe|executable|binar(y|ies)|game\s*files?|download|dl|zip|rar|torrent|repack|iso|rpfs?|crack)\b/i,
  /\b(send|share|upload|give|drop|dm|pm|post)\w*\s+(me\s+|us\s+)?(pls\s+|please\s+|plz\s+)?(the\s+|a\s+|ur\s+|your\s+)?(download\s+)?links?\s+(to|for)\s+(the\s+)?(build|game|exe|port|files?)\b/i,
  /\b(any\s*(one|body)|some\s*(one|body)|who)\s+(got|has|have|can\s+(send|share|give))\s+(a\s+|the\s+)?(download\s+)?(link|dl|exe|executable|game\s*files?|torrent|iso|zip|rar|repack|crack)\b/i,
  /\b(download|dl)\s+links?\b/i,
  /\bwhere\b.{0,25}\b(download|dl|get|find|grab)\b.{0,25}\b(exe|executable|game\s*files?|torrent|iso|repack|crack)\b/i,
  /\bgame\s*files?\b.{0,25}\b(link|download|dl|torrent|mega|drive)\b/i,
  // Spanish and Portuguese, for #español and #português
  /\b(p[aá]sa(me|nos)?|m[aá]nda(me|nos)?|comparte|sube)\s+(el\s+|la\s+|los\s+|un\s+)?(exe|ejecutable|link|enlace|descarga|archivos?)\b/i,
  /\b(link|enlace)\s+de\s+descarga\b/i,
  /\bd[oó]nde\s+(lo\s+|la\s+)?(descargo|bajo|consigo)\b/i,
  /\b(manda|passa|envia|compartilha)\s*(a[ií]\s+)?(o\s+|a\s+)?(exe|execut[aá]vel|link|arquivos?|download)\b/i,
  /\bonde\s+(eu\s+)?(baixo|baixar|consigo|acho)\b/i,
  /\blink\s+(de|pra|para)\s+(download|baixar)\b/i,
];

// Words the owner wants gone (2026-11-30: "censor cyberleek"), caught through spaces, dots and 3-for-e.
// Removed without a warning: someone asking about it shouldn't be punished. Set warn: true to change that.
const CENSORED = [{ re: /c[\W_]*y[\W_]*b[\W_]*[e3][\W_]*r[\W_]*l[\W_]*[e3][\W_]*[e3][\W_]*k/i, warn: false }];

// Banned words staff add in the server (owner's ask, 2026-12-02): !banword removes with a warning, !censor without
// one, !unbanword takes it off. The list lives in the Lab database and is read every 2 minutes.
// Each entry is caught as a whole word through case, accents, full-width and look-alike Cyrillic or Greek letters,
// digits for letters (4→a, 3→e, 1→i, 0→o, 5→s, 7→t, 8→b, 9→g), up to 3 symbols or spaces between letters, and
// stretched letters ("fuuuck"). A * at the start or end also catches it inside a longer word ("cheat*" → "cheater").
// Chinese, Japanese and other scripts written without spaces are caught anywhere.
// The message and the word are folded the same way, so a word typed with digits or Cyrillic still matches.
const LOOKALIKE = { а: 'a', в: 'b', е: 'e', ё: 'e', к: 'k', м: 'm', н: 'h', о: 'o', р: 'p', с: 'c', т: 't', у: 'y', х: 'x', і: 'i', ј: 'j', ѕ: 's', α: 'a', β: 'b', ε: 'e', ι: 'i', κ: 'k', ν: 'v', ο: 'o', ρ: 'p', τ: 't', υ: 'u', χ: 'x', 4: 'a', 3: 'e', 1: 'i', 0: 'o', 5: 's', 7: 't', 8: 'b', 9: 'g' };
const fold = (s) => String(s ?? '').normalize('NFKD').replace(/\p{M}/gu, '').toLowerCase().replace(/[0-9Ͱ-ӿ]/g, (c) => LOOKALIKE[c] || c);
// A run of 3 or more of the same letter counts as 2, in messages and in words alike.
const squeeze = (s) => s.replace(/(.)\1{2,}/gsu, '$1$1');
const SPACED = /[\p{Script=Latin}\p{Script=Cyrillic}\p{Script=Greek}\p{N}]/u; // scripts that put spaces between words
const GAP = '[^\\p{L}\\p{N}]{0,3}';
// The word's letters in runs: a single letter matches 1 or 2 of it, a double needs 2 (so "ass" never catches "as"),
// with GAP allowed between any two. Neighbouring runs are different letters and a message never has more than 2 of
// one letter in a row, so the pattern can't backtrack its way into a slow match.
function wordPattern(entry) {
  const word = fold(entry).trim();
  const letters = squeeze([...word.replace(/^\*|\*$/g, '')].filter((c) => /[\p{L}\p{N}]/u.test(c)).join(''));
  if ([...letters].length < 2) return null;
  const body = (letters.match(/(.)\1*/gsu) || []).map((run) => (run.length > 1 ? `${run[0]}${GAP}${run[0]}+` : `${run}+`)).join(GAP); // letters need no escaping
  const before = !word.startsWith('*') && SPACED.test(letters[0]) ? '(?<![\\p{L}\\p{N}])' : '';
  const after = !word.endsWith('*') && SPACED.test([...letters].at(-1)) ? '(?![\\p{L}\\p{N}])' : '';
  return new RegExp(`${before}${body}${after}`, 'u');
}
let bannedWords = []; // { word, warn, re }
function setBanned(words) {
  if (!Array.isArray(words)) return;
  const old = new Map(bannedWords.map((w) => [w.word, w.re])); // patterns already built are kept between reloads
  bannedWords = words.map((w) => ({ word: w.word, warn: w.warn !== false, re: old.get(w.word) || wordPattern(w.word) })).filter((w) => w.re);
}
// The last list read stays in use if the Lab can't be reached.
async function loadBanned() {
  if (!env.LAB_ADMIN_TOKEN) return;
  try { setBanned((await lab('/admin/action', { method: 'POST', body: JSON.stringify({ action: 'bannedwords' }) })).words); } catch (e) { log('banned words not loaded', e.message); }
}
const bannedHit = (text) => { const t = squeeze(fold(text)); return bannedWords.find((w) => w.re.test(t)) || null; };

// Helpers answer questions all day, so they quote the very words automod looks for ("why we can't link that repo")
// and kept getting timed out (owner, 2026-12-06). They aren't staff: no staff commands. Their roles are found by name,
// at start and every 2 minutes; the last list read stays in use if Fluxer can't be reached.
const HELPER_IDS = (env.HELPER_ROLE_IDS || '').split(',').map((s) => s.trim()).filter(Boolean);
let helperRoles = new Set(HELPER_IDS);
function setHelpers(roles) {
  if (!Array.isArray(roles)) return;
  const found = roles.filter((r) => /helper/i.test(String(r.name || '').normalize('NFKC')));
  const next = new Set([...HELPER_IDS, ...found.map((r) => r.id)]);
  if ([...next].sort().join() !== [...helperRoles].sort().join()) log('helper roles:', found.map((r) => r.name).join(', ') || 'none by name');
  helperRoles = next;
}
async function loadHelpers() {
  try {
    setHelpers(await rest(`/guilds/${GUILD}/roles`));
    if (!helperRoles.size) log('no role with "helper" in its name: set HELPER_ROLE_IDS');
  } catch (e) { log('helper roles not loaded', e.message); }
}

// What's wrong with a message, or null. `warn` marks the ones that count as a warning: everything except
// a plain link from someone below Trusted Tester, which is removed with an explanation but no warning,
// since new testers can't know the rule yet. `label` names the rule in #mod-log; `appeal: false` marks the
// rules a link or file plainly breaks, where an appeal has nothing to weigh.
function verdict(msg, member) {
  const roles = new Set(member?.roles || []);
  if ([...roles].some((r) => STAFF.has(r))) return null;
  const trusted = env.TRUSTED_ROLE_ID ? roles.has(env.TRUSTED_ROLE_ID) : false;
  const helper = [...roles].some((r) => helperRoles.has(r));
  const text = msg.content || '';
  const bad = (label, reason) => ({ label, reason, warn: !helper, appeal: false });
  for (const a of msg.attachments || []) if (BAD_FILES.test(a.filename || '')) return bad('executable or archive', 'Executables, archives and torrent files can\'t be posted here.');
  // Blocked hosts are looked for anywhere in the text, so "mega.nz/…" without https:// is caught too.
  if (/magnet:\?/i.test(text)) return bad('magnet link', 'Magnet links aren\'t allowed.');
  if (TORRENTS.test(text)) return bad('torrent site', 'Torrents and repack sites aren\'t allowed.');
  if (FILE_HOSTS.test(text)) return bad('file host', 'Download and file-host links aren\'t allowed: builds are never shared here.');
  if (INVITES.test(text.replace(/fluxer\.(app|com)\/channels\/\S+/gi, ''))) return bad('invite', 'Invites to other servers aren\'t allowed.');
  if (SHORTENERS.test(text)) return bad('link shortener', 'Link shorteners aren\'t allowed: post the real link.');
  const censored = CENSORED.find((c) => c.re.test(text));
  if (censored) return { label: 'censored name', reason: 'That name isn\'t allowed in this server.', warn: censored.warn && !helper };
  const word = helper ? null : bannedHit(text);
  if (word) return { label: 'banned word', reason: 'That word isn\'t allowed in this server.', warn: word.warn, detail: `banned word \`${word.word}\`` };
  if (!helper && REQUESTS.some((re) => re.test(text))) return { label: 'request for files', reason: 'Asking for builds, executables or game files isn\'t allowed. PortWatch never shares them, and copies are a common way to spread malware: build it yourself from the original GitHub repository.', warn: true };
  const claimHere = /^!claim\b/i.test(text.trim()) && (!env.LAB_BOTCMD_CHANNEL || msg.channel_id === env.LAB_BOTCMD_CHANNEL);
  if (!trusted && !claimHere && (text.match(URLS) || []).some((l) => !OWN_LINKS.test(l))) {
    return { label: 'link below Trusted Tester', reason: 'Links unlock at Trusted Tester (test 3 builds and earn 50 points; screenshots and logs earn extra). Until then, links to PortWatch and to messages in this server are fine.', warn: false };
  }
  return null;
}

// Warnings live in the Lab database (they survive restarts); every third in 30 days mutes, for longer each time.
const MUTES = [[9, 7 * 864e5, 'a week'], [6, 864e5, '24 hours'], [3, 3600e3, 'an hour']];
const strikes = new Map(); // fallback only, if the Lab API can't be reached: userId → timestamps
async function mute(uid, ms, reason) {
  await rest(`/guilds/${GUILD}/members/${uid}`, { method: 'PATCH', body: JSON.stringify(ms
    ? { communication_disabled_until: new Date(Date.now() + ms).toISOString(), timeout_reason: String(reason || 'Muted by staff').slice(0, 500) }
    : { communication_disabled_until: null }) });
}
// Returns { count, muted (label or null), mutedMs, id }: id is the warning's row in the Lab database, so the automod
// can take back exactly this warning when a case is undone or an appeal is accepted.
async function warn(uid, reason, by = 'automod') {
  let count, id = null;
  try { ({ count, id = null } = await lab('/admin/action', { method: 'POST', body: JSON.stringify({ action: 'warn', user: uid, reason, by }) })); } catch (e) {
    log('warning not saved', e.message);
    const recent = (strikes.get(uid) || []).filter((t) => Date.now() - t < 30 * 864e5).concat(Date.now());
    strikes.set(uid, recent);
    count = recent.length;
  }
  let muted = null, mutedMs = 0;
  if (count % 3 === 0) {
    const [, ms, label] = MUTES.find(([n]) => count >= n);
    try { await mute(uid, ms, `Warning ${count}: ${reason}`); muted = label; mutedMs = ms; } catch (e) { log('mute failed', e.message); }
  }
  return { count, muted, mutedMs, id };
}
const unwarn = (id, uid) => lab('/admin/action', { method: 'POST', body: JSON.stringify({ action: 'unwarn', id, user: uid }) });
const warnText = ({ count, muted }) => (muted
  ? ` That's warning ${count} in 30 days, so you're muted for ${muted}.`
  : ` That's warning ${count} in 30 days. Every third warning mutes you: an hour, then 24 hours, then a week.`);

// ---------- developer role claims ----------
// Owner's ask, 2026-12-08: people who make a build or mod can claim the Lead Dev or Mod Dev role with a ticket
// that says which build or mod is theirs and shows evidence; staff approve or deny it. `!claim` posts the ticket as
// an embed in a staff-only channel (LAB_CLAIMS_CHANNEL, else the channel named "role-claims", else the mod log).
// The ticket message itself is the record, so the bot keeps no state: its footer says whose claim it is and for
// which role, and its title says whether it's still open. Roles come from LEAD_DEV_ROLE_ID and MOD_DEV_ROLE_ID, or
// else the server's roles named "Lead Dev" and "Mod Dev" (setup-server.ps1 creates them).
const DEV_ROLES = {
  'lead-dev': { label: 'Lead Dev', env: 'LEAD_DEV_ROLE_ID', names: ['leaddev', 'leaddeveloper'], color: 0xf5a623 },
  'mod-dev': { label: 'Mod Dev', env: 'MOD_DEV_ROLE_ID', names: ['moddev', 'moddeveloper', 'modder'], color: 0x2ecc71 },
};
const devKey = (s) => { const k = String(s || '').toLowerCase().replace(/[^a-z]/g, ''); return k.startsWith('lead') ? 'lead-dev' : k.startsWith('mod') ? 'mod-dev' : null; };
const CLAIM_OPEN = '🎫 Role claim';
const CLAIM_FOOTER = /^claim (lead-dev|mod-dev) · user (\d+)$/;
const CLAIM_USAGE = 'Usage: `!claim lead-dev <your build and evidence>` or `!claim mod-dev <your mod and evidence>`. Say which build or mod is yours and show it: a link to the GitHub repo or your profile, your commits, a screenshot of you working on it. Staff check it and give you the role. You can also DM me the command.';
const claimCooldown = new Map(); // userId → last claim time, so one person can't flood the staff channel
let cache = { roles: null, channels: null, at: 0 };
async function guildLists() {
  if (!cache.roles || Date.now() - cache.at > 300e3) {
    const [roles, channels] = await Promise.all([rest(`/guilds/${GUILD}/roles`), rest(`/guilds/${GUILD}/channels`)]);
    cache = { roles: roles || [], channels: channels || [], at: Date.now() };
  }
  return cache;
}
async function devRoleId(key) {
  const R = DEV_ROLES[key];
  if (env[R.env]) return env[R.env];
  const { roles } = await guildLists();
  // An exact name first, else any role whose name contains one (2026-12-10: Lead Dev was renamed, e.g.
  // "Verified-lead-dev", and !claim stopped finding it). LEAD_DEV_ROLE_ID / MOD_DEV_ROLE_ID always win.
  const flat = (r) => String(r.name || '').normalize('NFKC').toLowerCase().replace(/[^a-z]/g, '');
  return (roles.find((r) => R.names.includes(flat(r))) || roles.find((r) => R.names.some((n) => flat(r).includes(n))))?.id || null;
}
async function claimsChannel() {
  if (env.LAB_CLAIMS_CHANNEL) return env.LAB_CLAIMS_CHANNEL;
  const { channels } = await guildLists();
  return channels.find((c) => c.name === 'role-claims')?.id || env.LAB_MODLOG_CHANNEL || null;
}
// Tickets in the claims channel, newest first (the last 300 messages), with who and which role read off the footer.
async function tickets(channel) {
  botId ||= (await rest('/users/@me'))?.id;
  const out = [];
  let before = '';
  for (let page = 0; page < 3; page++) {
    const batch = (await rest(`/channels/${channel}/messages?limit=100${before}`)) || [];
    for (const m of batch.sort(newestFirst)) {
      const e = m.embeds?.[0];
      const hit = m.author?.id === botId && CLAIM_FOOTER.exec(e?.footer?.text || '');
      if (hit) out.push({ msg: m, embed: e, key: hit[1], uid: hit[2], open: String(e.title || '').startsWith(CLAIM_OPEN) });
    }
    if (batch.length < 100) break;
    before = `&before=${batch.at(-1).id}`;
  }
  return out;
}
// An embed as Fluxer sends it back, cut down to what can be sent again.
const cleanEmbed = (e) => Object.fromEntries(['title', 'description', 'color', 'fields', 'footer', 'image', 'timestamp', 'author'].filter((k) => e[k] != null).map((k) => [k, k === 'image' ? { url: e.image.url } : k === 'footer' ? { text: e.footer.text } : e[k]]));
const cut = (s, n) => { s = String(s || ''); return s.length > n ? `${s.slice(0, n - 1)}…` : s; };
const evidenceOf = (msg) => (msg.attachments || []).map((a) => a.url || a.proxy_url).filter(Boolean);

async function claim(msg, args, reply) {
  const key = devKey(args[0]);
  const text = args.slice(1).join(' ').trim();
  const files = evidenceOf(msg);
  if (!key || (text.length < 20 && !files.length)) return reply(CLAIM_USAGE);
  const uid = msg.author.id;
  const R = DEV_ROLES[key];
  const [channel, roleId, member] = await Promise.all([claimsChannel(), devRoleId(key), rest(`/guilds/${GUILD}/members/${uid}`).catch(() => null)]);
  if (!channel || !roleId) { log('claims: no channel or no role for', key); return reply(`Role claims aren't set up yet (staff: create the ${R.label} role and a #role-claims channel). Try again later.`); }
  if (!member) return reply(`Join the PortWatch Lab server first: the ${R.label} role is given there.`);
  if ((member.roles || []).includes(roleId)) return reply(`You already have the ${R.label} role.`);
  const open = (await tickets(channel)).find((t) => t.open && t.uid === uid && t.key === key);
  // A second !claim while one is open adds to it instead of opening another.
  if (open) {
    const e = cleanEmbed(open.embed);
    e.fields = [...(e.fields || []), { name: `More from them, ${new Date().toISOString().slice(0, 16).replace('T', ' ')} UTC`, value: cut([text, ...files].filter(Boolean).join('\n'), 1024) }].slice(-25);
    if (!e.image && files[0]) e.image = { url: files[0] };
    await rest(`/channels/${channel}/messages/${open.msg.id}`, { method: 'PATCH', body: JSON.stringify({ embeds: [e], allowed_mentions: { parse: [] } }) });
    return reply(`Added to your open ${R.label} claim. Staff will look at it soon; I'll DM you when they decide.`);
  }
  const last = claimCooldown.get(uid) || 0;
  if (Date.now() - last < 10 * 60e3) return reply('You just sent a claim: wait a few minutes before sending another.');
  claimCooldown.set(uid, Date.now());
  const name = member.nick || msg.author.global_name || msg.author.username || uid;
  await sendEmbed(channel, {
    color: R.color,
    title: `${CLAIM_OPEN}: ${R.label}`,
    description: cut(text || '(no text, see the evidence)', 3500),
    fields: [
      { name: 'Who', value: `<@${uid}> (${plain(name)}, \`${uid}\`)`, inline: true },
      { name: 'In the server since', value: member.joined_at ? new Date(member.joined_at).toISOString().slice(0, 10) : '?', inline: true },
      ...(files.length ? [{ name: 'Attached', value: cut(files.join('\n'), 1024) }] : []),
      { name: 'Decide', value: `\`!approve <@${uid}> ${key}\` · \`!deny <@${uid}> ${key} <reason>\`` },
    ],
    ...(files[0] ? { image: { url: files[0] } } : {}),
    footer: { text: `claim ${key} · user ${uid}` },
    timestamp: new Date().toISOString(),
  });
  log('claim', key, uid);
  return reply(`Thanks: your ${R.label} claim is with staff. They'll check your evidence and I'll DM you when they decide. Send \`!claim ${key} …\` again to add more.`);
}

// !approve / !deny <@user> [lead-dev|mod-dev] [note or reason]
async function decide(msg, args, reply, approve) {
  const uid = String(args[0] || '').replace(/\D/g, '');
  let key = devKey(args[1]);
  const note = args.slice(key ? 2 : 1).join(' ').trim();
  if (!uid) return reply(`Usage: \`${approve ? '!approve <@user> [lead-dev|mod-dev] [note]' : '!deny <@user> [lead-dev|mod-dev] <reason>'}\``);
  const channel = await claimsChannel();
  if (!channel) return reply('No claims channel: create #role-claims or set LAB_CLAIMS_CHANNEL.');
  const open = (await tickets(channel)).filter((t) => t.open && t.uid === uid && (!key || t.key === key));
  if (!open.length) return reply(`<@${uid}> has no open ${key ? DEV_ROLES[key].label : 'role'} claim.`);
  if (open.length > 1) return reply(`<@${uid}> has open claims for both roles: say which, \`${approve ? '!approve' : '!deny'} <@${uid}> lead-dev\` or \`mod-dev\`.`);
  const t = open[0];
  key = t.key;
  const R = DEV_ROLES[key];
  if (approve) {
    const roleId = await devRoleId(key);
    if (!roleId) return reply(`There's no ${R.label} role: create it (or set ${R.env}) and approve again.`);
    try { await rest(`/guilds/${GUILD}/members/${uid}/roles/${roleId}`, { method: 'PUT' }); } catch (e) { return reply(`Couldn't give the role: ${e.message}. The bot's role has to sit above ${R.label} and have Manage Roles.`); }
  }
  const e = cleanEmbed(t.embed);
  e.title = `${approve ? '✅ Approved' : '❌ Denied'}: ${R.label}`;
  e.color = approve ? 0x2ecc71 : 0x8a8f98;
  e.fields = [...(e.fields || []).filter((f) => f.name !== 'Decide'), { name: approve ? 'Approved by' : 'Denied by', value: cut(`<@${msg.author.id}>, ${new Date().toISOString().slice(0, 16).replace('T', ' ')} UTC${note ? `: ${note}` : ''}`, 1024) }];
  await rest(`/channels/${channel}/messages/${t.msg.id}`, { method: 'PATCH', body: JSON.stringify({ embeds: [e], allowed_mentions: { parse: [] } }) }).catch((err) => log('claim edit failed', err.message));
  await dm(uid, approve
    ? `Your **${R.label}** claim in the PortWatch Lab was approved: the role is yours.${note ? ` Note from staff: ${note}` : ''}`
    : `Your **${R.label}** claim in the PortWatch Lab wasn't approved${note ? `: ${note}` : '.'} You can send a new claim with more evidence: \`!claim ${key} …\``);
  if (env.LAB_MODLOG_CHANNEL && env.LAB_MODLOG_CHANNEL !== channel) await send(env.LAB_MODLOG_CHANNEL, `${approve ? '✅' : '❌'} <@${msg.author.id}> ${approve ? 'approved' : 'denied'} <@${uid}>'s ${R.label} claim${note ? `: ${note}` : ''}`);
  return reply(`${approve ? 'Approved' : 'Denied'}: <@${uid}>, ${R.label}. They've been told by DM.${approve && key === 'mod-dev' ? ` Link them to their mod so they can comment on its card: \`!moddev <mod id> <@${uid}>\`` : ''}`);
}

async function listClaims(reply) {
  const channel = await claimsChannel();
  if (!channel) return reply('No claims channel: create #role-claims or set LAB_CLAIMS_CHANNEL.');
  const open = (await tickets(channel)).filter((t) => t.open).reverse();
  if (!open.length) return reply('No open role claims.');
  return reply([`**Open role claims** (${open.length}, oldest first; the tickets are in <#${channel}>):`, ...open.slice(0, 20).map((t) => `• <@${t.uid}>: ${DEV_ROLES[t.key].label}, since ${String(t.embed.timestamp || '').slice(0, 10)}. \`!approve <@${t.uid}> ${t.key}\``)].join('\n'));
}

async function revokeDev(msg, args, reply) {
  const uid = String(args[0] || '').replace(/\D/g, '');
  const key = devKey(args[1]);
  if (!uid || !key) return reply('Usage: `!revoke <@user> <lead-dev|mod-dev> [reason]`');
  const R = DEV_ROLES[key];
  const roleId = await devRoleId(key);
  if (!roleId) return reply(`There's no ${R.label} role.`);
  try { await rest(`/guilds/${GUILD}/members/${uid}/roles/${roleId}`, { method: 'DELETE' }); } catch (e) { return reply(`Failed: ${e.message}`); }
  const reason = args.slice(2).join(' ');
  if (env.LAB_MODLOG_CHANNEL) await send(env.LAB_MODLOG_CHANNEL, `➖ <@${msg.author.id}> took ${R.label} from <@${uid}>${reason ? `: ${reason}` : ''}`);
  return reply(`Took ${R.label} from <@${uid}>. They aren't told.`);
}

// ---------- commands ----------

async function command(msg, member) {
  const [cmd, ...args] = msg.content.trim().split(/\s+/);
  const reply = (text) => send(msg.channel_id, text);
  const staff = (member?.roles || []).some((r) => STAFF.has(r));
  // !appeal for everyone; !automod, !undo and !case for staff.
  if (await automod.command(msg, member, cmd.toLowerCase(), args, reply, sendEmbed)) return;
  switch (cmd.toLowerCase()) {
    case '!help': return reply(HELP);
    case '!rule': case '!rules': return reply(RULE);
    case '!4k': case '!screenshot': case '!dsr': return reply(FOURK);
    case '!specs': return reply(`Add your PC here (needed for the Tester role): ${SITE}/lab/#specs`);
    case '!nominate': return reply(`Trusted Testers can nominate a build (public GitHub repo only): ${SITE}/lab/#nominate`);
    case '!claim': return claim(msg, args, reply);
    case '!report': return reply(`${RULE}\nReport here: ${SITE}/lab/#report${args[0] ? `/${encodeURIComponent(args[0].toLowerCase())}` : ''}`);
    case '!me': {
      try {
        const u = await lab(`/user/${msg.author.id}`);
        return reply(`**${u.name}**: ${u.level.name}, ${u.points} points, ${u.builds} builds tested (${u.reports} reports). Details: ${SITE}/lab/#me`);
      } catch { return reply(`No Lab profile yet. Start here: ${SITE}/lab/`); }
    }
    case '!top': case '!leaderboard': {
      try { return await sendEmbed(msg.channel_id, boardEmbed(await lab('/admin/leaderboard?limit=10'), { title: '🏆 Top 10 testers', footer: 'The full board is in #results' })); } catch (e) { return reply(`Couldn't reach the Lab (${e.message}).`); }
    }
    case '!builds': {
      try {
        const [{ builds }, community] = await Promise.all([lab('/builds'), fetch(`${SITE}/data/community.json`).then((r) => r.json()).catch(() => ({}))]);
        const open = builds.filter((b) => b.status === 'testing').slice(0, 10);
        if (!open.length) return reply('Nothing is open for testing right now.');
        return reply(['**Being tested** (trial scores, not PortWatch\'s main bar):', ...open.map((b) => {
          const c = community.builds?.[b.id];
          return `• **${b.name}** (\`${b.id}\`): ${c?.lab ? `${c.lab.score}%` : 'no score yet'}, ${c?.testers ?? b.testers} testers${c?.gta?.fps ? `, ${c.gta.fps} fps on the reference PC` : ''}`;
        }), `Report: ${SITE}/lab/#report`].join('\n'));
      } catch (e) { return reply(`Couldn't reach the Lab (${e.message}).`); }
    }
  }
  if (!staff) return;
  if (await modmail.command(msg, cmd.toLowerCase(), args, reply)) return;
  // Staff only. Each one calls the Lab API with the admin token.
  const act = (body, done) => lab('/admin/action', { method: 'POST', body: JSON.stringify(body) }).then(() => reply(done)).catch((e) => reply(`Failed: ${e.message}`));
  const user = (s) => String(s || '').replace(/\D/g, '');
  switch (cmd.toLowerCase()) {
    case '!open': return act({ action: 'build', id: args[0], name: args.slice(2).join(' ') || args[0], repo: args[1] && args[1] !== '-' ? args[1].replace(/^https?:\/\/github\.com\//, '') : null, status: 'testing' }, `Opened \`${args[0]}\` for testing.`);
    case '!hold': return act({ action: 'build', id: args[0], status: 'held' }, `\`${args[0]}\` is on hold: no new reports, scores frozen.`);
    case '!reject': return act({ action: 'build', id: args[0], status: 'rejected' }, `\`${args[0]}\` rejected.`);
    case '!retire': return act({ action: 'build', id: args[0], status: 'retired' }, `\`${args[0]}\` retired.`);
    // Mods catalogue (mods/): !mod <id> <list|hold|reject|wait> and !modcat <id> <category>.
    case '!mod': {
      const MOD_STATUS = { list: 'listed', listed: 'listed', hold: 'held', reject: 'rejected', wait: 'nominated' };
      const st = MOD_STATUS[(args[1] || '').toLowerCase()];
      if (!args[0] || !st) return reply('Usage: `!mod <id> <list|hold|reject|wait>`');
      return act({ action: 'mod', id: args[0], status: st }, `Mod \`${args[0]}\` is now ${st}.`);
    }
    // !modcat <id> <main> [extra…]: the first category is the main one (icon, colour), any more are extra shelves.
    case '!modcat': {
      if (!args[0] || !args[1]) return reply('Usage: `!modcat <id> <main category> [extra categories…]` from launchers, menus, multiplayer, hooks, graphics, fixes, other');
      const [main, ...extra] = args.slice(1).map((a) => a.toLowerCase());
      return act({ action: 'mod', id: args[0], category: main, also: extra }, `Mod \`${args[0]}\` is in ${[main, ...extra].join(' + ')}.`);
    }
    // !moddev <mod id> <@user> [remove|clear]: links a Mod Dev to their mod, so a comment box shows for them on the
    // mod's open card at /mods/ (plain text, no links); remove unlinks them, clear empties their comment.
    case '!moddev': {
      const uid = user(args[1]);
      const how = (args[2] || '').toLowerCase();
      if (!args[0] || !uid || (how && !['remove', 'clear'].includes(how))) return reply('Usage: `!moddev <mod id> <@user> [remove|clear]` (the mod id is the end of its link, portwatch-vi.xyz/mods/#id)');
      if (how) return act({ action: 'mod-dev', id: args[0], user: uid, [how]: true }, how === 'remove' ? `<@${uid}> is no longer linked to \`${args[0]}\`; their comment is gone.` : `<@${uid}>'s comment on \`${args[0]}\` is cleared.`);
      return lab('/admin/action', { method: 'POST', body: JSON.stringify({ action: 'mod-dev', id: args[0], user: uid }) })
        .then(async (r) => {
          await dm(uid, `You're now linked to **${r.name}** in the PortWatch mods catalogue. Open its card at ${SITE}/mods/#${r.id} (sign in with Fluxer) to write a comment players see with your name and avatar. Plain text only: links and files aren't allowed there, not even to your own repo.`).catch(() => {});
          return reply(`<@${uid}> is linked to **${r.name}** and was told by DM.${r.signedIn ? '' : ' They have not signed in to the Lab yet: the comment box appears once they do.'}`);
        })
        .catch((e) => reply(`Failed: ${e.message}`));
    }
    case '!untrust': return act({ action: 'untrust', user: user(args[0]) }, 'Done. Their reports now count for nothing, and they keep at most the Tester role. They aren\'t told.');
    case '!trust': return act({ action: 'trust', user: user(args[0]) }, 'Done.');
    case '!grant': return act({ action: 'grant', user: user(args[0]), level: (args[1] || '').toLowerCase() }, `Done: they keep at least ${args[1] || '?'} until \`!grant <@user> none\`. Roles follow within a couple of minutes.`);
    case '!verify': return act({ action: 'verify', report: Number(args[0]) }, `Report ${args[0]} marked as checked by staff.`);
    case '!warn': {
      const uid = user(args[0]);
      if (!uid) return reply('Usage: `!warn <@user> <reason>`');
      const reason = args.slice(1).join(' ') || 'Warned by staff';
      const w = await warn(uid, reason, msg.author.id);
      await dm(uid, `You've been warned in the PortWatch Lab: ${reason}.${warnText(w)}`);
      if (env.LAB_MODLOG_CHANNEL) await send(env.LAB_MODLOG_CHANNEL, `⚠️ <@${msg.author.id}> warned <@${uid}>: ${reason} (warning ${w.count}${w.muted ? `, muted ${w.muted}` : ''})`);
      return reply(`Warned. That's warning ${w.count} in 30 days${w.muted ? `: muted for ${w.muted}` : ''}.`);
    }
    case '!warnings': {
      const uid = user(args[0]);
      if (!uid) return reply('Usage: `!warnings <@user>`');
      try {
        const r = await lab('/admin/action', { method: 'POST', body: JSON.stringify({ action: 'warnings', user: uid }) });
        if (!r.count) return reply(`<@${uid}> has no warnings in the last ${r.days} days.`);
        return reply([`<@${uid}>: ${r.count} warning${r.count === 1 ? '' : 's'} in the last ${r.days} days`, ...r.warnings.slice(0, 10).map((x) => `• ${new Date(x.at).toISOString().slice(0, 16).replace('T', ' ')} UTC, ${x.by === 'automod' ? 'automod' : `<@${x.by}>`}: ${x.reason}`)].join('\n'));
      } catch (e) { return reply(`Failed: ${e.message}`); }
    }
    case '!labban': return act({ action: 'ban', user: user(args[0]), reason: args.slice(1).join(' ') || null, by: msg.author.id }, 'Banned from the Lab: they can\'t send anything on the site, and their reports no longer count.');
    case '!labunban': return act({ action: 'unban', user: user(args[0]) }, 'Lab ban lifted. Their reports still don\'t count until `!trust <@user>`.');
    case '!delreport': return act({ action: 'deletereport', report: Number(args[0]) }, `Report ${args[0]} removed and its points taken back.`);
    case '!approve': return decide(msg, args, reply, true);
    case '!deny': return decide(msg, args, reply, false);
    case '!claims': return listClaims(reply);
    case '!revoke': return revokeDev(msg, args, reply);
    case '!clearwarns': return act({ action: 'clearwarns', user: user(args[0]) }, 'Their warnings are cleared.');
    // Banned words. The command message is deleted so the word isn't left in the channel; the word itself goes to
    // the staff member by DM and to the mod log, never into the reply.
    case '!banword': case '!censor': case '!unbanword': {
      const c = cmd.toLowerCase();
      const word = args.join(' ').replace(/`/g, '').trim();
      if (!word) return reply(c === '!unbanword' ? 'Usage: `!unbanword <word or phrase>`' : 'Usage: `!banword <word or phrase>` removes it and warns, `!censor <word or phrase>` only removes it. Add * at the start or end to also catch it inside longer words: `!banword cheat*`.');
      if (msg.guild_id) await rest(`/channels/${msg.channel_id}/messages/${msg.id}`, { method: 'DELETE' }).catch(() => {});
      try {
        const r = await lab('/admin/action', { method: 'POST', body: JSON.stringify({ action: c === '!unbanword' ? 'unbanword' : 'banword', word, warn: c === '!banword', by: msg.author.id }) });
        setBanned(r.words);
        const what = c === '!unbanword' ? 'is no longer banned' : c === '!banword' ? 'is banned: messages with it are removed and count as a warning' : 'is censored: messages with it are removed, without a warning';
        await dm(msg.author.id, `\`${word}\` ${what}. ${r.words.length} on the list (\`!bannedwords\` for all of them).`);
        if (env.LAB_MODLOG_CHANNEL) await send(env.LAB_MODLOG_CHANNEL, `🚫 <@${msg.author.id}>: \`${word}\` ${what}.`);
        return reply(`Done (your message was removed so the word isn't left here; it's in your DMs). ${r.words.length} banned word${r.words.length === 1 ? '' : 's'} now.`);
      } catch (e) { return reply(`Failed: ${e.message}`); }
    }
    case '!bannedwords': {
      try {
        const r = await lab('/admin/action', { method: 'POST', body: JSON.stringify({ action: 'bannedwords' }) });
        setBanned(r.words);
        if (!r.words.length) return reply('No banned words yet. Add one with `!banword <word>` (warns) or `!censor <word>` (no warning).');
        const lines = [`**Banned words** (${r.words.length}; ⚠️ = also a warning):`, ...r.words.map((w) => `• \`${w.word}\`${w.warn ? ' ⚠️' : ''}`)];
        // Sent by DM in pieces under Fluxer's message size, so the list itself never sits in a channel.
        for (let i = 0, part = []; i <= lines.length; i++) {
          if (i === lines.length || [...part, lines[i]].join('\n').length > 1900) { await dm(msg.author.id, part.join('\n')); part = []; }
          if (i < lines.length) part.push(lines[i]);
        }
        return reply(`Sent you the list (${r.words.length}) by DM.`);
      } catch (e) { return reply(`Failed: ${e.message}`); }
    }
    case '!mute': {
      const uid = user(args[0]);
      const hours = Math.min(24 * 28, Math.max(0.1, Number(args[1]) || 1));
      if (!uid) return reply('Usage: `!mute <@user> [hours] [reason]`');
      try { await mute(uid, hours * 3600e3, args.slice(2).join(' ') || `Muted by staff for ${hours} h`); } catch (e) { return reply(`Failed: ${e.message}`); }
      if (env.LAB_MODLOG_CHANNEL) await send(env.LAB_MODLOG_CHANNEL, `🔇 <@${msg.author.id}> muted <@${uid}> for ${hours} h${args[2] ? `: ${args.slice(2).join(' ')}` : ''}`);
      return reply(`Muted for ${hours} h.`);
    }
    case '!unmute': {
      const uid = user(args[0]);
      if (!uid) return reply('Usage: `!unmute <@user>`');
      try { await mute(uid, null); } catch (e) { return reply(`Failed: ${e.message}`); }
      return reply('Unmuted.');
    }
    case '!staffhelp': return reply('`!open <id> <owner/repo or -> <name>` · `!hold <id>` · `!reject <id>` · `!retire <id>` · `!mod <id> <list|hold|reject|wait>` · `!moddev <mod id> <@user> [remove|clear]` · `!modcat <id> <category> [more…]` · `!untrust <@user>` · `!trust <@user>` · `!grant <@user> <tester|trusted|veteran|lead|none>` · `!verify <reportId>` · `!delreport <reportId>`\nModeration: `!labban <@user> [reason]` · `!labunban <@user>` (the Lab site; a Fluxer ban also bans there) · `!warn <@user> <reason>` · `!warnings <@user>` · `!clearwarns <@user>` · `!mute <@user> [hours] [reason]` · `!unmute <@user>`\nBanned words: `!banword <word>` (removed + a warning) · `!censor <word>` (removed, no warning) · `!unbanword <word>` · `!bannedwords` (sent by DM). Whole words only; `word*` or `*word` also catches longer words. Every third warning in 30 days mutes automatically: 1 h, then 24 h, then a week.\nDeveloper roles: `!claims` (open tickets) · `!approve <@user> [lead-dev|mod-dev] [note]` · `!deny <@user> [lead-dev|mod-dev] <reason>` · `!revoke <@user> <lead-dev|mod-dev> [reason]`\nModmail: in a ticket channel, plain messages go to the member by DM under your name · `!anon <text>` as "PortWatch staff" · `// note` stays with staff · `!close [reason]` (transcript to #modmail-log). Anywhere: `!tickets` · `!contact <@user> [message]`\nAutomod: `!automod` (what it did today and what it costs) · `!automod test <message>` (what the AI would do with it) · `!automod reload` (re-read #rules and #automod-notes now; edits there apply by themselves within seconds) · `!automod pause` / `resume` (the AI only) · `!case <id>` · `!undo <id>`, or react ↩️ on the case in #mod-log. Write extra guidance for the AI in #automod-notes, e.g. "Asking when a build will be playable is fine."');
  }
}

// A message's member (with roles) comes with the event on Discord; if Fluxer leaves it out, ask the API
// and keep the answer for five minutes, so staff are never treated as visitors.
const members = new Map();
async function memberOf(msg) {
  if (msg.member?.roles) return msg.member;
  const hit = members.get(msg.author.id);
  if (hit && Date.now() - hit.at < 300e3) return hit.m;
  const m = await rest(`/guilds/${GUILD}/members/${msg.author.id}`).catch(() => null);
  if (m) members.set(msg.author.id, { m, at: Date.now() });
  return m;
}

const hasRole = (member, set) => (member?.roles || []).some((r) => set.has(r));
const automod = createAutomod({
  env, guildId: GUILD, rest, lab, log, dm, warn, unwarn, mute, warnText,
  isStaff: (m) => hasRole(m, STAFF),
  isHelper: (m) => hasRole(m, helperRoles),
  isTrusted: (m) => Boolean(env.TRUSTED_ROLE_ID) && (m?.roles || []).includes(env.TRUSTED_ROLE_ID),
  isTester: (m) => Boolean(env.TESTER_ROLE_ID) && (m?.roles || []).includes(env.TESTER_ROLE_ID),
  member: (uid) => memberOf({ author: { id: uid } }),
  staffRoles: [...STAFF],
});
const modmail = createModmail({
  env, guildId: GUILD, rest, lab, log, upload,
  isStaff: (m) => hasRole(m, STAFF),
  member: (uid) => memberOf({ author: { id: uid } }),
  staffRoles: [...STAFF],
});

// In the server, in order: spam behaviour (it sees every message, so copies are counted even when a hard rule takes
// one), the hard rules, #evidence's screenshot check, commands, and last the AI, which reads whatever is left.
async function onMessage(msg) {
  if (!msg.author || msg.author.bot || msg.webhook_id) return;
  const inGuild = msg.guild_id === GUILD;
  const member = inGuild ? await memberOf(msg) : null;
  if (inGuild && !member) return; // couldn't tell who this is: leave the message alone
  if (inGuild && await modmail.onGuildMessage(msg, member)) return; // staff answering a ticket
  if (!msg.guild_id && !msg.content?.trim().startsWith('!')) return modmail.onDM(msg); // a DM that isn't a command
  if (inGuild) {
    automod.observe(msg, member);
    const why = verdict(msg, member);
    if (await automod.onBehaviour(msg, member, { ruleHit: Boolean(why) })) return;
    if (why) return automod.enforceRule(msg, member, why);
    if (env.LAB_EVIDENCE_CHANNEL && msg.channel_id === env.LAB_EVIDENCE_CHANNEL && !(member?.roles || []).some((r) => STAFF.has(r))) {
      const img = (msg.attachments || []).find((a) => /^image\//.test(a.content_type || '') || /\.(png|jpe?g|webp)$/i.test(a.filename || ''));
      if (!img) return automod.enforceRule(msg, member, { label: '#evidence text', reason: '#evidence is for screenshots only. Post one, then use "Copy message link" and paste it into your report.', warn: false });
      // 3840×2160 give or take 3% (windowed title bars, small crops): the same margin as evidenceSizeOk in lab-engine.js.
      const right = Math.abs(img.width - 3840) <= 115 && Math.abs(img.height - 2160) <= 64;
      await rest(`/channels/${msg.channel_id}/messages/${msg.id}/reactions/${encodeURIComponent(right ? '✅' : '❌')}/@me`, { method: 'PUT' }).catch(() => {});
      if (!right && img.width) await dm(msg.author.id, `Your screenshot is ${img.width}×${img.height}, so the game wasn't outputting 4K (that's usually your screen's size). Evidence has to show the 4K output, 3840×2160, with your fps overlay.\n\n${FOURK}`);
      if (msg.content?.trim()) automod.screen(msg, member); // a caption is still chat
      return;
    }
  }
  if (msg.content?.startsWith('!')) {
    const staff = (member?.roles || []).some((r) => STAFF.has(r));
    if (inGuild && env.LAB_BOTCMD_CHANNEL && msg.channel_id !== env.LAB_BOTCMD_CHANNEL && !staff) return; // only in #bot-commands and DMs
    return command(msg, member);
  }
  if (inGuild) automod.screen(msg, member);
}

// Edited messages get the same checks, or a clean message could be edited into a download link afterwards.
// Fluxer's MESSAGE_UPDATE carries the full message and, in a server, the member (docs.fluxer.com/gateway/events).
async function onEdit(msg) {
  if (!msg?.author || msg.author.bot || msg.webhook_id || msg.guild_id !== GUILD || typeof msg.content !== 'string') return;
  const member = await memberOf(msg);
  if (!member) return;
  automod.observe(msg, member);
  const why = verdict(msg, member);
  if (why) return automod.enforceRule(msg, member, why);
  automod.screen(msg, member, { edited: true });
}

async function onMemberAdd(m) {
  if (m.guild_id !== GUILD || m.user?.bot) return;
  await automod.onJoin(m);
  await dm(m.user.id, [
    'Welcome to the **PortWatch Lab**. Here\'s how to start testing:',
    `1. Log in with Fluxer at ${SITE}/lab/ and add your PC's specs. That gives you the **Tester** role.`,
    '2. Pick a build in #now-testing, play it, and send a report from the Lab page.',
    `3. ${RULE}`,
    'Reports earn points, a 4K screenshot or a frame-time log earns more, and levels unlock images, private channels and more. Report what your own PC did: matching other testers\' numbers earns nothing. Type `!help` in the server for commands.',
  ].join('\n'));
}

// ---------- gateway ----------

let seq = null, sessionId = null, resumeUrl = null, beat = null, acked = true, backoff = 1000;

async function connect() {
  let url = resumeUrl;
  // The gateway's address comes from the API; if the API can't be reached, the published one is used.
  if (!url) url = await rest('/gateway/bot').then((g) => g.url || GATEWAY).catch((e) => { log('gateway lookup failed', e.message, '→ using', GATEWAY); return GATEWAY; });
  const ws = new WebSocket(`${url}${url.includes('?') ? '&' : '?'}v=1&encoding=json`);
  ws.onmessage = async (ev) => {
    const p = JSON.parse(typeof ev.data === 'string' ? ev.data : Buffer.from(ev.data).toString());
    if (p.s != null) seq = p.s;
    switch (p.op) {
      case 10: {
        clearInterval(beat); acked = true;
        beat = setInterval(() => { if (!acked) { log('no heartbeat ack, reconnecting'); ws.close(4000); return; } acked = false; ws.send(JSON.stringify({ op: 1, d: seq })); }, p.d.heartbeat_interval);
        if (sessionId) ws.send(JSON.stringify({ op: 6, d: { token: TOKEN, session_id: sessionId, seq } }));
        else ws.send(JSON.stringify({ op: 2, d: { token: TOKEN, properties: { os: process.platform, browser: 'portwatch-lab', device: 'portwatch-lab' }, ignored_events: ['TYPING_START', 'PRESENCE_UPDATE', 'VOICE_STATE_UPDATE', 'MESSAGE_REACTION_REMOVE'] } }));
        return;
      }
      case 11: acked = true; return;
      case 1: ws.send(JSON.stringify({ op: 1, d: seq })); return;
      case 7: ws.close(4000); return;
      case 9: sessionId = null; resumeUrl = null; await sleep(2000); ws.close(4000); return;
      case 0: break;
      default: log('unknown op', p.op); return;
    }
    try {
      if (p.t === 'READY') { sessionId = p.d.session_id; resumeUrl = p.d.resume_gateway_url || null; backoff = 1000; botId = p.d.user?.id || botId; log('ready as', p.d.user?.username); }
      else if (p.t === 'RESUMED') { backoff = 1000; log('resumed'); }
      else if (p.t === 'MESSAGE_CREATE') {
        automod.touched(p.d?.channel_id); // a change in #rules or #automod-notes is re-read within seconds
        if (p.d?.author?.bot || p.d?.webhook_id) automod.observe(p.d, p.d.member); // bots' messages are context too
        await onMessage(p.d);
      } else if (p.t === 'MESSAGE_UPDATE') { automod.touched(p.d?.channel_id); await onEdit(p.d); }
      else if (p.t === 'MESSAGE_DELETE' || p.t === 'MESSAGE_DELETE_BULK') automod.touched(p.d?.channel_id);
      else if (p.t === 'CHANNEL_DELETE') modmail.forget(p.d?.id); // a ticket channel deleted by hand
      else if (p.t === 'MESSAGE_REACTION_ADD') await automod.onReaction(p.d); // ↩️ on a case in #mod-log undoes it
      else if (p.t === 'GUILD_MEMBER_ADD') await onMemberAdd(p.d);
      // A ban on Fluxer goes on the Lab's ban list at once, so they can't send anything on the site either
      // (the site also re-checks membership itself every 10 minutes). Lifting the Fluxer ban lifts it here.
      else if ((p.t === 'GUILD_BAN_ADD' || p.t === 'GUILD_BAN_REMOVE') && p.d?.guild_id === GUILD && p.d?.user?.id) {
        await lab('/admin/action', { method: 'POST', body: JSON.stringify({ action: p.t === 'GUILD_BAN_ADD' ? 'ban' : 'unban', user: p.d.user.id, reason: p.t === 'GUILD_BAN_ADD' ? 'Banned from the Fluxer server' : null, by: 'fluxer' }) })
          .then(() => log(p.t === 'GUILD_BAN_ADD' ? 'lab ban' : 'lab unban', p.d.user.id)).catch((e) => log('lab ban sync failed', e.message));
      }
    } catch (e) { log('handler error', p.t, e.message); }
  };
  // Each socket reconnects once, whichever comes first: it closes, it errors before opening, or it hasn't
  // opened after 30 s. On 2026-11-30 a failed handshake ("network error or non-101 status") fired an error
  // but no close, and the bot sat with no connection.
  let gone = false;
  const lost = (ev) => {
    if (gone) return;
    gone = true;
    clearInterval(beat);
    clearTimeout(openTimer);
    log('gateway closed', ev.code, ev.reason || '');
    if ([4004, 4010, 4011, 4012, 4013, 4014].includes(ev.code)) { log('fatal close code; check the token and gateway version'); process.exit(1); }
    if (ev.code === 4007 || ev.code === 4009) { sessionId = null; resumeUrl = null; }
    if (ev.code === 0) resumeUrl = null; // a resume address that won't open is no use: ask for a fresh one
    try { if (ws.readyState !== WebSocket.CLOSED) ws.close(); } catch { /* already going */ }
    reconnectLater();
  };
  const openTimer = setTimeout(() => { if (ws.readyState !== WebSocket.OPEN) lost({ code: 0, reason: 'did not open within 30 s' }); }, 30_000);
  ws.onopen = () => clearTimeout(openTimer);
  ws.onclose = lost;
  ws.onerror = (e) => {
    log('gateway error', e.message || '');
    if (ws.readyState !== WebSocket.OPEN) lost({ code: 0, reason: 'failed to open' });
  };
}

function reconnectLater() {
  log(`reconnecting in ${backoff / 1000} s`);
  setTimeout(() => connect().catch((e) => { log('reconnect failed', e.cause?.code || e.message); reconnectLater(); }), backoff);
  backoff = Math.min(backoff * 2, 60_000);
}

// ---------- leaderboard ----------
// The top testers by points, kept as the newest message in #results (owner's ask, 2026-11-30), as an embed in the
// Lab's violet: the top three side by side, ranks 4-15 as a list, the Lab's totals, and the time of the last
// change in the footer. Only the bot and the scoring run's webhook post there: when the numbers change the board
// is edited in place, and when a scoring post lands under it, it's posted again and the old one deleted.
// Checked every 15 minutes. LAB_LEADERBOARD_CHANNEL picks another channel.
const BOARD_TITLE = '🏆 Top testers';
const OLD_BOARD_TITLE = '🏆 **PortWatch Lab · Top testers**'; // the first, text-only board (d0c3224)
const BOARD_EVERY = 15 * 60e3;
const LAB_VIOLET = 0x7a5cff;
const MEDALS = ['🥇', '🥈', '🥉'];
// Display names are the testers' own: cut to 32 characters, then escape Markdown so a name can't restyle the
// board (cutting after escaping could leave a lone backslash).
const plain = (s) => String(s ?? '').replace(/\s+/g, ' ').trim().slice(0, 32).trim().replace(/[\\*_~`|<>[\]]/g, '\\$&') || '?';
const num = (n) => Number(n || 0).toLocaleString('en');
const plural = (n, one) => `${num(n)} ${one}${n === 1 ? '' : 's'}`;
// Ranked lines as embed fields of at most 1,024 characters each, named by the ranks they hold.
function rankFields(lines, first) {
  const out = [];
  let chunk = [], from = first;
  const flush = (to) => { if (chunk.length) out.push({ name: from === to ? `#${from}` : `#${from}–${to}`, value: chunk.join('\n') }); };
  lines.forEach((line, i) => {
    if (chunk.length && [...chunk, line].join('\n').length > 1024) { flush(first + i - 1); chunk = []; from = first + i; }
    chunk.push(line);
  });
  flush(first + lines.length - 1);
  return out;
}
function boardEmbed(lb, { title = BOARD_TITLE, footer = 'Your points: !me in #bot-commands · Updated', at = new Date() } = {}) {
  const testers = lb.testers || [];
  const podium = testers.slice(0, 3).map((u, i) => ({
    name: `${MEDALS[i]} ${plain(u.name)}`,
    value: [`**${plural(u.points, 'point')}**`, u.level, `${plural(u.builds, 'build')} · ${plural(u.reports, 'report')}`, u.evidence ? `${num(u.evidence)} with evidence` : ''].filter(Boolean).join('\n'),
    inline: true,
  }));
  const ranks = rankFields(testers.slice(3).map((u, i) => `\`${String(i + 4).padStart(2, ' ')}\` **${plain(u.name)}** · **${num(u.points)}** pts · ${u.level} · ${plural(u.builds, 'build')}`), 4);
  return {
    color: LAB_VIOLET,
    author: { name: 'PortWatch Lab', url: `${SITE}/lab/`, icon_url: `${SITE}/assets/img/lab-icon.png` },
    title,
    url: `${SITE}/lab/`,
    description: 'Points for every report, more with a 4K screenshot or a frame-time log. Builds that still need testers pay the most.',
    fields: [
      ...(testers.length ? podium : [{ name: 'No one yet', value: 'Test a build and take first place.' }]),
      ...ranks,
      { name: 'Testers', value: num(lb.totals?.testers), inline: true },
      { name: 'Reports', value: num(lb.totals?.reports), inline: true },
      { name: 'Climb the board', value: `[Report a test](${SITE}/lab/#report)`, inline: true },
    ],
    footer: { text: footer },
    timestamp: at.toISOString(),
  };
}
// A message with one text file (modmail transcripts), Discord-style multipart. Direct only: the Lab route takes JSON.
async function upload(channelId, content, filename, text) {
  const fd = new FormData();
  fd.append('payload_json', JSON.stringify({ content, allowed_mentions: { parse: [] }, attachments: [{ id: 0, filename }] }));
  fd.append('files[0]', new Blob([text], { type: 'text/plain' }), filename);
  const res = await fetch(`${apiBase}/channels/${channelId}/messages`, { method: 'POST', headers: { Authorization: `Bot ${TOKEN}`, 'User-Agent': 'PortWatchLabBot (portwatch-vi.xyz, 1.0)' }, body: fd, signal: AbortSignal.timeout(30000) });
  if (!res.ok) throw new Error(`upload → ${res.status} ${(await res.text().catch(() => '')).slice(0, 200)}`);
}
const sendEmbed = (channelId, embed) => rest(`/channels/${channelId}/messages`, { method: 'POST', body: JSON.stringify({ embeds: [embed], allowed_mentions: { parse: [] } }) });
const newestFirst = (a, b) => (BigInt(b.id) > BigInt(a.id) ? 1 : -1);
let boardChannel = env.LAB_LEADERBOARD_CHANNEL || null;
let botId = null;
let boardBusy = false;
let boardKey = null; // the numbers last shown, so the board (and its "Updated" time) changes only when they do
async function refreshBoard() {
  if (!env.LAB_ADMIN_TOKEN || boardBusy) return;
  boardBusy = true;
  try {
    botId ||= (await rest('/users/@me'))?.id;
    if (!boardChannel) {
      boardChannel = ((await rest(`/guilds/${GUILD}/channels`)) || []).find((c) => c.name === 'results')?.id || null;
      if (!boardChannel) { log('leaderboard: no #results channel; set LAB_LEADERBOARD_CHANNEL'); return; }
    }
    const lb = await lab('/admin/leaderboard?limit=15');
    const key = JSON.stringify([lb.testers, lb.totals]);
    const recent = ((await rest(`/channels/${boardChannel}/messages?limit=50`)) || []).sort(newestFirst);
    const isBoard = (m) => m.author?.id === botId && (m.embeds?.[0]?.title === BOARD_TITLE || String(m.content || '').startsWith(OLD_BOARD_TITLE));
    const mine = recent.filter(isBoard);
    const top = mine[0];
    if (top && recent[0]?.id === top.id && top.embeds?.length) {
      if (key !== boardKey) await rest(`/channels/${boardChannel}/messages/${top.id}`, { method: 'PATCH', body: JSON.stringify({ embeds: [boardEmbed(lb)], allowed_mentions: { parse: [] } }) });
      for (const m of mine.slice(1)) await rest(`/channels/${boardChannel}/messages/${m.id}`, { method: 'DELETE' }).catch(() => {});
    } else {
      await sendEmbed(boardChannel, boardEmbed(lb));
      for (const m of mine) await rest(`/channels/${boardChannel}/messages/${m.id}`, { method: 'DELETE' }).catch(() => {});
      log('leaderboard posted');
    }
    boardKey = key;
  } catch (e) { log('leaderboard failed', e.message); } finally { boardBusy = false; }
}
setTimeout(refreshBoard, 20_000);
setInterval(refreshBoard, BOARD_EVERY);

// Role changes queued by the Lab API (levels → roles), sent a few at a time.
setInterval(() => { if (env.LAB_ADMIN_TOKEN) lab('/admin/roles', { method: 'POST', body: '{}' }).then((r) => r.done && log('roles synced', r.done)).catch((e) => log('role sync failed', e.message)); }, 120_000);

// Banned words, at start and every 2 minutes (changes staff make through this bot apply at once).
loadBanned();
setInterval(loadBanned, 120_000);

// Helper roles, the same way.
loadHelpers();
setInterval(loadHelpers, 120_000);

// A failed start retries with backoff instead of quitting: the host only restarts a crashed bot 10 times.
connect().catch((e) => { log('could not connect', e.cause?.code || e.message); reconnectLater(); });

// For tests.
export { verdict, wordPattern, setBanned, setHelpers, claim, decide, listClaims };
