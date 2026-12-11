// Modmail (owner's ask, 2026-12-10): members DM the bot instead of a moderator, and any moderator can answer.
//
//  - A DM to the bot that isn't a command opens a ticket: a private channel in the MODMAIL category, which only staff
//    see. Everything else they DM goes into the same channel, and the first message pings staff.
//  - In a ticket channel, whatever staff type goes to the member by DM under the staff member's name. `!anon <text>`
//    sends it as "PortWatch staff" instead, and a message starting with `//` is a note that stays with staff.
//    Other commands (!warn, !warnings, …) work there as anywhere. ✅ on a staff message means it was delivered.
//  - `!close [reason]` ends it: the transcript goes to #modmail-log as a text file, the member is told, and the
//    channel is deleted. Their next DM opens a new ticket.
//  - Staff anywhere: `!tickets` lists the open ones, `!contact <@user> [message]` opens one to reach a member.
//
// No database: a ticket channel's topic says whose it is ("Modmail · user <id> …"), and the channels are read
// back at start. The category is LAB_MODMAIL_CATEGORY, else a category named "Modmail" or "Tickets", else the bot
// makes one hidden from @everyone and open to STAFF_ROLE_IDS. Transcripts go to LAB_MODMAIL_LOG, else
// #modmail-log (made in the category if missing). LAB_MODMAIL_PING=off stops the staff ping on new tickets.
// Ticket channels always copy the category's overwrites, with @everyone denied View Channel on top, so a category
// set up wrong can never make a ticket public.

const VIEW = 1n << 10n, SEND = 1n << 11n, EMBED = 1n << 14n, ATTACH = 1n << 15n, HISTORY = 1n << 16n, REACT = 1n << 6n, MANAGE = 1n << 4n;
const STAFF_PERMS = VIEW | SEND | EMBED | ATTACH | HISTORY | REACT;
const TOPIC = /^Modmail · user (\d+)/;
const COLOR = { open: 0x3498db, them: 0x7a5cff, closed: 0x8a8f98 };
const FROM_THEM = 'from them';
const stamp = (t = Date.now()) => new Date(t).toISOString().slice(0, 16).replace('T', ' ');
const cut = (s, n) => { s = String(s || ''); return s.length > n ? `${s.slice(0, n - 1)}…` : s; };
const filesOf = (msg) => (msg.attachments || []).map((a) => a.url || a.proxy_url).filter(Boolean);
const isImage = (url) => /\.(png|jpe?g|gif|webp)(\?|$)/i.test(url);
const slug = (s, uid) => String(s || '').normalize('NFKD').toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-+|-+$/g, '').slice(0, 24) || uid.slice(-6);
const nameOf = (user, member) => member?.nick || user?.global_name || user?.username || user?.id || '?';

// d: { env, guildId, rest, lab, log, isStaff, member(uid), upload(channelId, content, filename, text), staffRoles }
export function createModmail(d) {
  const { env, guildId: GUILD, rest, log } = d;
  const byUser = new Map(); // uid → ticket channel id
  const byChannel = new Map(); // ticket channel id → uid
  let category = env.LAB_MODMAIL_CATEGORY || null;
  let logChannel = env.LAB_MODMAIL_LOG || null;
  let loaded = null;
  const dmIds = new Map();
  const recent = new Map(); // uid → times of their DMs in the last minute
  const openedAt = new Map(); // uid → times their tickets were opened in the last hour
  const creating = new Map(); // uid → the ticket being made, so two quick DMs don't open two

  const post = (channel, body) => rest(`/channels/${channel}/messages`, { method: 'POST', body: JSON.stringify({ allowed_mentions: { parse: [] }, ...body }) });
  const react = (channel, id, emoji) => rest(`/channels/${channel}/messages/${id}/reactions/${encodeURIComponent(emoji)}/@me`, { method: 'PUT' }).catch(() => {});
  // Unlike bot.mjs's dm(), this throws, so a staff member learns when an answer wasn't delivered.
  async function sendDM(uid, content) {
    if (!dmIds.has(uid)) dmIds.set(uid, (await rest('/users/@me/channels', { method: 'POST', body: JSON.stringify({ recipient_id: uid }) })).id);
    return post(dmIds.get(uid), { content: cut(content, 3900) });
  }

  function remember(channel, uid) { byUser.set(uid, channel); byChannel.set(channel, uid); }
  function forget(channel) { const uid = byChannel.get(channel); byChannel.delete(channel); if (uid && byUser.get(uid) === channel) byUser.delete(uid); }

  async function load() {
    const channels = (await rest(`/guilds/${GUILD}/channels`)) || [];
    if (!category) category = channels.find((c) => c.type === 4 && /^(mod\s*-?mail|tickets?)$/i.test(String(c.name || '').trim()))?.id || null;
    if (!logChannel) logChannel = channels.find((c) => c.name === 'modmail-log')?.id || null;
    byUser.clear(); byChannel.clear();
    for (const c of channels) { const m = TOPIC.exec(c.topic || ''); if (m) remember(c.id, m[1]); }
    if (byUser.size) log('modmail:', byUser.size, 'open tickets');
  }
  const ready = () => (loaded ||= load().catch((e) => { loaded = null; throw e; }));

  // The category, made the first time a ticket needs it.
  async function ensureCategory() {
    await ready();
    if (category) return category;
    const hidden = [{ id: GUILD, type: 0, allow: '0', deny: VIEW.toString() }, ...d.staffRoles.map((id) => ({ id, type: 0, allow: STAFF_PERMS.toString(), deny: '0' }))];
    const make = (ows) => rest(`/guilds/${GUILD}/channels`, { method: 'POST', body: JSON.stringify({ type: 4, name: 'Modmail', permission_overwrites: ows }) });
    const me = await rest('/users/@me');
    let c;
    // The bot's own overwrite keeps it in the channels whatever its role allows; if Fluxer refuses a member
    // overwrite, the category is made without it (the bot's role then needs View Channel and Manage Channels).
    try { c = await make([...hidden, { id: me.id, type: 1, allow: (STAFF_PERMS | MANAGE).toString(), deny: '0' }]); } catch (e) { log('modmail: category with the bot overwrite refused', e.message); c = await make(hidden); }
    category = c.id;
    log('modmail: made the Modmail category', category);
    return category;
  }

  async function ensureLog() {
    await ready();
    if (logChannel) return logChannel;
    try {
      const cat = await ensureCategory();
      logChannel = (await rest(`/guilds/${GUILD}/channels`, { method: 'POST', body: JSON.stringify({ type: 0, name: 'modmail-log', parent_id: cat, topic: 'Transcripts of closed modmail tickets.', permission_overwrites: await privateOverwrites(cat) }) })).id;
    } catch (e) { log('modmail: no log channel', e.message); }
    return logChannel || env.LAB_MODLOG_CHANNEL || null;
  }

  // The category's overwrites, with @everyone's View Channel denied whatever the category says.
  async function privateOverwrites(cat) {
    const c = await rest(`/channels/${cat}`);
    const ows = (c?.permission_overwrites || []).map((o) => ({ id: String(o.id), type: Number(o.type) || 0, allow: String(o.allow ?? '0'), deny: String(o.deny ?? '0') }));
    let everyone = ows.find((o) => o.id === GUILD);
    if (!everyone) ows.push(everyone = { id: GUILD, type: 0, allow: '0', deny: '0' });
    everyone.allow = (BigInt(everyone.allow) & ~VIEW).toString();
    everyone.deny = (BigInt(everyone.deny) | VIEW).toString();
    return ows;
  }

  async function intro(channel, user, member, by) {
    let warnings = '?';
    try { const w = await d.lab('/admin/action', { method: 'POST', body: JSON.stringify({ action: 'warnings', user: user.id }) }); warnings = `${w.count} in ${w.days} days`; } catch { /* the Lab can't be reached: shown as ? */ }
    const ping = env.LAB_MODMAIL_PING !== 'off' && !by && d.staffRoles[0];
    await post(channel, {
      ...(ping ? { content: `<@&${d.staffRoles[0]}> new ticket`, allowed_mentions: { roles: [d.staffRoles[0]] } } : {}),
      embeds: [{
        color: COLOR.open,
        title: by ? '🎫 Ticket opened by staff' : '🎫 New ticket',
        description: [
          `Type here to answer <@${user.id}> by DM, under your name. \`!anon <text>\` answers as "PortWatch staff".`,
          'Start a message with `//` to keep it between staff. `!close [reason]` when it\'s done.',
        ].join('\n'),
        fields: [
          { name: 'Who', value: `<@${user.id}> (${cut(nameOf(user, member), 40)}, \`${user.id}\`)`, inline: true },
          { name: 'In the server', value: member ? (member.joined_at ? `since ${String(member.joined_at).slice(0, 10)}` : 'yes') : 'no', inline: true },
          { name: 'Warnings', value: warnings, inline: true },
          ...(by ? [{ name: 'Opened by', value: `<@${by}>`, inline: true }] : []),
        ],
        footer: { text: 'ticket opened' },
        timestamp: new Date().toISOString(),
      }],
    });
  }

  async function openTicket(user, { by = null } = {}) {
    const uid = user.id;
    await ready();
    if (byUser.has(uid)) return { channel: byUser.get(uid), fresh: false };
    if (creating.has(uid)) return creating.get(uid);
    const job = (async () => {
      const cat = await ensureCategory();
      const member = await d.member(uid).catch(() => null);
      const c = await rest(`/guilds/${GUILD}/channels`, { method: 'POST', body: JSON.stringify({
        type: 0,
        name: `ticket-${slug(user.username, uid)}`,
        parent_id: cat,
        topic: `Modmail · user ${uid} · what you type here goes to them by DM · // for a staff-only note · !close [reason] when done`,
        permission_overwrites: await privateOverwrites(cat),
      }) });
      remember(c.id, uid);
      log('modmail: ticket', c.id, 'for', uid, by ? `opened by ${by}` : '');
      await intro(c.id, user, member, by).catch((e) => log('modmail: intro failed', e.message));
      return { channel: c.id, fresh: true };
    })().finally(() => creating.delete(uid));
    creating.set(uid, job);
    return job;
  }

  const relayIn = (channel, msg, text, files) => post(channel, { embeds: [{
    color: COLOR.them,
    author: { name: cut(nameOf(msg.author), 64) },
    description: cut(text || '(no text)', 4000),
    ...(files.length ? { fields: [{ name: 'Attached', value: cut(files.join('\n'), 1024) }] } : {}),
    ...(files.find(isImage) ? { image: { url: files.find(isImage) } } : {}),
    footer: { text: FROM_THEM },
    timestamp: new Date().toISOString(),
  }] });

  // A DM to the bot that isn't a command.
  async function onDM(msg, retried = false) {
    const uid = msg.author.id;
    const text = (msg.content || '').trim();
    const files = filesOf(msg);
    if (!text && !files.length) return;
    const now = Date.now();
    if (!retried) {
      const times = (recent.get(uid) || []).filter((t) => now - t < 60e3);
      if (times.length >= 8) return react(msg.channel_id, msg.id, '⏳'); // more than 8 a minute: not passed on
      recent.set(uid, [...times, now]);
    }
    let ticket;
    try {
      await ready();
      if (!byUser.has(uid)) {
        const opens = (openedAt.get(uid) || []).filter((t) => now - t < 3600e3);
        if (opens.length >= 3) return sendDM(uid, 'You\'ve opened a lot of tickets this hour. Wait a while, then message me again.').catch(() => {});
        openedAt.set(uid, [...opens, now]);
      }
      ticket = await openTicket(msg.author);
      await relayIn(ticket.channel, msg, text, files);
    } catch (e) {
      // The channel was deleted by hand: forget it and open a new one, once.
      if (e.status === 404 && ticket && !retried) { forget(ticket.channel); return onDM(msg, true); }
      log('modmail: DM not passed on', uid, e.message);
      return sendDM(uid, 'Sorry, I couldn\'t reach the moderators just now. Try again in a few minutes.').catch(() => {});
    }
    if (ticket.fresh) {
      await sendDM(uid, '📨 Your message is with the PortWatch moderators. Anything else you send me goes to them too, and their answers come back here. (Commands like `!help` still work.)').catch(() => {});
    } else await react(msg.channel_id, msg.id, '✅');
  }

  // A message in the server. True when it was a ticket message from staff and is handled.
  async function onGuildMessage(msg, member) {
    const uid = byChannel.get(msg.channel_id);
    if (!uid || !d.isStaff(member)) return false;
    const raw = (msg.content || '').trim();
    if (raw.startsWith('//')) return true;
    const first = raw.split(/\s+/)[0] || '';
    const cmd = first.toLowerCase();
    if (cmd === '!close') { await close(msg.channel_id, uid, msg.author.id, raw.slice(first.length).trim()); return true; }
    let anon = false, text = raw;
    if (cmd === '!anon' || cmd === '!areply') { anon = true; text = raw.slice(first.length).trim(); }
    else if (cmd === '!reply' || cmd === '!r') text = raw.slice(first.length).trim();
    else if (raw.startsWith('!')) return false; // other commands work here as anywhere
    const files = filesOf(msg);
    if (!text && !files.length) return true;
    const who = anon ? '**PortWatch staff**' : `**${cut(nameOf(msg.author, member), 40).replace(/[\\*_~`|]/g, '\\$&')}** (PortWatch staff)`;
    try {
      await sendDM(uid, `${who}: ${text}${files.length ? `\n${files.join('\n')}` : ''}`);
      await react(msg.channel_id, msg.id, '✅');
    } catch (e) {
      await react(msg.channel_id, msg.id, '⚠️');
      await post(msg.channel_id, { content: `⚠️ Not delivered (${cut(e.message, 200)}). They may have left the server or closed their DMs.` }).catch(() => {});
    }
    return true;
  }

  async function transcript(channel) {
    const all = [];
    let before = '';
    for (let page = 0; page < 20; page++) {
      const batch = (await rest(`/channels/${channel}/messages?limit=100${before}`)) || [];
      all.push(...batch);
      if (batch.length < 100) break;
      before = `&before=${batch.reduce((a, m) => (BigInt(m.id) < BigInt(a) ? m.id : a), batch[0].id)}`;
    }
    all.sort((a, b) => (BigInt(a.id) < BigInt(b.id) ? -1 : 1));
    return all.map((m) => {
      const e = m.embeds?.[0];
      const at = stamp(Date.parse(m.timestamp) || Date.now());
      const files = filesOf(m);
      const extra = files.length ? ` [${files.join(' ')}]` : '';
      if (m.author?.bot && e?.footer?.text === FROM_THEM) return `[${at}] ${e.author?.name || 'them'} (member): ${e.description || ''}${e.fields?.[0]?.value ? ` [${e.fields[0].value.replace(/\n/g, ' ')}]` : ''}`;
      if (m.author?.bot && e?.footer?.text === 'ticket opened') return `[${at}] ${e.title}: ${(e.fields || []).map((f) => `${f.name}: ${f.value}`).join(' | ')}`;
      if (m.author?.bot) return `[${at}] bot: ${m.content || e?.title || e?.description || ''}${extra}`;
      const c = String(m.content || '');
      const kind = c.startsWith('//') ? 'staff note' : /^!(anon|areply)\b/i.test(c) ? 'staff, anonymous' : 'staff';
      return `[${at}] ${nameOf(m.author, m.member)} (${kind}): ${c}${extra}`;
    }).join('\n');
  }

  async function close(channel, uid, by, reason) {
    let text = '';
    try { text = await transcript(channel); } catch (e) { log('modmail: transcript failed', e.message); }
    const logTo = await ensureLog();
    const user = await rest(`/users/${uid}`).catch(() => null);
    const summary = `🎫 Ticket closed: <@${uid}> (${cut(nameOf(user), 40)}, \`${uid}\`), by <@${by}>${reason ? `: ${cut(reason, 500)}` : ''}`;
    let saved = false;
    if (logTo) {
      const file = `ticket-${slug(user?.username, uid)}-${new Date().toISOString().slice(0, 10)}.txt`;
      try { await d.upload(logTo, summary, file, `${summary.replace(/<@!?(\d+)>/g, '$1')}\n\n${text}\n`); saved = true; } catch (e) {
        log('modmail: transcript upload failed, posting it as text', e.message);
        try {
          await post(logTo, { content: summary });
          const lines = text.replace(/```/g, "'''").split('\n');
          for (let i = 0, part = []; i <= lines.length; i++) {
            if (i === lines.length || [...part, lines[i]].join('\n').length > 1800) { if (part.length) await post(logTo, { content: `\`\`\`\n${part.join('\n')}\n\`\`\`` }); part = []; }
            if (i < lines.length) part.push(cut(lines[i], 1700));
          }
          saved = true;
        } catch (e2) { log('modmail: transcript not saved', e2.message); }
      }
    }
    if (!saved) { await post(channel, { content: '⚠️ Couldn\'t save the transcript, so the channel stays. Set LAB_MODMAIL_LOG or make #modmail-log, then `!close` again.' }).catch(() => {}); return; }
    await sendDM(uid, `Your ticket with the PortWatch moderators is closed${reason ? `: ${reason}` : '.'} Message me again any time to open a new one.`).catch(() => {});
    forget(channel);
    await rest(`/channels/${channel}`, { method: 'DELETE' }).catch(async (e) => {
      log('modmail: channel not deleted', e.message);
      await rest(`/channels/${channel}`, { method: 'PATCH', body: JSON.stringify({ name: `closed-${slug(user?.username, uid)}`, topic: 'Closed modmail ticket (the bot could not delete it).' }) }).catch(() => {});
    });
    log('modmail: closed', channel, 'for', uid, 'by', by);
  }

  // Staff commands that work anywhere. True when handled.
  async function command(msg, cmd, args, reply) {
    if (cmd === '!tickets') {
      await ready().catch(() => {});
      if (!byUser.size) return reply('No open modmail tickets.'), true;
      return reply([`**Open modmail tickets** (${byUser.size}):`, ...[...byUser].slice(0, 25).map(([uid, ch]) => `• <@${uid}>: <#${ch}>`)].join('\n')), true;
    }
    if (cmd === '!contact') {
      const uid = String(args[0] || '').replace(/\D/g, '');
      if (!uid) return reply('Usage: `!contact <@user> [message]` opens a ticket to reach them; the message, if any, goes to them by DM under your name.'), true;
      const user = await rest(`/users/${uid}`).catch(() => null);
      if (!user) return reply('No such user.'), true;
      let t;
      try { t = await openTicket(user, { by: msg.author.id }); } catch (e) { return reply(`Couldn't open a ticket: ${e.message}`), true; }
      const text = args.slice(1).join(' ').trim();
      if (text) {
        const member = await d.member(msg.author.id).catch(() => null);
        try { await sendDM(uid, `**${cut(nameOf(msg.author, member), 40)}** (PortWatch staff): ${text}`); await post(t.channel, { content: `${nameOf(msg.author, member)} wrote: ${cut(text, 1800)}` }); } catch (e) { await post(t.channel, { content: `⚠️ The first message wasn't delivered (${cut(e.message, 200)}).` }).catch(() => {}); }
      }
      return reply(`${t.fresh ? 'Ticket opened' : 'They already have a ticket'}: <#${t.channel}>.`), true;
    }
    return false;
  }

  setTimeout(() => ready().catch((e) => log('modmail: tickets not read', e.message)), 5000);
  return { onDM, onGuildMessage, command, forget, isTicket: (ch) => byChannel.has(ch) };
}
