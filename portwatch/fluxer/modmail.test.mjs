// Offline tests for modmail.mjs: a stand-in for Fluxer's API, no network. Run: node fluxer/modmail.test.mjs
import assert from 'node:assert/strict';
import { createModmail } from './modmail.mjs';

const G = '1', STAFF_ROLE = 's', BOT = '99';
let passed = 0;
const test = async (name, fn) => { await fn(); passed++; console.log('ok', name); };

function harness({ channels = [], dmFails = false, uploadFails = false } = {}) {
  let n = 500;
  const id = () => String(++n);
  const state = { channels: channels.map((c) => ({ ...c })), messages: new Map(), dms: [], reactions: [], uploads: [], deleted: [] };
  const msgsOf = (ch) => state.messages.get(ch) || state.messages.set(ch, []).get(ch);
  const rest = async (path, init = {}) => {
    const method = init.method || 'GET';
    const body = init.body ? JSON.parse(init.body) : null;
    if (path === '/users/@me') return { id: BOT };
    if (path === `/guilds/${G}/channels` && method === 'GET') return state.channels;
    if (path === `/guilds/${G}/channels` && method === 'POST') { const c = { id: id(), ...body }; state.channels.push(c); return c; }
    if (path === '/users/@me/channels') { if (dmFails) throw Object.assign(new Error('Cannot send messages to this user'), { status: 403 }); return { id: `dm-${body.recipient_id}` }; }
    let m;
    if ((m = /^\/users\/(\d+)$/.exec(path))) return { id: m[1], username: `user${m[1]}` };
    if ((m = /^\/channels\/([^/]+)\/messages\/([^/]+)\/reactions\/([^/]+)\/@me$/.exec(path))) { state.reactions.push([m[1], m[2], decodeURIComponent(m[3])]); return null; }
    if ((m = /^\/channels\/([^/]+)\/messages(\?.*)?$/.exec(path))) {
      if (method === 'POST') {
        if (m[1].startsWith('dm-')) { state.dms.push({ to: m[1].slice(3), content: body.content }); return { id: id() }; }
        if (!state.channels.some((c) => c.id === m[1])) throw Object.assign(new Error('Unknown Channel'), { status: 404 });
        const msg = { id: id(), author: { id: BOT, bot: true }, timestamp: new Date().toISOString(), ...body };
        msgsOf(m[1]).push(msg);
        return msg;
      }
      return [...msgsOf(m[1])].reverse();
    }
    if ((m = /^\/channels\/([^/]+)$/.exec(path))) {
      const c = state.channels.find((x) => x.id === m[1]);
      if (method === 'DELETE') { state.deleted.push(m[1]); state.channels = state.channels.filter((x) => x.id !== m[1]); return null; }
      return c;
    }
    throw new Error(`unexpected ${method} ${path}`);
  };
  const mm = createModmail({
    env: {}, guildId: G, rest, log: () => {},
    lab: async () => ({ count: 1, days: 30 }),
    isStaff: (mem) => (mem?.roles || []).includes(STAFF_ROLE),
    member: async () => ({ roles: [], joined_at: '2026-11-29T00:00:00Z' }),
    upload: async (ch, content, file, text) => { if (uploadFails) throw new Error('nope'); state.uploads.push({ ch, content, file, text }); },
    staffRoles: [STAFF_ROLE],
  });
  // Staff messages land in the channel too, as Fluxer would store them.
  const staffSays = async (ch, content, author = { id: '7', username: 'mod7' }) => {
    const msg = { id: id(), channel_id: ch, guild_id: G, author, content, timestamp: new Date().toISOString() };
    msgsOf(ch).push(msg);
    return { handled: await mm.onGuildMessage(msg, { roles: [STAFF_ROLE], nick: 'Mod Seven' }), msg };
  };
  const dmFrom = (uid, content, attachments = []) => mm.onDM({ id: id(), channel_id: `dm-${uid}`, author: { id: uid, username: `user${uid}` }, content, attachments });
  return { mm, state, staffSays, dmFrom, msgsOf };
}

await test('a DM opens one hidden ticket, makes the category, pings staff and confirms', async () => {
  const h = harness({ channels: [{ id: '20', name: 'general', type: 0 }] });
  await h.dmFrom('42', 'someone is harassing me');
  await h.dmFrom('42', 'here is a screenshot', [{ url: 'https://cdn.example/a.png' }]);
  const cat = h.state.channels.find((c) => c.type === 4);
  assert.ok(cat, 'category made');
  assert.ok(cat.permission_overwrites.some((o) => o.id === G && BigInt(o.deny) & (1n << 10n)), 'category hidden from @everyone');
  const tickets = h.state.channels.filter((c) => /^Modmail · user 42/.test(c.topic || ''));
  assert.equal(tickets.length, 1);
  const t = tickets[0];
  assert.equal(t.parent_id, cat.id);
  const everyone = t.permission_overwrites.find((o) => o.id === G);
  assert.ok(BigInt(everyone.deny) & (1n << 10n), 'ticket hidden from @everyone');
  const posted = h.msgsOf(t.id);
  assert.match(posted[0].content, /<@&s>/);
  assert.equal(posted[1].embeds[0].description, 'someone is harassing me');
  assert.equal(posted[2].embeds[0].image.url, 'https://cdn.example/a.png');
  assert.equal(h.state.dms.length, 1, 'confirmed once');
  assert.ok(h.state.reactions.some((r) => r[2] === '✅'), 'second message ticked');
});

await test('a wrongly set up category never makes a public ticket', async () => {
  const h = harness({ channels: [{ id: '30', name: 'Tickets', type: 4, permission_overwrites: [{ id: G, type: 0, allow: String(1n << 10n), deny: '0' }] }] });
  await h.dmFrom('42', 'hello');
  const t = h.state.channels.find((c) => c.parent_id === '30');
  const everyone = t.permission_overwrites.find((o) => o.id === G);
  assert.equal(BigInt(everyone.allow) & (1n << 10n), 0n);
  assert.ok(BigInt(everyone.deny) & (1n << 10n));
});

await test('staff answers go by DM, named or anonymous; notes and other commands stay', async () => {
  const h = harness();
  await h.dmFrom('42', 'hello');
  const t = h.state.channels.find((c) => c.topic?.startsWith('Modmail'));
  h.state.dms = [];
  assert.equal((await h.staffSays(t.id, 'Hi, we are looking into it')).handled, true);
  assert.equal((await h.staffSays(t.id, '!anon We banned them')).handled, true);
  assert.equal((await h.staffSays(t.id, '// they were rude in #general too')).handled, true);
  assert.equal((await h.staffSays(t.id, '!warnings <@42>')).handled, false);
  assert.deepEqual(h.state.dms.map((d) => d.content), ['**Mod Seven** (PortWatch staff): Hi, we are looking into it', '**PortWatch staff**: We banned them']);
  const notStaff = await h.mm.onGuildMessage({ id: 'x', channel_id: t.id, author: { id: '5' }, content: 'hi' }, { roles: [] });
  assert.equal(notStaff, false);
});

await test('an undelivered answer is flagged', async () => {
  const h = harness({ dmFails: true });
  await h.dmFrom('42', 'hello'); // the ticket still opens; only the confirmation DM fails
  const t = h.state.channels.find((c) => c.topic?.startsWith('Modmail'));
  const { handled, msg } = await h.staffSays(t.id, 'hello?');
  assert.equal(handled, true);
  assert.ok(h.state.reactions.some((r) => r[1] === msg.id && r[2] === '⚠️'));
  assert.ok(h.msgsOf(t.id).some((m) => /Not delivered/.test(m.content || '')));
});

await test('!close saves a transcript, tells them, deletes the channel; the next DM opens a new ticket', async () => {
  const h = harness();
  await h.dmFrom('42', 'first problem');
  const t = h.state.channels.find((c) => c.topic?.startsWith('Modmail'));
  await h.staffSays(t.id, 'fixed it');
  await h.staffSays(t.id, '// was a bug');
  await h.staffSays(t.id, '!close sorted');
  assert.equal(h.state.uploads.length, 1);
  const up = h.state.uploads[0];
  assert.match(up.text, /user42 \(member\): first problem/);
  assert.match(up.text, /\(staff\): fixed it/);
  assert.match(up.text, /\(staff note\): \/\/ was a bug/);
  assert.ok(h.state.channels.find((c) => c.name === 'modmail-log' && c.id === up.ch), 'log channel made');
  assert.deepEqual(h.state.deleted, [t.id]);
  assert.match(h.state.dms.at(-1).content, /closed: sorted/);
  await h.dmFrom('42', 'new problem');
  const again = h.state.channels.filter((c) => c.topic?.startsWith('Modmail'));
  assert.equal(again.length, 1);
  assert.notEqual(again[0].id, t.id);
});

await test('!close posts the transcript as text when the file upload fails', async () => {
  const h = harness({ uploadFails: true });
  await h.dmFrom('42', 'hello');
  const t = h.state.channels.find((c) => c.topic?.startsWith('Modmail'));
  await h.staffSays(t.id, '!close');
  // upload failed, but the text fallback into the log channel works
  assert.deepEqual(h.state.deleted, [t.id]);
  const logCh = h.state.channels.find((c) => c.name === 'modmail-log');
  assert.ok(h.msgsOf(logCh.id).some((m) => /```/.test(m.content || '')));
});

await test('two quick DMs open one ticket; a flood is held back', async () => {
  const h = harness();
  await Promise.all([h.dmFrom('42', 'a'), h.dmFrom('42', 'b')]);
  assert.equal(h.state.channels.filter((c) => c.topic?.startsWith('Modmail')).length, 1);
  for (let i = 0; i < 10; i++) await h.dmFrom('42', `spam ${i}`);
  assert.ok(h.state.reactions.some((r) => r[2] === '⏳'));
});

await test('!contact opens a ticket to a member and sends the first message; !tickets lists it', async () => {
  const h = harness();
  const replies = [];
  const reply = (s) => replies.push(s);
  assert.equal(await h.mm.command({ author: { id: '7', username: 'mod7' } }, '!contact', ['<@55>', 'quick', 'question'], reply), true);
  const t = h.state.channels.find((c) => c.topic?.startsWith('Modmail · user 55'));
  assert.ok(t);
  assert.match(h.state.dms[0].content, /\(PortWatch staff\): quick question/);
  assert.doesNotMatch(h.msgsOf(t.id)[0].content || '', /<@&/, 'no staff ping when staff opened it');
  await h.mm.command({ author: { id: '7' } }, '!tickets', [], reply);
  assert.match(replies.at(-1), /<@55>: <#/);
});

console.log(`${passed} passed`);
