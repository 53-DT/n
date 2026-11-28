// Watched state and playback progress of video files, per server and path.
// Stored in localStorage: nf.watched = { "conn|/path": timestamp },
// nf.pos = { "conn|/path": { s: seconds, d: duration, at: timestamp } } (resume points, kept by the player).
const KEY = 'nf.watched';
const POS = 'nf.pos';
const MAX = 5000;

function load(k) { try { return JSON.parse(localStorage.getItem(k) || '{}') || {}; } catch (e) { return {}; } }
function save(k, v) { try { localStorage.setItem(k, JSON.stringify(v)); } catch (e) { /* storage full */ } }

let cache = null;
function all() { if (!cache) cache = load(KEY); return cache; }

export function isWatched(c, path) { return !!all()[c + '|' + path]; }

export function setWatched(c, paths, on) {
  const w = all();
  const pos = load(POS);
  for (const p of [].concat(paths)) {
    const k = c + '|' + p;
    if (on) w[k] = Date.now(); else delete w[k];
    delete pos[k]; // watched or reset: no resume point either way
  }
  const keys = Object.keys(w);
  if (keys.length > MAX) keys.sort((a, b) => w[a] - w[b]).slice(0, keys.length - MAX).forEach((k) => delete w[k]);
  save(KEY, w);
  save(POS, pos);
}

// 0..1 for a started but unfinished video, 0 otherwise.
let posCache = null, posAt = 0;
export function progress(c, path) {
  if (!posCache || Date.now() - posAt > 2000) { posCache = load(POS); posAt = Date.now(); }
  const p = posCache[c + '|' + path];
  return p && p.d ? Math.min(1, p.s / p.d) : 0;
}

export function clearAll() { cache = {}; save(KEY, {}); }
