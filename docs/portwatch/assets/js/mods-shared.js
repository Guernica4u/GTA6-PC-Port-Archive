// PortWatch mods catalogue: what the homepage shelf (app.js), the full catalogue (mods/, mods-app.js), the Lab API
// (functions/api/lab) and the repo-info job (scripts/update-mods.mjs) share. Open source mods only: every mod is a
// public GitHub repository with a licence GitHub recognises, nominated and endorsed by Trusted Testers like builds.

// The shelves, in the order the chips show them. `mark` is a 24×24 line icon drawn in currentColor, `tone` the
// card's accent (a CSS colour name from mods.css / style.css: --mod-<tone>).
export const MOD_CATEGORIES = [
  { key: 'launchers', label: 'Launchers', blurb: 'Pick a port, set it up, manage mods', tone: 'violet',
    mark: '<path d="M5 15c-1.5 1.3-2 4-2 6 2 0 4.7-.5 6-2"/><path d="M9 12a13 13 0 0 1 11-9 13 13 0 0 1-9 11"/><path d="m9 12 3 3"/><circle cx="15" cy="9" r="1.6"/>' },
  { key: 'menus', label: 'Mod menus', blurb: 'Single-player trainers and menus', tone: 'coral',
    mark: '<rect x="4" y="3.5" width="16" height="17" rx="2.5"/><path d="M8 8.5h8M8 12h8M8 15.5h5"/>' },
  { key: 'multiplayer', label: 'Multiplayer', blurb: 'Co-op and your own servers', tone: 'teal',
    mark: '<circle cx="9" cy="8" r="3.2"/><path d="M3 19.5c.6-3.3 3-5.2 6-5.2s5.4 1.9 6 5.2"/><path d="M16 5.2a3 3 0 0 1 0 5.6M18 14.6c1.6.7 2.7 2.4 3 4.9"/>' },
  { key: 'hooks', label: 'Script hooks', blurb: 'Frameworks other mods run on', tone: 'blue',
    mark: '<path d="m8 8-4 4 4 4M16 8l4 4-4 4M13.5 5l-3 14"/>' },
  { key: 'graphics', label: 'Graphics', blurb: 'Presets, shaders and textures', tone: 'pink',
    mark: '<circle cx="12" cy="12" r="4"/><path d="M12 2.5v2.2M12 19.3v2.2M4.6 4.6l1.6 1.6M17.8 17.8l1.6 1.6M2.5 12h2.2M19.3 12h2.2M4.6 19.4l1.6-1.6M17.8 6.2l1.6-1.6"/>' },
  { key: 'fixes', label: 'Fixes', blurb: 'Performance, stutter and bug fixes', tone: 'green',
    mark: '<path d="M14.7 6.3a4 4 0 0 0 5 5L21 13l-7.5 7.5a2.1 2.1 0 0 1-3-3L18 10"/><path d="M3 21l6-6"/><path d="M9.3 6.3 6 3 3 6l3.3 3.3"/>' },
  { key: 'fun', label: 'Fun', blurb: 'Powers, AI NPCs, sandbox and wild stuff', tone: 'magenta',
    mark: '<path d="M12 3l1.9 5.1L19 10l-5.1 1.9L12 17l-1.9-5.1L5 10l5.1-1.9L12 3z"/><path d="M19 3v3M20.5 4.5h-3M5 17v3M6.5 18.5h-3"/>' },
  { key: 'other', label: 'Other', blurb: 'Photo modes, radio, everything else', tone: 'gold',
    mark: '<rect x="4" y="4" width="7" height="7" rx="1.5"/><rect x="13" y="4" width="7" height="7" rx="1.5"/><rect x="4" y="13" width="7" height="7" rx="1.5"/><rect x="13" y="13" width="7" height="7" rx="1.5"/>' },
];
export const MOD_CATEGORY_KEYS = MOD_CATEGORIES.map((c) => c.key);
export const modCategory = (key) => MOD_CATEGORIES.find((c) => c.key === key) || MOD_CATEGORIES[MOD_CATEGORIES.length - 1];
// A mod's main category first (its icon and colour), then any extra shelves staff gave it (`also`, 2026-12-08:
// a menu with co-op is in Mod menus and Multiplayer).
export const modCats = (m) => [...new Set([m?.category, ...(m?.also || [])].filter((k) => MOD_CATEGORY_KEYS.includes(k)))];

// Why a Trusted Tester can flag a mod. Flags only tell staff in #mod-log; they never take a mod down by themselves
// (2026-12-08: two testers flagged ten builds offline through the API, see lab-flag-attack).
export const MOD_FLAG_REASONS = {
  fake: 'Fake or a joke',
  copy: 'A copy of another mod',
  lure: 'Malware or a download lure',
  'online-cheat': 'Cheats in other players\' sessions',
  'game-files': 'Ships or links game files',
  closed: 'Not really open source',
  dead: 'Abandoned or broken',
};

// A mod's "works on this port" verdict from testers' yes/no answers (only answers on builds open in the Lab).
// Three answers make a verdict; one or two show as "early" so a lone answer never reads as settled.
export const WORKS_MIN = 3;
export function modVerdict(yes, n) {
  if (!n) return null;
  const share = yes / n;
  const kind = share >= 0.75 ? 'works' : share <= 0.25 ? 'broken' : 'mixed';
  return { kind, early: n < WORKS_MIN, yes, n, share };
}

// A mod counts as open source when GitHub names its licence. NOASSERTION means GitHub found a licence file it
// couldn't match to a known licence, which is usually a custom "all rights reserved" text.
export const openLicence = (spdx) => typeof spdx === 'string' && spdx !== '' && spdx !== 'NOASSERTION';

// A mod with no commits for this long fades on the shelves and drops below active ones.
export const MOD_STALE_DAYS = 60;
