// Blu-ray image subtitles (PGS / HDMV presentation graphics), drawn on a canvas.
// In Matroska each block holds one display set: segments of [type, size(2), data].

const PDS = 0x14, ODS = 0x15, PCS = 0x16;

function u16(b, o) { return (b[o] << 8) | b[o + 1]; }

function b64(s) {
  const bin = atob(s);
  const out = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
  return out;
}

// YCbCr (BT.709, limited range) -> packed RGBA in a Uint32 (little-endian ABGR).
function ycc(y, cr, cb, a) {
  const yy = 1.164 * (y - 16);
  const clamp = (v) => (v < 0 ? 0 : v > 255 ? 255 : v | 0);
  const r = clamp(yy + 1.793 * (cr - 128));
  const g = clamp(yy - 0.213 * (cb - 128) - 0.533 * (cr - 128));
  const bl = clamp(yy + 2.112 * (cb - 128));
  return ((a << 24) | (bl << 16) | (g << 8) | r) >>> 0;
}

function parseSet(bytes) {
  const set = { w: 0, h: 0, state: 0, paletteId: 0, paletteOnly: false, comps: [], palettes: [], objects: [] };
  let o = 0;
  while (o + 3 <= bytes.length) {
    const type = bytes[o], size = u16(bytes, o + 1), d = o + 3;
    if (d + size > bytes.length) break;
    if (type === PCS && size >= 11) {
      set.w = u16(bytes, d); set.h = u16(bytes, d + 2);
      set.state = bytes[d + 7];
      set.paletteOnly = bytes[d + 8] === 0x80;
      set.paletteId = bytes[d + 9];
      const n = bytes[d + 10];
      let p = d + 11;
      for (let i = 0; i < n && p + 8 <= d + size; i++) {
        const c = { id: u16(bytes, p), flags: bytes[p + 3], x: u16(bytes, p + 4), y: u16(bytes, p + 6) };
        p += 8;
        if (c.flags & 0x80) { c.crop = { x: u16(bytes, p), y: u16(bytes, p + 2), w: u16(bytes, p + 4), h: u16(bytes, p + 6) }; p += 8; }
        set.comps.push(c);
      }
    } else if (type === PDS && size >= 2) {
      const pal = { id: bytes[d], entries: [] };
      for (let p = d + 2; p + 5 <= d + size; p += 5) pal.entries.push([bytes[p], bytes[p + 1], bytes[p + 2], bytes[p + 3], bytes[p + 4]]);
      set.palettes.push(pal);
    } else if (type === ODS && size >= 4) {
      const id = u16(bytes, d), seq = bytes[d + 3];
      if (seq & 0x80) {
        set.objects.push({ id, w: u16(bytes, d + 7), h: u16(bytes, d + 9), parts: [bytes.subarray(d + 11, d + size)], last: !!(seq & 0x40) });
      } else {
        const obj = set.objects.filter((x) => x.id === id).pop();
        if (obj) { obj.parts.push(bytes.subarray(d + 4, d + size)); obj.last = !!(seq & 0x40); }
      }
    }
    o = d + size;
  }
  return set;
}

function joinParts(parts) {
  if (parts.length === 1) return parts[0];
  let n = 0;
  parts.forEach((p) => { n += p.length; });
  const out = new Uint8Array(n);
  let o = 0;
  parts.forEach((p) => { out.set(p, o); o += p.length; });
  return out;
}

// Run-length decoding into palette indexes.
function decodeRle(data, w, h) {
  const px = new Uint8Array(w * h);
  let i = 0, x = 0, y = 0;
  while (i < data.length && y < h) {
    let color = data[i++], run = 1;
    if (color === 0) {
      const f = data[i++];
      if (f === 0) { x = 0; y++; continue; }
      run = f & 0x3f;
      if (f & 0x40) run = (run << 8) | data[i++];
      color = f & 0x80 ? data[i++] : 0;
    }
    const start = y * w + x;
    const end = Math.min(start + run, y * w + w);
    if (color) px.fill(color, start, end);
    x += run;
  }
  return px;
}

// Keeps all display sets of a track and draws the one active at time t (ms).
export function PgsTrack() {
  this.sets = []; // { s, e, raw (base64), set (parsed) }
  this.sorted = true;
}

PgsTrack.prototype.add = function (item) {
  const last = this.sets[this.sets.length - 1];
  if (last && item.s < last.s) this.sorted = false;
  this.sets.push({ s: item.s, e: item.e, raw: item.pgs, set: null });
};

PgsTrack.prototype._parsed = function (i) {
  const x = this.sets[i];
  if (!x.set) { x.set = parseSet(b64(x.raw)); x.raw = null; }
  return x.set;
};

PgsTrack.prototype._index = function (t) {
  if (!this.sorted) { this.sets.sort((a, b) => a.s - b.s); this.sorted = true; }
  let lo = 0, hi = this.sets.length - 1, r = -1;
  while (lo <= hi) {
    const m = (lo + hi) >> 1;
    if (this.sets[m].s <= t) { r = m; lo = m + 1; } else hi = m - 1;
  }
  return r;
};

// Index of the set to show at t, or -1.
PgsTrack.prototype.activeAt = function (t) {
  const i = this._index(t);
  if (i < 0) return -1;
  const x = this.sets[i];
  if (x.e >= 0 && t >= x.e) return -1;
  return this._parsed(i).comps.length ? i : -1;
};

// Draws set i on the canvas, using objects/palettes from earlier sets of the same epoch.
PgsTrack.prototype.draw = function (i, canvas) {
  const set = this._parsed(i);
  const palettes = {}, objects = {};
  // Walk back to the start of the epoch (composition state 0x80) or at most 30 sets.
  let from = i;
  while (from > 0 && i - from < 30 && !(this._parsed(from).state & 0x80)) from--;
  for (let k = from; k <= i; k++) {
    const s = this._parsed(k);
    s.palettes.forEach((p) => { palettes[p.id] = p; });
    s.objects.forEach((o) => { if (o.last) objects[o.id] = o; });
  }
  if (canvas.width !== set.w || canvas.height !== set.h) { canvas.width = set.w || 1920; canvas.height = set.h || 1080; }
  const ctx = canvas.getContext('2d');
  ctx.clearRect(0, 0, canvas.width, canvas.height);
  const pal = palettes[set.paletteId];
  if (!pal) return;
  const lut = new Uint32Array(256);
  pal.entries.forEach((e) => { lut[e[0]] = ycc(e[1], e[2], e[3], e[4]); });
  set.comps.forEach((c) => {
    const obj = objects[c.id];
    if (!obj || !obj.w || !obj.h) return;
    if (!obj.px) obj.px = decodeRle(joinParts(obj.parts), obj.w, obj.h);
    const img = ctx.createImageData(obj.w, obj.h);
    const out = new Uint32Array(img.data.buffer);
    for (let p = 0; p < obj.px.length; p++) out[p] = lut[obj.px[p]];
    if (c.crop) ctx.putImageData(img, c.x - c.crop.x, c.y - c.crop.y, c.crop.x, c.crop.y, c.crop.w, c.crop.h);
    else ctx.putImageData(img, c.x, c.y);
  });
};

export const _test = { parseSet, decodeRle, ycc };
