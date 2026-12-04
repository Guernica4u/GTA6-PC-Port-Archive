// Refreshes data/deals.json, the Instant Gaming prices the sponsored placements show (renderSponsor in
// assets/js/app.js). Run every few hours by .github/workflows/deals.yml and by tools/update-deals.ps1 on the
// owner's PC: node scripts/update-deals.mjs
//
// The products are the `path:` entries in app.js, so adding a product there is enough. Their prices come first from
// Instant Gaming's partner catalog feed (readFeed: one request, euros, stock included). The feed answers only some
// addresses, so wherever it can't be read, as on GitHub's runners, each missing product's own page is read instead
// (readPage). A price counts only when it is in euros and the product is in stock. A product that can't be read either
// way keeps its last entry, and the page stops showing any price older than its 24-hour window.
//
// The file is rewritten only when a price this run read changed or was last checked REWRITE_AFTER_MS ago, so unchanged
// prices cost about two commits a day instead of one per run. Exits with an error when no product could be read.
import { readFile, writeFile } from 'node:fs/promises';

const ROOT = new URL('../', import.meta.url);
const OUT = new URL('data/deals.json', ROOT);
const SPONSOR = new URL('assets/js/app.js', ROOT);
const STORE = 'https://www.instant-gaming.com/en/';
const FEED = 'https://www.instant-gaming.com/en/exportCatalog/json/';
const FEED_UA = 'IG-ExportCatalog-Fetcher'; // the user agent Instant Gaming asks feed readers to send
const REWRITE_AFTER_MS = 12 * 3600e3; // well inside the page's 24-hour window
const UA = 'Mozilla/5.0 (compatible; price-check/1.0)';
// Instant Gaming picks the visitor's country and currency from their IP address. GitHub's runners are in the US,
// where the prices are in dollars and the EU PlayStation key doesn't exist (404). The site's own region cookie and
// currency parameter ask for the European store and euros, whatever the runner's address.
const REGION = 'FR';
const CURRENCY = 'EUR';
// In GitHub Actions, warnings and errors become annotations, which show on the run's page without signing in.
const say = (level, msg) => (process.env.GITHUB_ACTIONS ? console.log(`::${level}::${msg}`) : console[level === 'error' ? 'error' : 'warn'](msg));

const src = await readFile(SPONSOR, 'utf8');
const paths = [...new Set([...src.matchAll(/path: '(\d+-buy-[^']+)'/g)].map((m) => m[1]))];
if (!paths.length) throw new Error('No products found in assets/js/app.js');
const ref = src.match(/const IG_REF = '([\w-]+)'/)?.[1];
if (!ref) throw new Error('No affiliate code (IG_REF) found in assets/js/app.js');

let old = { prices: {} };
try { old = JSON.parse(await readFile(OUT, 'utf8')); } catch { /* first run */ }
const oldPrices = old.prices || {};

// The product's price is its itemprop="price" tag. Its discount is in the page's first price box
// (<div class="discounted">-19%</div><div class="total">64.99 €</div>); boxes further down belong to other editions
// and recommendations, so the first box counts only when its total is the product's own price.
function readPage(html) {
  const price = Number(html.match(/itemprop="price" content="(\d+(?:\.\d+)?)"/)?.[1]);
  if (!(price > 0 && price < 500)) return 'no price tag on the page';
  if (!/itemprop="priceCurrency" content="EUR"/.test(html)) return 'price is not in euros';
  if (!/itemprop="availability" content="[^"]*InStock"/.test(html)) return 'out of stock';
  const box = html.match(/<div class="discounted">\s*([^<]*?)\s*<\/div>\s*<div class="total">\s*(\d+(?:\.\d+)?)/);
  if (!box) return 'no price box on the page';
  if (Number(box[2]) !== price) return `first price box (${box[2]}) isn't the product's price (${price})`;
  const off = Number(box[1].match(/^-(\d+)\s*%$/)?.[1] ?? NaN);
  if (!(Number.isInteger(off) && off >= 0 && off < 100)) return `odd discount "${box[1]}"`;
  return { price, off };
}

// One feed entry: {"id":15505,"stock":1,"price":"64.99","discount":19,…}. The feed's prices are in euros
// (currency=EUR) and its discount is off the suggested retail price, as on the product page.
function readFeedItem(item) {
  const price = Number(item.price);
  if (!(price > 0 && price < 500)) return `odd price "${item.price}"`;
  if (Number(item.stock) !== 1) return 'out of stock';
  const off = Number(item.discount);
  if (!(Number.isInteger(off) && off >= 0 && off < 100)) return `odd discount "${item.discount}"`;
  return { price, off };
}

// The feed, for every product at once. Returns { [id]: { price, off } } for the products it could read, or {} when
// the feed itself can't be read (then every product falls back to its page).
async function readFeed(ids) {
  const url = `${FEED}?igr=${encodeURIComponent(ref)}&prod_ids=${ids.join(',')}&currency=${CURRENCY}`;
  try {
    const res = await fetch(url, { headers: { 'user-agent': FEED_UA, accept: 'application/json' }, signal: AbortSignal.timeout(60_000) });
    if (!res.ok) { console.log(`Feed: HTTP ${res.status}, reading the product pages instead.`); return {}; }
    const items = JSON.parse(await res.text());
    if (!Array.isArray(items)) { console.log('Feed: not a list, reading the product pages instead.'); return {}; }
    const out = {};
    for (const id of ids) {
      const item = items.find((i) => String(i?.id) === id);
      const got = item ? readFeedItem(item) : 'not in the feed';
      if (typeof got === 'string') console.log(`${id}: feed skipped, ${got}`);
      else { out[id] = got; console.log(`${id}: ${got.price} EUR -${got.off}% (feed)`); } // plain ASCII: logs on Windows mangle €
    }
    return out;
  } catch (err) {
    console.log(`Feed: ${err.cause?.code || err.message}, reading the product pages instead.`);
    return {};
  }
}

const now = new Date();
const read = await readFeed(paths.map((p) => p.split('-')[0]));
for (const path of paths) {
  const id = path.split('-')[0];
  if (read[id]) continue;
  try {
    const res = await fetch(`${STORE}${path}?currency=${CURRENCY}`, {
      headers: { 'user-agent': UA, 'accept-language': 'en', cookie: `user_region=${REGION}` },
      signal: AbortSignal.timeout(30_000),
    });
    const block = res.headers.get('cf-mitigated'); // set when Cloudflare answers with a challenge instead of the page
    const got = !res.ok ? `HTTP ${res.status}${block ? ` (cf-mitigated: ${block})` : ''}`
      : !new URL(res.url).pathname.includes(`/${id}-`) ? `redirected to ${res.url}`
      : readPage(await res.text());
    if (typeof got === 'string') say('warning', `${id}: skipped, ${got}`);
    else { read[id] = got; console.log(`${id}: ${got.price} EUR -${got.off}%`); } // plain ASCII: logs on Windows mangle €
  } catch (err) {
    say('warning', `${id}: skipped, ${err.cause?.code || err.message}`);
  }
}
if (!Object.keys(read).length) {
  say('error', 'No product could be read, so data/deals.json is left as it was.');
  process.exit(1);
}

// Only the products read in this run count: GitHub's US runners can't see the EU PlayStation key, so that entry is
// refreshed only by runs that can (tools/update-deals.ps1 on a European PC), and its age must trigger those runs.
const changed = Object.entries(read).some(([id, p]) => oldPrices[id]?.price !== p.price || oldPrices[id]?.off !== p.off);
const aging = Object.keys(read).some((id) => !(now - Date.parse(oldPrices[id]?.checked) < REWRITE_AFTER_MS));
if (!changed && !aging) {
  console.log('Prices unchanged and checked recently; data/deals.json left as it was.');
  process.exit(0);
}

const checked = now.toISOString().replace(/\.\d+Z$/, 'Z');
const prices = {};
for (const path of paths) {
  const id = path.split('-')[0];
  if (read[id]) prices[id] = { ...read[id], checked };
  else if (oldPrices[id]) prices[id] = oldPrices[id]; // keeps its old time, so it still expires on schedule
}
await writeFile(OUT, JSON.stringify({ prices }, null, 2) + '\n');
console.log(`Wrote data/deals.json (${Object.keys(read).length} of ${paths.length} products checked at ${checked}).`);
