// PortWatch fps estimator: how a GTA VI PC build should run on one visitor's PC, worked out from the Lab's real
// test reports (GET /api/lab/samples). Dependency-free apart from the hardware tables, so it runs in the browser
// (fps/) and in Node (for checking).
//
// The idea is to stay as close to the raw reports as possible, so every number can be traced back to them:
//  1. Find the testers whose PCs are like yours: the same or a close graphics card (speed, brand and video memory),
//     processor and RAM, on the same system. Each report gets a similarity from 0 to 1; your exact card on a
//     similar PC is close to 1, a card 25% faster is about 0.1.
//  2. Nudge each of their frame rates to your hardware with the tables in lab-hardware.js (a card 10% slower than
//     theirs takes a few percent off), using how much cards and processors matter across all reports, measured
//     from the same reports (fitHardware).
//  3. The estimate is the similarity-weighted median of those numbers, and the likely range the middle 80%.
//  4. How accurate is that? Measured, not assumed (backtest): each real tester with a PC like yours is hidden in
//     turn, their frame rate is estimated from everyone else's reports, and the guess is compared with what they
//     actually got. That gives the typical miss and how often the likely range really held the result.
//
// Everything is at the Lab's testing standard (1440p upscaled to a 4K output, no frame generation), and per
// ray-tracing mode: the two are never mixed, as in the Lab's own scores.

import { findGpu, findCpu } from './lab-hardware.js';

export const LADDER_WORLD = 4; // lab-engine.js LADDER: none, loads, boots, menu, world, playable
export const PROOF = ['none', 'screenshot', 'frame-time log', 'checked by staff'];
const OS = [null, 'Windows', 'Linux'];

// How far apart two PCs can be before a report stops counting: the distance (in "units") at which a report's
// similarity falls to 0.61, 0.14 at 2 units. A card 12% faster or slower is one unit; so is a processor 30% apart,
// half the video memory (up to 16 GB, which no build needs more than), or RAM 16 vs 28 GB (up to 48 GB). Another
// card brand is 3 units, so it drops out: on some builds NVIDIA cards get 2 fps where AMD cards of the same speed
// get 18 (lab-engine.js, labGpus), and reports from your own brand are the ones that say how it runs for you.
export const SCALE = { gpu: 0.12, cpu: 0.3, vram: 0.5, ram: 0.8, brand: 3, os: 1.6, cpuUnknown: 0.6 };
export const MIN_SIMILARITY = 0.05; // below this a report doesn't count at all
export const CLOSE = 0.3; // "a PC like yours", for the counts shown
export const PRIOR = { gpu: 0.85, cpu: 0.35, strength: 40 }; // the Lab engine's starting values (lab-engine.js CONFIG)

const ln = Math.log, log2 = Math.log2;
const clamp = (v, lo, hi) => Math.min(hi, Math.max(lo, v));
const median = (xs) => { const s = [...xs].sort((a, b) => a - b); const n = s.length; return n ? (n % 2 ? s[(n - 1) / 2] : (s[n / 2 - 1] + s[n / 2]) / 2) : null; };

// Weighted quantile of [value, weight] pairs (sorted here), interpolated between neighbours.
export function wQuantile(pairs, q) {
  const xs = pairs.filter(([v, w]) => Number.isFinite(v) && w > 0).sort((a, b) => a[0] - b[0]);
  const total = xs.reduce((s, [, w]) => s + w, 0);
  if (!total) return null;
  let acc = 0;
  for (let i = 0; i < xs.length; i++) {
    const [v, w] = xs[i];
    const mid = acc + w / 2; // each value sits at the middle of its weight
    if (mid / total >= q) {
      if (i === 0) return v;
      const [pv, pw] = xs[i - 1];
      const pmid = acc - pw / 2;
      const t = (q * total - pmid) / (mid - pmid);
      return pv + (v - pv) * clamp(t, 0, 1);
    }
    acc += w;
  }
  return xs[xs.length - 1][0];
}
// Kish's effective sample size: how many equally weighted reports these weights are worth.
export const nEff = (ws) => { const s = ws.reduce((a, b) => a + b, 0); const q = ws.reduce((a, b) => a + b * b, 0); return q ? (s * s) / q : 0; };

// One PC, from names: { gpu, cpu, ram, os }. Unknown names give null parts, and an unknown card no estimate.
export function machine({ gpu, cpu, ram, os } = {}) {
  const g = findGpu(gpu), c = findCpu(cpu);
  const r = Number(ram) > 0 ? Number(ram) : null;
  const o = os === 'Linux' || os === 2 ? 2 : os === 'Windows' || os === 1 ? 1 : 0;
  return {
    g, c, ram: r, os: o,
    lg: g ? ln(g.index) : null, lc: c ? ln(c.index) : null,
    lv: g ? log2(Math.min(g.vram, 16)) : null, lr: r ? log2(Math.min(r, 48)) : null,
  };
}

// The API's compact answer → { at, days, builds: [{ id, name, modes: { off: [sample], on: [sample] } }] }.
// A row is [gpu, cpu, ram, os, reached, fps, low, flags]: gpu and cpu index the answer's own name lists (-1 when
// the tester's part isn't in the tables), flags = proof level (bits 0-1) | ran out of video memory (4) | of RAM (8).
export function readSamples(payload) {
  const gpus = (payload.gpus || []).map((n) => findGpu(n)?.name || null);
  const cpus = (payload.cpus || []).map((n) => findCpu(n)?.name || null);
  const row = ([g, c, ram, os, reached, fps, low, flags]) => {
    const m = machine({ gpu: gpus[g], cpu: cpus[c], ram, os });
    const inWorld = reached >= LADDER_WORLD && fps > 0;
    return {
      ...m, reached, inWorld,
      fps: inWorld ? fps : null, low: inWorld && low > 0 ? low : null,
      proof: flags & 3, vramOut: Boolean(flags & 4), ramOut: Boolean(flags & 8),
    };
  };
  return {
    at: payload.at, days: payload.days,
    builds: (payload.builds || []).map((b) => ({
      id: b.id, name: b.name,
      modes: { off: (b.modes?.off || []).map(row).filter((s) => s.g), on: (b.modes?.on || []).map(row).filter((s) => s.g) },
    })),
  };
}

// How much the graphics card and the processor move the frame rate, from every report at once:
// log fps = build + gpu × log(card index) + cpu × log(processor index), each build and mode with its own level,
// robust to wild reports (Huber weights), pulled towards the Lab engine's starting values when data is thin.
export function fitHardware(builds) {
  const groups = [];
  for (const b of builds) for (const m of ['off', 'on']) {
    const xs = b.modes[m].filter((s) => s.inWorld && s.c).map((s) => ({ y: ln(s.fps), lg: s.lg - ln(100), lc: s.lc - ln(100), w: 1 }));
    if (xs.length >= 5) groups.push(xs);
  }
  let ag = PRIOR.gpu, ac = PRIOR.cpu, sigma = 0.3;
  for (let round = 0; round < 8; round++) {
    const res = [];
    for (const xs of groups) {
      const level = median(xs.map((x) => x.y - ag * x.lg - ac * x.lc));
      for (const x of xs) { x.t = x.y - level; res.push(x.t - ag * x.lg - ac * x.lc); }
    }
    sigma = Math.max(0.1, 1.4826 * median(res.map(Math.abs)));
    const lam = PRIOR.strength;
    let a11 = lam, a12 = 0, a22 = lam, b1 = lam * PRIOR.gpu, b2 = lam * PRIOR.cpu;
    for (const xs of groups) for (const x of xs) {
      const r = (x.t - ag * x.lg - ac * x.lc) / sigma;
      const w = Math.abs(r) <= 1.5 ? 1 : 1.5 / Math.abs(r);
      a11 += w * x.lg * x.lg; a12 += w * x.lg * x.lc; a22 += w * x.lc * x.lc; b1 += w * x.lg * x.t; b2 += w * x.lc * x.t;
    }
    const det = a11 * a22 - a12 * a12;
    if (det > 1e-9) { ag = clamp((b1 * a22 - b2 * a12) / det, 0.2, 1.4); ac = clamp((a11 * b2 - a12 * b1) / det, 0, 1); }
  }
  return { gpu: ag, cpu: ac, sigma, reports: groups.reduce((s, g) => s + g.length, 0) };
}

// How alike a tester's PC is to `me`, 0 to 1.
export function similarity(s, me) {
  let d2 = 0;
  const sq = (v) => { d2 += v * v; };
  sq((s.lg - me.lg) / SCALE.gpu);
  if (s.g.vendor !== me.g.vendor) sq(SCALE.brand);
  sq((s.lv - me.lv) / SCALE.vram);
  if (me.c) sq(s.c ? (s.lc - me.lc) / SCALE.cpu : SCALE.cpuUnknown);
  if (me.lr != null && s.lr != null) sq((s.lr - me.lr) / SCALE.ram);
  if (me.os && s.os && me.os !== s.os) sq(SCALE.os);
  return Math.exp(-d2 / 2);
}

// A tester's frame rate moved to `me`'s card and processor.
const moved = (s, me, hw, v) => v * Math.exp(hw.gpu * (me.lg - s.lg) + (me.c && s.c ? hw.cpu * (me.lc - s.lc) : 0));

// The estimate for one build in one mode. `samples` from readSamples, `me` from machine(), `hw` from fitHardware.
// Options: proofOnly (only reports with a screenshot or log), skip (a sample to leave out, for the backtest), lite
// (only the numbers the backtest needs).
// Where the estimate comes from, nearest first: 'near' (PCs like yours: same card brand, similar speed and memory),
// 'brand' (too few of those: every report on your card brand, moved to your card, the closest counting most),
// 'wide' (nobody on your brand yet: everyone's reports, moved), or 'none' (too few reports at all).
export const BASIS = ['near', 'brand', 'wide'];
export const ENOUGH_NEAR = { weight: 2.5, neff: 3 }; // about 2.5 testers on your exact PC, spread over 3 or more
const FLOOR = 0.1; // in 'brand' and 'wide', every report counts at least this much

export function estimate(samples, me, hw, { proofOnly = false, skip = null, lite = false } = {}) {
  if (!me.g) return { basis: 'none' };
  const pool = [];
  for (const s of samples) {
    if (s === skip || (proofOnly && s.proof < 1)) continue;
    const sim = similarity(s, me);
    pool.push({ s, sim, w: sim });
  }
  const sum = (list) => list.reduce((t, p) => t + p.w, 0);
  const strata = {
    near: pool.filter((p) => p.w >= MIN_SIMILARITY),
    brand: pool.filter((p) => p.s.g.vendor === me.g.vendor).map((p) => ({ ...p, w: FLOOR + p.w })),
    wide: pool.map((p) => ({ ...p, w: FLOOR + p.w })),
  };
  let basis = 'none', tried = null, used = null;
  for (const b of BASIS) {
    const world = strata[b].filter((p) => p.s.inWorld);
    const ok = b === 'near' ? sum(world) >= ENOUGH_NEAR.weight && nEff(world.map((p) => p.w)) >= ENOUGH_NEAR.neff : world.length >= 5;
    if (ok) { basis = b; tried = strata[b]; used = world; break; }
  }
  if (basis === 'none') return { basis, reports: pool.filter((p) => p.s.inWorld).length };
  const fps = used.map((p) => [moved(p.s, me, hw, p.s.fps), p.w]);
  const out = {
    basis,
    fps: wQuantile(fps, 0.5), lo: wQuantile(fps, 0.1), hi: wQuantile(fps, 0.9),
  };
  if (lite) return out;
  const close = used.filter((p) => p.sim >= CLOSE);
  const share = (list, test) => { const t = sum(list); return t ? list.reduce((s, p) => s + (test(p) ? p.w : 0), 0) / t : null; };
  const lows = used.filter((p) => p.s.low).map((p) => [moved(p.s, me, hw, p.s.low), p.w]);
  return {
    ...out,
    p25: wQuantile(fps, 0.25), p75: wQuantile(fps, 0.75),
    low: lows.length >= 3 ? wQuantile(lows, 0.5) : null,
    neff: nEff(used.map((p) => p.w)),
    weight: used.reduce((t, p) => t + p.sim, 0), // how many exact matches the reports are worth together
    reports: used.length, close: close.length,
    exact: close.filter((p) => p.s.g.name === me.g.name).length,
    proof: close.filter((p) => p.s.proof >= 1).length,
    tried: tried.length,
    inWorld: share(tried, (p) => p.s.inWorld),
    vramOut: share(used, (p) => p.s.vramOut), ramOut: share(used, (p) => p.s.ramOut),
    at30: share(fps.map(([v, w]) => ({ v, w })), (p) => p.v >= 30),
    at60: share(fps.map(([v, w]) => ({ v, w })), (p) => p.v >= 60),
    // The reports behind it, for the dot chart: moved fps, similarity, exact card, proof. Strongest first.
    dots: used.map((p) => ({ fps: moved(p.s, me, hw, p.s.fps), raw: p.s.fps, w: p.sim, exact: p.s.g.name === me.g.name, proof: p.s.proof, gpu: p.s.g.name, cpu: p.s.c?.name || null, ram: p.s.ram, os: OS[p.s.os] }))
      .sort((a, b) => b.w - a.w),
  };
}

// How accurate the estimate is for PCs like yours, measured on real reports: each tester with a PC like `me`'s
// (up to `max`, the most alike first) is left out in turn and estimated from the others with their own PC as the
// input. Returns the typical miss (half the testers were closer than this, as a share of their real fps), how often
// the guess was within 20%, how often the likely range held their real result, and whether guesses lean high.
// When fewer than `minNear` testers have a PC like yours, it tests on everyone in this build and mode instead.
export function backtest(samples, me, hw, { proofOnly = false, max = 80, minNear = 8 } = {}) {
  if (!me.g) return null;
  const world = samples.filter((s) => s.inWorld && (!proofOnly || s.proof >= 1)).map((s) => ({ s, w: similarity(s, me) }));
  let scope = 'near';
  let targets = world.filter((p) => p.w >= CLOSE);
  if (targets.length < minNear) { scope = 'build'; targets = world; }
  targets = targets.sort((a, b) => b.w - a.w).slice(0, max);
  const misses = [], logErr = [];
  let within20 = 0, inRange = 0, n = 0;
  for (const { s } of targets) {
    const e = estimate(samples, s, hw, { proofOnly, skip: s, lite: true });
    if (e.basis === 'none' || !(e.fps > 0)) continue;
    n++;
    const ratio = e.fps / s.fps;
    misses.push(Math.abs(ratio - 1));
    logErr.push(Math.log(ratio));
    if (Math.abs(ratio - 1) <= 0.2) within20++;
    if (s.fps >= e.lo && s.fps <= e.hi) inRange++;
  }
  if (n < 5) return { scope, n, enough: false };
  return {
    scope, n, enough: true,
    miss: median(misses), // a share: 0.18 = typically 18% off
    within20: within20 / n,
    inRange: inRange / n,
    lean: Math.exp(median(logErr)) - 1, // + guesses run high, - low
    errors: logErr, // for pooling across builds
  };
}

// High, medium or low confidence, from how many reports are behind the estimate and how it did in the backtest.
export function confidence(est, test) {
  if (!est || est.basis === 'none') return null;
  const miss = test?.enough ? test.miss : 0.5;
  if (est.basis === 'near' && est.weight >= 10 && est.neff >= 12 && test?.enough && test.scope === 'near' && miss <= 0.2) return 'high';
  if (est.basis === 'near' && est.weight >= 4 && est.neff >= 5 && miss <= 0.35) return 'medium';
  return 'low';
}

// Pools backtests from several builds into one figure for the page header.
export function pooled(tests) {
  const ok = tests.filter((t) => t?.enough);
  const errs = ok.flatMap((t) => t.errors);
  if (errs.length < 5) return null;
  const n = ok.reduce((s, t) => s + t.n, 0);
  return {
    n, builds: ok.length, near: ok.every((t) => t.scope === 'near'),
    miss: median(errs.map((e) => Math.abs(Math.exp(e) - 1))),
    within20: errs.filter((e) => Math.abs(Math.exp(e) - 1) <= 0.2).length / errs.length,
    inRange: ok.reduce((s, t) => s + t.inRange * t.n, 0) / n,
  };
}
