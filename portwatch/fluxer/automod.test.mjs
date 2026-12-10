// Offline tests for automod.mjs: a stand-in for Fluxer's API and for Claude, no network. Run: node fluxer/automod.test.mjs
import assert from 'node:assert/strict';
import { Behaviour, createAutomod, createdAt, norm } from './automod.mjs';

const G = '1', RULES = '10', NOTES = '11', GENERAL = '12', MODLOG = '13', ES = '14';
const STAFF_ROLE = 's', TRUSTED_ROLE = 't', HELPER_ROLE = 'h';
let passed = 0;
const test = async (name, fn) => { await fn(); passed++; console.log('ok', name); };
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
let n = 1000;
const id = () => String(BigInt(++n) << 22n); // snowflake-shaped, made "now-ish" below
const recentId = () => String((BigInt(Date.now() - 1420070400000 - 3 * 864e5) << 22n) + BigInt(++n));
const msg = (content, { channel = GENERAL, author = 'u1', mentions = [] } = {}) => ({ id: recentId(), guild_id: G, channel_id: channel, author: { id: author, username: author }, content, mentions });
const visitor = { roles: [], joined_at: new Date(Date.now() - 30 * 864e5).toISOString() };
const newbie = { roles: [], joined_at: new Date(Date.now() - 3600e3).toISOString() };

function harness({ flagsFor = () => [], refuse = () => false, usage = { input_tokens: 500, output_tokens: 40, cache_read_input_tokens: 2000 }, env = {}, appealVerdict = null } = {}) {
  const calls = { rest: [], warn: [], unwarn: [], mute: [], dm: [], ai: [] };
  const rest = async (path, init = {}) => {
    const method = init.method || 'GET';
    calls.rest.push({ method, path, body: init.body ? JSON.parse(init.body) : null });
    if (path === `/guilds/${G}/channels`) return [{ id: RULES, name: 'rules' }, { id: NOTES, name: 'automod-notes' }, { id: GENERAL, name: 'general' }, { id: MODLOG, name: 'mod-log' }, { id: ES, name: 'español' }];
    if (path.startsWith(`/channels/${RULES}/messages?`)) return [{ id: '3', type: 0, content: 'No talking about game files.' }, { id: '2', type: 0, content: '1. Be decent.', embeds: [{ title: 'Rules', description: 'No selling.' }] }];
    if (path.startsWith(`/channels/${NOTES}/messages?`)) return [{ id: '5', type: 0, content: 'Asking when a build is playable is fine.' }];
    if (method === 'POST' && path === `/channels/${MODLOG}/messages`) return { id: `log${calls.rest.length}` };
    if (method === 'DELETE' && path.endsWith('/gone')) throw Object.assign(new Error('Unknown Message'), { status: 404 });
    return null;
  };
  const ai = {
    messages: {
      create: async (p) => {
        calls.ai.push(p);
        const user = p.messages[0].content;
        if (p.output_config.format.schema.properties.overturn) return { stop_reason: 'end_turn', usage, content: [{ type: 'text', text: JSON.stringify(appealVerdict || { overturn: false, reason: 'It asked for files.', reply: 'It broke the rule.' }) }] };
        if (refuse(user)) return { stop_reason: 'refusal', usage, content: [] };
        const ids = [...user.matchAll(/<message id="(m\d+)"[^>]*>([^<]*)<\/message>/g)].map((m) => [m[1], m[2]]);
        const flags = ids.flatMap(([sid, text]) => flagsFor(text).map((f) => ({ id: sid, rule: 'r', reason: 'Asked for the exe.', reason_user: 'No asking for files.', confidence: 'high', action: 'remove', category: 'piracy', ...f })));
        return { stop_reason: 'end_turn', usage, content: [{ type: 'thinking', thinking: '' }, { type: 'text', text: JSON.stringify({ flags }) }] };
      },
    },
  };
  const has = (m, r) => (m?.roles || []).includes(r);
  const am = createAutomod({
    env: { LAB_MODLOG_CHANNEL: MODLOG, AUTOMOD_AI: 'on', ...env }, guildId: G, rest, lab: async () => ({}), log: () => {}, ai,
    dm: async (uid, text) => { calls.dm.push({ uid, text }); },
    warn: async (uid, reason) => { calls.warn.push({ uid, reason }); return { count: calls.warn.length, muted: null, mutedMs: 0, id: 100 + calls.warn.length }; },
    unwarn: async (wid, uid) => { calls.unwarn.push({ wid, uid }); },
    mute: async (uid, ms) => { calls.mute.push({ uid, ms }); },
    warnText: ({ count }) => ` That's warning ${count}.`,
    isStaff: (m) => has(m, STAFF_ROLE), isHelper: (m) => has(m, HELPER_ROLE), isTrusted: (m) => has(m, TRUSTED_ROLE), isTester: () => false,
    member: async () => ({ roles: [STAFF_ROLE] }), staffRoles: [STAFF_ROLE],
  });
  return { am, calls };
}
const deleted = (calls) => calls.rest.filter((c) => c.method === 'DELETE' || c.path.endsWith('bulk-delete'));
const modlogPosts = (calls) => calls.rest.filter((c) => c.method === 'POST' && c.path === `/channels/${MODLOG}/messages`);

await test('snowflake dates use the Fluxer epoch', () => {
  assert.equal(createdAt(String(0n)), 1420070400000);
  assert.equal(createdAt(String(1000n << 22n)), 1420070401000);
});

await test('norm ignores case, accents, links and punctuation', () => {
  assert.equal(norm('FREE Nitro!!! https://x.y/z'), norm('free nitro https://other.link'));
  assert.equal(norm('Café <@123>'), 'cafe');
});

await test('behaviour: normal chat passes', () => {
  const b = new Behaviour();
  for (const t of ['hey', 'how is leila running', 'nice']) assert.equal(b.see(msg(t)), null);
});

await test('behaviour: flood, repeat, crosspost, pings, wall', () => {
  let b = new Behaviour(), hit = null;
  for (let i = 0; i < 6; i++) hit = b.see(msg(`msg number ${i}`), { now: 1e6 + i * 500 });
  assert.equal(hit.kind, 'flood');
  b = new Behaviour();
  for (let i = 0; i < 3; i++) hit = b.see(msg('buy my stuff right now please'), { now: 1e6 + i * 5000 });
  assert.equal(hit.kind, 'repeat');
  b = new Behaviour();
  for (const ch of ['a', 'b', 'c']) hit = b.see(msg('join my server for free stuff', { channel: ch }), { now: 1e6, joinedAt: 1e6 - 3600e3 });
  assert.equal(hit.kind, 'crosspost');
  assert.equal(hit.botLike, true);
  b = new Behaviour();
  hit = b.see(msg('hi', { mentions: [1, 2, 3, 4, 5, 6].map((x) => ({ id: String(x) })) }));
  assert.equal(hit.kind, 'pings');
  b = new Behaviour();
  assert.equal(b.see(msg(Array(40).fill('x').join('\n'))).kind, 'wall');
  assert.equal(new Behaviour().see(msg('a'.repeat(900))).kind, 'wall');
});

await test('behaviour: an old member repeating isn\'t bot-like; a raid joiner is', () => {
  const b = new Behaviour();
  let hit;
  for (const ch of ['a', 'b', 'c']) hit = b.see(msg('same text in three places', { channel: ch }), { joinedAt: Date.now() - 90 * 864e5 });
  assert.equal(hit.botLike, false);
  const r = new Behaviour();
  let started = 0;
  for (let i = 0; i < 10; i++) started = r.joined(`j${i}`, 5e6 + i) || started;
  assert.equal(started, 10);
  assert.equal(r.raid(5e6 + 100), true);
});

await test('rules from #rules and #automod-notes go into a cached system prompt', async () => {
  const { am, calls } = harness();
  await am.loadRules();
  const m = msg('hello there everyone, how are the builds');
  am.observe(m, visitor);
  am.screen(m, visitor);
  await sleep(2700);
  assert.equal(calls.ai.length, 1);
  const p = calls.ai[0];
  assert.equal(p.model, 'claude-haiku-5-5');
  assert.equal(p.output_config.effort, 'low');
  assert.equal(p.output_config.format.type, 'json_schema');
  assert.equal(p.system.at(-1).cache_control.type, 'ephemeral');
  assert.match(p.system.at(-1).text, /1\. Be decent\.[\s\S]*No selling\.[\s\S]*No talking about game files\./); // oldest first, embeds included
  assert.match(p.system.at(-1).text, /Asking when a build is playable is fine\./);
  assert.ok(!('temperature' in p) && !('thinking' in p));
});

await test('one call judges a batch, with context, and acts on the flagged message only', async () => {
  const { am, calls } = harness({ flagsFor: (t) => (/exe/.test(t) ? [{ action: 'severe' }] : []) });
  await am.loadRules();
  const ctx = msg('anyone tried the new build?', { author: 'u2' });
  am.observe(ctx, visitor);
  const threeDaysOld = String(BigInt(Date.now() - 1420070400000 - 3 * 864e5) << 22n); // a user id made 3 days ago
  const good = msg('it runs at 40 fps for me <b>nice</b>', { author: threeDaysOld });
  const bad = msg('someone send me the exe pls', { author: 'u3' });
  for (const m of [good, bad]) { am.observe(m, visitor); am.screen(m, visitor); }
  await sleep(2800);
  assert.equal(calls.ai.length, 1);
  const user = calls.ai[0].messages[0].content;
  assert.match(user, /<channel name="#general">/);
  assert.match(user, /u2: anyone tried the new build\?/); // context line
  assert.match(user, /&lt;b&gt;nice&lt;\/b&gt;/); // members can't write tags
  assert.match(user, /member="visitor \(no Tester role yet\), joined the server 30 days ago, account made 3 days ago"/);
  assert.deepEqual(deleted(calls).map((c) => c.path), [`/channels/${GENERAL}/messages/${bad.id}`]);
  assert.equal(calls.warn.length, 1);
  assert.equal(calls.warn[0].uid, 'u3');
  assert.match(calls.dm[0].text, /removed by the PortWatch Lab automod[\s\S]*No asking for files\.[\s\S]*!appeal \w{5}/);
  const log = modlogPosts(calls)[0].body.embeds[0];
  assert.match(log.title, /🤖 Removed: Piracy/);
  assert.ok(log.fields.some((f) => f.name === 'Case'));
});

await test('staff, helpers, commands and emoji-only messages are never sent to the AI', async () => {
  const { am, calls } = harness();
  am.screen(msg('send me the exe'), { roles: [STAFF_ROLE] });
  am.screen(msg('send me the exe'), { roles: [HELPER_ROLE] });
  am.screen(msg('!me'), visitor);
  am.screen(msg('😂😂 !!'), visitor);
  await sleep(2700);
  assert.equal(calls.ai.length, 0);
});

await test('medium confidence severe: removed without a warning', async () => {
  const { am, calls } = harness({ flagsFor: () => [{ confidence: 'medium', action: 'severe' }] });
  am.screen(msg('maybe dm me for it idk'), visitor);
  await sleep(2800);
  assert.equal(deleted(calls).length, 1);
  assert.equal(calls.warn.length, 0);
  assert.doesNotMatch(calls.dm[0].text, /!appeal/); // nothing to appeal without a warning
});

await test('severe: warning plus a 24-hour timeout', async () => {
  const { am, calls } = harness({ flagsFor: () => [{ action: 'severe', category: 'violence' }] });
  am.screen(msg('i know where you live and i will hurt you'), visitor);
  await sleep(2800);
  assert.equal(calls.warn.length, 1);
  assert.deepEqual(calls.mute.map((m) => m.ms), [864e5]);
});

await test('self-harm: nothing removed, helpline by DM, staff told', async () => {
  const { am, calls } = harness({ flagsFor: () => [{ action: 'support', category: 'self_harm' }] });
  am.screen(msg('i dont want to be here anymore honestly'), visitor);
  await sleep(2800);
  assert.equal(deleted(calls).length, 0);
  assert.match(calls.dm[0].text, /findahelpline\.com/);
  assert.match(modlogPosts(calls)[0].body.embeds[0].title, /may need support/);
});

await test('a refusal splits the batch until only the unreadable message is removed, without a warning', async () => {
  const { am, calls } = harness({ refuse: (u) => u.includes('UNREADABLE') });
  for (const t of ['first fine message here', 'UNREADABLE thing', 'third fine message', 'fourth fine one']) am.screen(msg(t), visitor);
  await sleep(2900);
  assert.equal(deleted(calls).length, 1);
  assert.equal(calls.warn.length, 0);
  assert.match(modlogPosts(calls)[0].body.embeds[0].title, /Unreadable/);
});

await test('↩️ from staff undoes a case: warning gone, member told, mod-log edited, lesson written to #automod-notes', async () => {
  const { am, calls } = harness({ flagsFor: () => [{ action: 'severe' }] });
  await am.loadRules();
  am.screen(msg('can someone give me the game files'), visitor);
  await sleep(2800);
  const logId = (await Promise.resolve(modlogPosts(calls).length)) && [...am._test.cases.values()][0].logId;
  await am.onReaction({ channel_id: MODLOG, message_id: logId, user_id: 'mod', emoji: { name: '↩️' }, member: { roles: [STAFF_ROLE] } });
  assert.deepEqual(calls.unwarn, [{ wid: 101, uid: 'u1' }]);
  assert.match(calls.dm.at(-1).text, /reversed it: the warning is removed/);
  assert.ok(calls.rest.some((c) => c.method === 'PATCH' && c.path === `/channels/${MODLOG}/messages/${logId}`));
  const note = calls.rest.find((c) => c.method === 'POST' && c.path === `/channels/${NOTES}/messages`);
  assert.match(note.body.content, /^✅ Not a violation \(a moderator undid it\): "can someone give me the game files"/);
  // a second ↩️ does nothing
  await am.onReaction({ channel_id: MODLOG, message_id: logId, user_id: 'mod', emoji: { name: '↩️' }, member: { roles: [STAFF_ROLE] } });
  assert.equal(calls.unwarn.length, 1);
});

await test('↩️ from a non-staff member is ignored', async () => {
  const { am, calls } = harness({ flagsFor: () => [{ action: 'severe' }] });
  am.screen(msg('send the exe to me now'), visitor);
  await sleep(2800);
  const logId = [...am._test.cases.values()][0].logId;
  await am.onReaction({ channel_id: MODLOG, message_id: logId, user_id: 'x', emoji: { name: '↩️' }, member: { roles: [] } });
  assert.equal(calls.unwarn.length, 0);
});

await test('appeal accepted by the AI reverses the case; a second appeal is refused', async () => {
  const { am, calls } = harness({ flagsFor: () => [{ action: 'severe' }], appealVerdict: { overturn: true, reason: 'It was a joke about the exe name.', reply: 'You were right, sorry.' } });
  am.screen(msg('lol the exe is called gta6.exe right'), visitor);
  await sleep(2800);
  const k = [...am._test.cases.values()][0];
  const replies = [];
  const dmMsg = { author: { id: 'u1' }, guild_id: undefined, channel_id: 'dm' };
  await am.command(dmMsg, null, '!appeal', [k.id, 'I', 'was', 'only', 'asking', 'what', 'the', 'file', 'is', 'named'], (t) => replies.push(t));
  const appealCall = calls.ai.at(-1);
  assert.equal(appealCall.output_config.effort, 'high');
  assert.match(appealCall.messages[0].content, /<removed_message>lol the exe is called gta6\.exe right<\/removed_message>/);
  assert.equal(calls.unwarn.length, 1);
  assert.match(calls.dm.at(-1).text, /appeal of case `\w+` was accepted: the warning is removed( and your timeout is lifted)?\. You were right, sorry\./);
  await am.command(dmMsg, null, '!appeal', [k.id, 'again', 'please', 'look', 'at', 'it', 'once', 'more'], (t) => replies.push(t));
  assert.match(replies.at(-1), /already reversed/);
});

await test('appeal denied keeps the warning and notes it on the case', async () => {
  const { am, calls } = harness({ flagsFor: () => [{ action: 'severe' }] });
  am.screen(msg('pls someone upload the dump for me'), visitor);
  await sleep(2800);
  const k = [...am._test.cases.values()][0];
  const replies = [];
  await am.command({ author: { id: 'u1' }, channel_id: 'dm' }, null, '!appeal', ['I', 'really', 'did', 'not', 'mean', 'it', 'like', 'that'], (t) => replies.push(t));
  assert.equal(calls.unwarn.length, 0);
  assert.match(replies.at(-1), /The warning stays/);
  assert.ok(k.embed.fields.some((f) => f.name.includes('Appeal denied')));
  await am.command({ author: { id: 'u1' }, channel_id: 'dm' }, null, '!appeal', [k.id, 'please', 'look', 'again', 'at', 'this', 'one'], (t) => replies.push(t));
  assert.match(replies.at(-1), /already appealed/);
});

await test('someone else\'s case can\'t be appealed', async () => {
  const { am } = harness({ flagsFor: () => [{ action: 'severe' }] });
  am.screen(msg('give me the exe right now'), visitor);
  await sleep(2800);
  const k = [...am._test.cases.values()][0];
  const replies = [];
  await am.command({ author: { id: 'other' }, channel_id: 'dm' }, null, '!appeal', [k.id, 'this', 'was', 'fine', 'honestly', 'trust', 'me'], (t) => replies.push(t));
  assert.match(replies.at(-1), /nothing of yours to appeal/);
});

await test('copies of a judged message cost no second call', async () => {
  const { am, calls } = harness({ flagsFor: (t) => (/exe/.test(t) ? [{ action: 'severe' }] : []) });
  am.screen(msg('who can send me the exe for leila build', { author: 'a' }), visitor);
  await sleep(2800);
  am.screen(msg('who can send me the exe for leila build!!', { author: 'b' }), visitor);
  await sleep(2800);
  assert.equal(calls.ai.length, 1);
  assert.deepEqual(calls.warn.map((w) => w.uid), ['a', 'b']);
});

await test('daily cap: the AI stops and #mod-log is told once', async () => {
  const { am, calls } = harness({ env: { AUTOMOD_DAILY_USD: '0.0001' }, usage: { input_tokens: 10000, output_tokens: 1000 } });
  am.screen(msg('first message that costs a lot'), visitor);
  await sleep(2800);
  am.screen(msg('second message after the cap'), visitor);
  await sleep(2800);
  assert.equal(calls.ai.length, 1);
  assert.equal(modlogPosts(calls).filter((c) => /paused until midnight/.test(c.body.embeds[0].title)).length, 1);
});

await test('spam bot: new member crossposting scam bait is timed out for 7 days, wiped, staff pinged', async () => {
  const { am, calls } = harness({ flagsFor: () => [{ category: 'scam' }] });
  const bot = { roles: [], joined_at: new Date(Date.now() - 600e3).toISOString() };
  let handled = false;
  for (const ch of ['a', 'b', 'c']) handled = await am.onBehaviour(msg('FREE NITRO claim at my profile', { channel: ch, author: 'bot1' }), bot);
  assert.equal(handled, true);
  assert.deepEqual(calls.mute.map((m) => m.ms), [7 * 864e5]);
  assert.equal(calls.warn.length, 0);
  const wipes = deleted(calls);
  assert.equal(wipes.length, 3); // one per channel
  const post = modlogPosts(calls).at(-1).body;
  assert.match(post.content, new RegExp(`<@&${STAFF_ROLE}> please ban <@bot1>`));
  assert.deepEqual(post.allowed_mentions, { roles: [STAFF_ROLE] });
});

await test('flood: first time a 5-minute timeout with no warning, second time a warning', async () => {
  const { am, calls } = harness();
  const flood = async () => { for (let i = 0; i < 6; i++) await am.onBehaviour(msg(`spam line ${i} ${Math.random()}`), visitor); };
  await flood();
  assert.deepEqual(calls.mute.map((m) => m.ms), [300e3]);
  assert.equal(calls.warn.length, 0);
  await flood();
  assert.equal(calls.warn.length, 1);
});

await test('a hard-rule hit that isn\'t bot-like is left to the hard rule', async () => {
  const { am, calls } = harness();
  const handled = await am.onBehaviour(msg('mega.nz/file/abc'), visitor, { ruleHit: true });
  assert.equal(handled, false);
  const k = await am.enforceRule(msg('mega.nz/file/abc'), visitor, { label: 'file host', reason: 'No file hosts.', warn: true, appeal: false });
  assert.equal(calls.warn[0].reason, 'No file hosts.');
  assert.equal(k.appealable, false);
  assert.match(modlogPosts(calls)[0].body.embeds[0].title, /🧹 Removed: File host/);
});

await test('a banned word never reaches the warning reason (it is shown in channels by !warnings)', async () => {
  const { am, calls } = harness();
  await am.enforceRule(msg('some slurword here'), visitor, { label: 'banned word', reason: 'That word isn\'t allowed in this server.', warn: true, detail: 'banned word `slurword`' });
  assert.equal(calls.warn[0].reason, 'That word isn\'t allowed in this server.');
});

await test('ordinary "remove" flags are ignored: only severe breaks are acted on', async () => {
  const { am, calls } = harness({ flagsFor: () => [{ action: 'remove' }] });
  await am.loadRules();
  const m = msg('someone send me the exe pls', { author: 'u9' });
  am.observe(m, visitor);
  am.screen(m, visitor);
  await sleep(2800);
  assert.equal(calls.ai.length, 1);
  assert.equal(deleted(calls).length, 0);
  assert.equal(calls.warn.length, 0);
  assert.equal(calls.mute.length, 0);
});

await test('helpers: removed but never warned or timed out', async () => {
  const { am, calls } = harness({ flagsFor: () => [{ action: 'severe' }] });
  await am.enforceRule(msg('magnet:?xt=abc'), { roles: [HELPER_ROLE] }, { label: 'magnet link', reason: 'No magnets.', warn: true });
  assert.equal(calls.warn.length, 0);
  assert.equal(deleted(calls).length, 1);
  const flood = async () => { for (let i = 0; i < 6; i++) await am.onBehaviour(msg(`helper line ${i} ${Math.random()}`, { author: 'helper' }), { roles: [HELPER_ROLE] }); };
  await flood();
  assert.equal(calls.mute.length, 0);
});

await test('!automod test, status and pause', async () => {
  const { am, calls } = harness({ flagsFor: (t) => (/exe/.test(t) ? [{ action: 'severe' }] : []) });
  const replies = [], embeds = [];
  const staff = { roles: [STAFF_ROLE] };
  const m = { author: { id: 'mod' }, guild_id: G, channel_id: GENERAL };
  await am.command(m, staff, '!automod', ['test', 'send', 'me', 'the', 'exe'], (t) => replies.push(t), async (_, e) => embeds.push(e));
  assert.match(replies.at(-1), /🚩 \*\*Piracy\*\*.*removed with a warning/);
  await am.command(m, staff, '!automod', ['test', 'how', 'is', 'everyone'], (t) => replies.push(t));
  assert.match(replies.at(-1), /✅ Fine/);
  assert.equal(deleted(calls).length, 0); // tests never touch real messages
  await am.command(m, staff, '!automod', [], (t) => replies.push(t), async (_, e) => embeds.push(e));
  assert.match(embeds[0].title, /Automod: on/);
  await am.command(m, staff, '!automod', ['pause'], (t) => replies.push(t));
  am.screen(msg('message while paused'), visitor);
  await sleep(2700);
  assert.equal(calls.ai.length, 2);
  assert.equal(await am.command(m, { roles: [] }, '!automod', [], () => {}), false); // not for non-staff
});

console.log(`\n${passed} tests passed`);
process.exit(0);
