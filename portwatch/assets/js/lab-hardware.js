// PortWatch Lab hardware tables, shared by the Lab form, the Lab API and the scoring engine.
// Dependency-free, so it runs unchanged in browsers, Cloudflare Functions and Node.
//
// Each index is a rough relative performance figure, reference = 100 (RTX 4070 for graphics cards,
// Ryzen 7 7700X for processors), from published raster and gaming benchmark averages. They only need
// to be roughly right: the engine learns a correction for every card that gets enough reports
// (lab-engine.js, "learned card corrections"), so a wrong entry here fixes itself as data comes in.

export const GPUS = [
  // NVIDIA
  ['RTX 5090', 'NVIDIA', 32, 260], ['RTX 4090', 'NVIDIA', 24, 205], ['RTX 5080', 'NVIDIA', 16, 165],
  ['RTX 4080 Super', 'NVIDIA', 16, 155], ['RTX 4080', 'NVIDIA', 16, 150], ['RTX 5070 Ti', 'NVIDIA', 16, 145],
  ['RTX 4070 Ti Super', 'NVIDIA', 16, 135], ['RTX 4070 Ti', 'NVIDIA', 12, 122], ['RTX 5070', 'NVIDIA', 12, 117],
  ['RTX 4070 Super', 'NVIDIA', 12, 115], ['RTX 3090 Ti', 'NVIDIA', 24, 118], ['RTX 3090', 'NVIDIA', 24, 105],
  ['RTX 3080 Ti', 'NVIDIA', 12, 103], ['RTX 4070', 'NVIDIA', 12, 100], ['RTX 3080 12GB', 'NVIDIA', 12, 98],
  ['RTX 3080', 'NVIDIA', 10, 93], ['RTX 5060 Ti 16GB', 'NVIDIA', 16, 82], ['RTX 5060 Ti 8GB', 'NVIDIA', 8, 80],
  ['RTX 3070 Ti', 'NVIDIA', 8, 78], ['RTX 3070', 'NVIDIA', 8, 73], ['RTX 4060 Ti 16GB', 'NVIDIA', 16, 72],
  ['RTX 4060 Ti 8GB', 'NVIDIA', 8, 71], ['RTX 2080 Ti', 'NVIDIA', 11, 70], ['RTX 5060', 'NVIDIA', 8, 70],
  ['RTX 3060 Ti', 'NVIDIA', 8, 65], ['RTX 2080 Super', 'NVIDIA', 8, 60], ['RTX 4060', 'NVIDIA', 8, 58],
  ['RTX 2080', 'NVIDIA', 8, 56], ['RTX 2070 Super', 'NVIDIA', 8, 52], ['RTX 3060 12GB', 'NVIDIA', 12, 48],
  ['RTX 3060 8GB', 'NVIDIA', 8, 44], ['RTX 2070', 'NVIDIA', 8, 46], ['GTX 1080 Ti', 'NVIDIA', 11, 45],
  ['RTX 2060 Super', 'NVIDIA', 8, 43], ['RTX 2060', 'NVIDIA', 6, 37], ['GTX 1080', 'NVIDIA', 8, 36],
  ['RTX 3050', 'NVIDIA', 8, 32], ['GTX 1660 Super', 'NVIDIA', 6, 30], ['GTX 1660 Ti', 'NVIDIA', 6, 30],
  ['GTX 1070', 'NVIDIA', 8, 29], ['GTX 1660', 'NVIDIA', 6, 27], ['GTX 1060 6GB', 'NVIDIA', 6, 21],
  ['GTX 1650', 'NVIDIA', 4, 17], ['GTX 750 Ti', 'NVIDIA', 2, 8], ['GT 1030', 'NVIDIA', 2, 6],
  // Added 2026-12-02 from the owner's list of testers' PCs
  ['GTX 1060 3GB', 'NVIDIA', 3, 19], ['GTX 1050 Ti', 'NVIDIA', 4, 14], ['GTX 1050', 'NVIDIA', 2, 12], ['GT 710', 'NVIDIA', 2, 2],
  // NVIDIA workstation
  ['RTX PRO 6000', 'NVIDIA', 96, 270], ['Quadro RTX 4000', 'NVIDIA', 8, 45],
  // RTX PRO 4500 Blackwell (added 2026-11-30, owner's list): the RTX 5080's chip at 200 W, so about an RTX 5070 Ti
  ['RTX PRO 4500 Blackwell', 'NVIDIA', 32, 140],
  // RTX PRO 4000 Blackwell (added 2026-12-10, owner's list): a cut-down RTX 5080 chip at 140 W with 24 GB, about an RTX 5070
  ['RTX PRO 4000 Blackwell', 'NVIDIA', 24, 112],
  // NVIDIA laptops (added 2026-11-30 from testers' PCs; laptop chips run well below the desktop card of the same name)
  ['RTX 5090 Laptop', 'NVIDIA', 24, 118], ['RTX 4090 Laptop', 'NVIDIA', 16, 105], ['RTX 5080 Laptop', 'NVIDIA', 16, 103],
  ['RTX 4080 Laptop', 'NVIDIA', 12, 90], ['RTX 5070 Ti Laptop', 'NVIDIA', 12, 88], ['RTX 3080 Ti Laptop', 'NVIDIA', 16, 70],
  ['RTX 5070 Laptop', 'NVIDIA', 8, 68], ['RTX 3080 Laptop 16GB', 'NVIDIA', 16, 64], ['RTX 3080 Laptop 8GB', 'NVIDIA', 8, 62],
  ['RTX 4070 Laptop', 'NVIDIA', 8, 62], ['RTX 5060 Laptop', 'NVIDIA', 8, 58], ['RTX 3070 Ti Laptop', 'NVIDIA', 8, 58],
  ['RTX 3070 Laptop', 'NVIDIA', 8, 54], ['RTX 4060 Laptop', 'NVIDIA', 8, 52], ['RTX 5050 Laptop', 'NVIDIA', 8, 46],
  ['RTX 2000 Ada Laptop', 'NVIDIA', 8, 44], ['RTX 3060 Laptop', 'NVIDIA', 6, 42], ['RTX 4050 Laptop', 'NVIDIA', 6, 41],
  ['RTX 3050 Laptop', 'NVIDIA', 4, 25], ['RTX 2050 Laptop', 'NVIDIA', 4, 18],
  // Added 2026-12-02 from the owner's list
  ['RTX 2070 Laptop', 'NVIDIA', 8, 38], ['GTX 960M', 'NVIDIA', 2, 9],
  // AMD
  ['RX 7900 XTX', 'AMD', 24, 155], ['RX 9070 XT', 'AMD', 16, 140], ['RX 7900 XT', 'AMD', 20, 132],
  ['RX 9070', 'AMD', 16, 125], ['RX 7900 GRE', 'AMD', 16, 112], ['RX 6950 XT', 'AMD', 16, 110],
  ['RX 7800 XT', 'AMD', 16, 103], ['RX 6900 XT', 'AMD', 16, 102], ['RX 6800 XT', 'AMD', 16, 96],
  ['RX 7700 XT', 'AMD', 12, 88], ['RX 6800', 'AMD', 16, 83], ['RX 9060 XT 16GB', 'AMD', 16, 80],
  ['RX 9060 XT 8GB', 'AMD', 8, 77], ['RX 6750 XT', 'AMD', 12, 70], ['RX 6700 XT', 'AMD', 12, 66],
  ['RX 7600 XT', 'AMD', 16, 60], ['RX 6700', 'AMD', 10, 60], ['RX 7600', 'AMD', 8, 57],
  ['RX 6650 XT', 'AMD', 8, 56], ['RX 6600 XT', 'AMD', 8, 53], ['RX 5700 XT', 'AMD', 8, 50],
  ['RX 6600', 'AMD', 8, 46], ['RX 5700', 'AMD', 8, 45], ['RX 5600 XT', 'AMD', 6, 40],
  ['RX 6500 XT', 'AMD', 4, 22], ['RX 580', 'AMD', 8, 20], ['RX 9070 GRE', 'AMD', 12, 112],
  // Added 2026-12-02 from the owner's list. The Radeon AI PRO R9700 is a workstation card: the RX 9070 XT's full chip
  // with 32 GB, clocked a little lower. The plain RX 6500 is a cut-down, lower-clocked RX 6500 XT.
  ['Radeon AI PRO R9700', 'AMD', 32, 135], ['RX 6500', 'AMD', 4, 18],
  // Built into the Ryzen AI Max+ 395; its video memory is a share of system RAM (32 GB is a common setting)
  ['Radeon 8060S', 'AMD', 32, 58],
  // Intel
  ['Arc B580', 'Intel', 12, 62], ['Arc B570', 'Intel', 10, 53], ['Arc A770', 'Intel', 16, 52],
  ['Arc A750', 'Intel', 8, 47], ['Arc A580', 'Intel', 8, 41], ['Arc A380', 'Intel', 6, 18],
].map(([name, vendor, vram, index]) => ({ name, vendor, vram, index }));

export const CPUS = [
  ['Ryzen 7 9800X3D', 135], ['Ryzen 9 9950X3D', 135], ['Ryzen 9 7950X3D', 128], ['Ryzen 7 7800X3D', 125],
  ['Ryzen 9 9950X', 115], ['Ryzen 9 9900X', 110], ['Ryzen 9 7950X', 110], ['Ryzen 7 9700X', 105],
  ['Ryzen 9 7900X', 105], ['Ryzen 5 9600X', 98], ['Ryzen 7 7700X', 100], ['Ryzen 7 7700', 97],
  ['Ryzen 7 5800X3D', 98], ['Ryzen 5 7600X', 93], ['Ryzen 5 7600', 90], ['Ryzen 9 5950X', 85],
  ['Ryzen 9 5900X', 84], ['Ryzen 7 5800X', 80], ['Ryzen 7 5700X', 77], ['Ryzen 5 5600X', 74],
  ['Ryzen 5 5600', 72], ['Ryzen 5 5500', 62], ['Ryzen 7 3700X', 62], ['Ryzen 5 3600', 58], ['Ryzen 5 2600', 45],
  // Added 2026-11-30 from testers' PCs
  ['Ryzen 7 9850X3D', 138], ['Ryzen 5 7600X3D', 118], ['Ryzen 7 5700X3D', 92], ['Ryzen 5 7500F', 88], ['Ryzen 7 8700F', 86],
  ['Ryzen 9 5900XT', 85], ['Ryzen 7 5800XT', 82], ['Ryzen 5 8400F', 80], ['Ryzen 7 5700', 70], ['Ryzen 7 5700G', 68],
  ['Ryzen 9 3950X', 66], ['Ryzen 9 3900X', 64], ['Ryzen 7 3800X', 64], ['Ryzen 5 4600G', 56], ['Ryzen 5 4500', 55],
  ['Ryzen 5 1600', 38], ['Threadripper Pro 9995WX', 100],
  // Added 2026-12-10: Threadripper 3970X is 32 Zen 2 cores; it games a little below a Ryzen 9 3950X
  ['Threadripper 3970X', 60],
  // AMD laptops and handheld-class chips
  ['Ryzen AI Max+ 395', 92], ['Ryzen 7 260', 80], ['Ryzen 9 5900HX', 70], ['Ryzen 7 6800H', 70], ['Ryzen 7 7435HS', 65],
  ['Ryzen 5 7235H', 58],
  ['Core i9-14900K', 112], ['Core i9-13900K', 110], ['Core Ultra 9 285K', 108], ['Core i7-14700K', 108],
  ['Core i7-13700K', 104], ['Core Ultra 7 265K', 102], ['Core i5-14600K', 100], ['Core i5-13600K', 97],
  ['Core i9-12900K', 95], ['Core Ultra 5 245K', 92], ['Core i7-12700K', 90], ['Core i5-12600K', 86],
  ['Core i5-13400F', 80], ['Core i5-12400F', 75], ['Core i7-11700K', 72], ['Core i9-10900K', 70],
  ['Core i7-10700K', 66], ['Core i5-11400F', 62], ['Core i7-9700K', 60], ['Core i5-10400F', 57],
  ['Core i5-9600K', 52], ['Core i7-8700K', 52],
  // Added 2026-11-30 from testers' PCs: the F and KF versions (no built-in graphics) game like the K or plain chip
  ['Core i9-14900KF', 112], ['Core i9-13900KF', 110], ['Core i7-14700KF', 108], ['Core i7-14700F', 104], ['Core i7-13700KF', 104],
  ['Core i5-14600KF', 100], ['Core i7-13700F', 98], ['Core i5-13600KF', 97], ['Core i5-14600', 92], ['Core Ultra 5 245KF', 92],
  ['Core i5-14400F', 82], ['Core i9-11900K', 75], ['Core i9-11900KF', 75], ['Core i3-12100F', 65], ['Core i9-9900K', 64],
  ['Core i5-10600K', 58], ['Core i7-8700', 50], ['Core i5-11400T', 50], ['Core i5-9400F', 48], ['Core i5-4590', 30],
  ['Core i5-4460', 28], ['Celeron N4020', 6],
  // Intel laptops
  ['Core Ultra 9 275HX', 100], ['Core Ultra 7 255HX', 96], ['Core i7-14700HX', 92], ['Core i7-13850HX', 90],
  ['Core i7-13645HX', 85], ['Core i7-13620H', 72], ['Core i5-12500H', 68], ['Core i5-12450H', 62],
  // Added 2026-11-30 from the owner's list of testers' PCs
  ['Ryzen 5 5500X3D', 84], ['Ryzen 5 5600G', 64], ['Ryzen 9 5900HS', 66], ['Core i7-12650H', 69], ['Core i7-10700F', 62],
  ['Core i7-7700K', 44],
  // A 24-core server chip: many cores, but gaming runs on a few at 3.9 GHz with server-class latency
  ['Xeon Platinum 8268', 45],
  // Added 2026-12-02 from the owner's list of testers' PCs. The plain, F and KF versions game like the K chip of the
  // same number; the 7900X3D and 9900X3D have the extra cache on only one of their two core groups.
  ['Ryzen 9 9900X3D', 128], ['Ryzen 9 7900X3D', 115], ['Ryzen 7 8700G', 86], ['Ryzen 5 3600X', 60],
  ['Core i9-14900KS', 114], ['Core i7-14700', 104], ['Core i5-13600', 92], ['Core i7-12700KF', 90], ['Core i7-12700', 87],
  ['Core i7-12700F', 87], ['Core i5-12600KF', 86], ['Core Ultra 5 225F', 84], ['Core i5-12400', 75], ['Core i5-11600K', 67],
  ['Core i7-10700KF', 66], ['Core i5-11400', 62], ['Core i5-8600K', 49], ['Core i3-9100F', 38], ['Core i7-4790K', 36],
  // Laptops (the 7445HS has 2 full Zen 4 cores and 4 compact ones; the AI 7 350 has 4 full Zen 5 cores and 4 compact)
  ['Ryzen 9 7940HX', 96], ['Ryzen AI 7 350', 78], ['Ryzen 7 5800H', 65], ['Ryzen 5 7535HS', 63], ['Ryzen 7 7445HS', 62],
  ['Ryzen 7 5800HS', 62], ['Ryzen 5 5600H', 60], ['Core i9-13900HX', 95], ['Core i7-13650HX', 85], ['Core i7-12700H', 70],
  ['Core Ultra 7 155H', 68], ['Core i9-11900H', 62], ['Core i5-11300H', 50], ['Core i7-9750H', 46], ['Core i7-4720HQ', 26],
  // 14-core server chips from 2014-16: plenty of cores, but only 3.3-3.6 GHz on Haswell/Broadwell cores
  ['Xeon E5-2697 v3', 32], ['Xeon E5-2680 v4', 32],
].map(([name, index]) => ({ name, index }));

const norm = (s) => String(s || '').toLowerCase().replace(/nvidia|geforce|amd|radeon|intel\(r\)|intel|\(tm\)|\(r\)|graphics|processor|\d+-core|cpu|@.*$/g, ' ').replace(/[^a-z0-9]+/g, ' ').trim();
const GPU_BY = new Map(GPUS.map((g) => [norm(g.name), g]));
const CPU_BY = new Map(CPUS.map((c) => [norm(c.name), c]));

export const findGpu = (name) => GPU_BY.get(norm(name)) || null;
export const findCpu = (name) => CPU_BY.get(norm(name)) || null;

// Best guess at a listed card from free text (a dxdiag "Card name" line, say). Picks the longest listed
// name contained in the text, so "RTX 4070 Ti Super" beats "RTX 4070". A memory size in a listed name ("GTX 1060 3GB")
// counts when the text has it too; otherwise an exact name ("RTX 3080") beats a sized one ("RTX 3080 12GB"), and
// then the first listed size wins. Null when nothing matches.
function guess(list, text) {
  const t = ` ${norm(text)} `;
  let best = null, bestLen = 0;
  for (const item of list) {
    const full = norm(item.name), n = full.replace(/ \d+gb$/, '');
    const len = t.includes(` ${full} `) ? full.length + 0.5 : t.includes(` ${n} `) ? n.length : 0;
    if (len > bestLen) { best = item; bestLen = len; }
  }
  return best;
}
export const guessGpu = (text) => guess(GPUS, text);
export const guessCpu = (text) => guess(CPUS, text);

// Fills the specs form from a DxDiag text report (Win+R, dxdiag, "Save All Information").
// Runs in the browser, so the file never leaves the tester's PC: it also holds the machine name and other
// details we don't want. It's a convenience, not proof: anyone can edit a text file, and the engine doesn't trust it more.
export function parseDxDiag(text) {
  const line = (label) => (text.match(new RegExp(`^\\s*${label}:\\s*(.+)$`, 'mi')) || [])[1]?.trim() || '';
  const card = line('Card name');
  const cpu = line('Processor');
  const memMb = parseFloat((line('Memory').match(/([\d.,]+)\s*MB/i) || [])[1]?.replace(/[.,](?=\d{3})/g, '') || '');
  const vramMb = parseFloat((line('Dedicated Memory').match(/([\d.,]+)\s*MB/i) || [])[1]?.replace(/[.,](?=\d{3})/g, '') || '');
  const os = line('Operating System');
  return {
    gpu: guessGpu(card)?.name || null, gpuText: card,
    cpu: guessCpu(cpu)?.name || null, cpuText: cpu,
    ram: memMb ? Math.round(memMb / 1024) : null,
    vram: vramMb ? Math.round(vramMb / 1024) : null,
    os: /windows 11/i.test(os) ? 'Windows 11' : /windows 10/i.test(os) ? 'Windows 10' : os ? 'Other' : null,
  };
}

// ---------- frame-time logs ----------
// Since 2026-12-01 the browser only reads the file: it sends each frame's time to the Lab API, which works every
// number out again itself (frameStats), so a log can't be stood in for by typed or copied numbers. Until then the
// browser sent its own summary and the API took it on trust. A log counts as evidence from LOG_RULE's frames and
// seconds; maxFrames caps what's sent (over 2.5 hours at 20 fps).
export const LOG_RULE = { minFrames: 300, minSeconds: 60, maxFrames: 200000 };

// The numbers the engine needs, from frame times in milliseconds: average fps, 1% low, how long the capture ran,
// the spread of frame times (a real game's frame times wobble; a made-up log tends to be suspiciously smooth) and
// the share of generated frames. `kinds` has one letter per frame where the log says what made it: 'a' the game,
// 'g' frame generation, '?' not said. Runs in the browser and in the Lab API, which trusts only its own run.
export function frameStats(times, kinds = '') {
  const n = times.length;
  if (!n) return null;
  const totalMs = times.reduce((a, b) => a + b, 0);
  const sorted = [...times].sort((a, b) => b - a);
  const worst = sorted.slice(0, Math.max(1, Math.floor(n / 100)));
  const mean = totalMs / n;
  const sd = Math.sqrt(times.reduce((a, b) => a + (b - mean) ** 2, 0) / n);
  const said = (kinds.match(/[ag]/g) || []).length;
  const made = (kinds.match(/g/g) || []).length;
  return {
    frames: n,
    seconds: Math.round(totalMs / 100) / 10,
    avg: Math.round((1000 * n / totalMs) * 10) / 10,
    low1: Math.round((1000 * worst.length / worst.reduce((a, b) => a + b, 0)) * 10) / 10,
    cov: Math.round((sd / mean) * 1000) / 1000,
    generated: said ? Math.round((made / said) * 1000) / 1000 : 0,
  };
}

// Reads a frame-time log from PresentMon (CSV), CapFrameX (JSON) or OCAT (CSV) in the browser. Returns
// frameStats' numbers plus `app` (the game process), `times` (each frame, to 0.01 ms: what the API is sent) and
// `kinds`. PresentMon 2's FrameType column marks frames that frame generation made up (AMD AFMF, Intel XeSS-FG
// and others); the engine refuses a log where they're more than 1%. Not every kind of frame generation is
// marked, so the "no frame generation" rule still rests on the tester.
export function parseFrameLog(text, fileName = '') {
  const times = [];
  let kinds = '';
  let app = '';
  const add = (v, kind = '?') => {
    v = Number(v);
    if (Number.isFinite(v) && v > 0 && v < 5000 && times.length < LOG_RULE.maxFrames) { times.push(Math.round(v * 100) / 100); kinds += kind; }
  };
  const trimmed = text.trim();
  if (parseBenchmarkSummary(trimmed)) throw new Error('This is MSI Afterburner\'s benchmark summary, not a frame-time log.');
  if (trimmed.startsWith('{')) {
    const j = JSON.parse(trimmed);
    const run = j.Runs?.[0]?.CaptureData || j.CaptureData || {};
    for (const v of run.MsBetweenPresents || run.FrameTimes || []) add(v);
    app = j.Info?.ProcessName || j.Info?.GameName || '';
  } else {
    const rows = trimmed.split(/\r?\n/);
    const head = rows[0].split(',').map((h) => h.trim());
    const col = ['MsBetweenPresents', 'FrameTime', 'MsBetweenDisplayChange', 'msBetweenPresents'].map((h) => head.indexOf(h)).find((i) => i >= 0);
    const appCol = head.findIndex((h) => /^application$/i.test(h) || /^processname$/i.test(h));
    const typeCol = head.findIndex((h) => /^frametype$/i.test(h));
    if (col == null || col < 0) throw new Error('This file has no frame times in it (no MsBetweenPresents or FrameTime column). Record a log with PresentMon, CapFrameX or OCAT.');
    for (let i = 1; i < rows.length; i++) {
      const cells = rows[i].split(',');
      const type = typeCol >= 0 ? (cells[typeCol] || '').trim() : '';
      add(parseFloat(cells[col]), !type ? '?' : /^(application|notset|unspecified)$/i.test(type) ? 'a' : 'g');
      if (!app && appCol >= 0 && cells[appCol]) app = cells[appCol].trim();
    }
  }
  if (times.length < LOG_RULE.minFrames) throw new Error(`This log has fewer than ${LOG_RULE.minFrames} frames. Capture at least a minute of play.`);
  return { app: app || fileName, ...frameStats(times, kinds), times, kinds };
}

// MSI Afterburner's benchmark file (Benchmark.txt), which a tester sent as a log on 2026-12-01:
//   01-12-2026, 02:59:39 victory.exe benchmark completed, 9041 frames rendered in 661.063 s
//                        Average framerate  :   13.6 FPS
//                        Minimum framerate  :    7.7 FPS
//                        Maximum framerate  :   23.3 FPS
//                        1% low framerate   :    7.2 FPS
//                        0.1% low framerate :    4.7 FPS
// It's a summary: totals, not each frame, so it's typed numbers in a file and can't be a frame-time log. The form
// fills the frame rates in from it. Afterburner adds a block per run, so the last one is the newest. null if the
// text isn't one.
export function parseBenchmarkSummary(text) {
  const blocks = String(text || '').split(/\r?\n(?=[^\n]*benchmark completed)/i).filter((b) => /benchmark completed/i.test(b));
  const b = blocks[blocks.length - 1];
  if (!b) return null;
  const head = b.match(/,\s*\d{1,2}:\d{2}:\d{2}\s+(.*?)\s+benchmark completed,\s*(\d+)\s+frames rendered in\s+([\d.]+)\s*s/i);
  const fps = (name) => { const m = b.match(new RegExp(`${name} framerate\\s*:\\s*([\\d.]+)`, 'i')); return m ? +m[1] : null; };
  const avg = fps('Average');
  if (!head || avg == null) return null;
  return { source: 'MSI Afterburner', app: head[1], frames: +head[2], seconds: +head[3], avg, min: fps('Minimum'), max: fps('Maximum'), low1: fps('1% low') };
}

// Fingerprints of a log's frames, so one recording can't back two reports, even trimmed or joined to another
// (the Lab API keeps them, one row each). A fingerprint is the SHA-256 of a run of 64 frame times (0.01 ms): two
// real recordings never share one. The runs are the 16 with the smallest cheap hash, chosen by content, not by
// position, so cutting the start off a log keeps most of them. Runs with fewer than 8 different times (a game
// locked to a frame cap can repeat the same time for a while) aren't used: two honest logs could share those.
export async function framePrints(times, { run = 64, keep = 16 } = {}) {
  const t = times.map((v) => Math.round(v * 100));
  const picks = [];
  for (let i = 0; i + run <= t.length; i++) {
    let h = 2166136261;
    for (let j = i; j < i + run; j++) h = Math.imul(h ^ t[j], 16777619) >>> 0;
    picks.push([h, i]);
  }
  picks.sort((a, b) => a[0] - b[0]);
  const out = new Set();
  for (const [, i] of picks) {
    if (out.size >= keep) break;
    const slice = t.slice(i, i + run);
    if (new Set(slice).size < 8) continue;
    const digest = await crypto.subtle.digest('SHA-256', new TextEncoder().encode(slice.join(',')));
    out.add([...new Uint8Array(digest).slice(0, 12)].map((x) => x.toString(16).padStart(2, '0')).join(''));
  }
  return [...out];
}
