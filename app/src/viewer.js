// Photo slideshow viewer and plain-text viewer.
import { api, fileUrl } from './api';
import { t, num, errText } from './i18n';
import { K, push, pop, h, esc, isBack, menu } from './ui';
import * as settings from './settings';

// Zoom: "fit" and "fill" follow the screen, "actual" is 100 %, "free" is any
// scale reached with zoom in/out. Fit/fill/actual stay selected for the next
// photo; a free zoom goes back to fit.
const W = 1920, H = 1080;
const STEP = 1.25, MAX_SCALE = 8;

function chZoomEnabled() {
  return settings.get('chZoom');
}

export function openPhotos(opts) {
  const list = opts.items;
  let index = opts.index || 0;
  const el = h('<div class="viewer"><div class="stage"><img alt="" draggable="false"></div><div class="center"><div class="spinner"></div></div>' +
    '<div class="zoom-badge" hidden></div><div class="cap"><span></span><span></span></div></div>');
  const img = el.querySelector('img');
  const spin = el.querySelector('.center');
  const cap = el.querySelector('.cap');
  const badge = el.querySelector('.zoom-badge');
  let capTimer = null, slideTimer = null, badgeTimer = null, preload = null;
  let nw = 0, nh = 0, mode = settings.get('photoZoom') === 'fill' ? 'fill' : 'fit', scale = 1, x = 0, y = 0;

  const fitScale = () => Math.min(W / nw, H / nh);
  const fillScale = () => Math.max(W / nw, H / nh);
  const pannable = () => nw * scale > W + 1 || nh * scale > H + 1;

  function clampPos() {
    const sw = nw * scale, sh = nh * scale;
    x = sw <= W ? (W - sw) / 2 : Math.min(0, Math.max(W - sw, x));
    y = sh <= H ? (H - sh) / 2 : Math.min(0, Math.max(H - sh, y));
  }

  function apply(animate) {
    clampPos();
    img.style.transition = animate ? 'transform .18s ease-out' : 'none';
    img.style.transform = 'translate(' + x + 'px,' + y + 'px) scale(' + scale + ')';
  }

  function zoomLabel() {
    if (mode === 'fit') return t('zoomFit');
    if (mode === 'fill') return t('zoomFill');
    return num(Math.round(scale * 100)) + (document.documentElement.lang === 'fa' ? '٪' : '%');
  }

  function showBadge() {
    badge.textContent = zoomLabel();
    badge.hidden = false;
    clearTimeout(badgeTimer);
    badgeTimer = setTimeout(() => { badge.hidden = true; }, 1600);
  }

  // Changes scale keeping the screen point (cx, cy) still.
  function setScale(next, newMode, cx, cy) {
    if (!nw) return;
    cx = cx === undefined ? W / 2 : cx;
    cy = cy === undefined ? H / 2 : cy;
    const ix = (cx - x) / scale, iy = (cy - y) / scale;
    scale = next;
    mode = newMode;
    x = cx - ix * scale;
    y = cy - iy * scale;
    if (slideTimer) slideshow(false);
    apply(true);
    showBadge();
    caption();
  }

  function setMode(m) {
    if (!nw) { mode = m; return; }
    if (m === 'fit') setScale(fitScale(), 'fit');
    else if (m === 'fill') setScale(fillScale(), 'fill');
    else if (m === 'actual') setScale(1, 'actual');
  }

  function zoomIn() {
    if (!nw) return;
    setScale(Math.min(MAX_SCALE, Math.max(scale * STEP, fitScale() * STEP)), 'free');
  }
  function zoomOut() {
    if (!nw) return;
    const next = scale / STEP;
    if (next <= fitScale() * 1.01) setMode('fit'); else setScale(next, 'free');
  }

  function pan(dx, dy) {
    x -= dx * W * 0.2;
    y -= dy * H * 0.2;
    apply(true);
  }

  function caption() {
    cap.firstChild.textContent = list[index].name;
    cap.lastChild.textContent = (mode !== 'fit' ? zoomLabel() + '   ·   ' : '') + num(index + 1) + ' / ' + num(list.length) + (slideTimer ? '  ▶' : '');
    cap.classList.remove('hide');
    clearTimeout(capTimer);
    capTimer = setTimeout(() => cap.classList.add('hide'), 3000);
  }

  function show(i) {
    index = (i + list.length) % list.length;
    if (mode === 'free') mode = 'fit';
    spin.hidden = false;
    spin.innerHTML = '<div class="spinner"></div>';
    img.style.opacity = '0.3';
    const src = fileUrl(opts.c, list[index].path);
    img.onload = () => {
      spin.hidden = true;
      img.style.opacity = '1';
      nw = img.naturalWidth;
      nh = img.naturalHeight;
      img.style.width = nw + 'px';
      img.style.height = nh + 'px';
      scale = mode === 'fill' ? fillScale() : mode === 'actual' ? 1 : fitScale();
      x = (W - nw * scale) / 2;
      y = (H - nh * scale) / 2;
      apply(false);
      const next = list[(index + 1) % list.length];
      if (next && list.length > 1) { preload = new Image(); preload.src = fileUrl(opts.c, next.path); }
    };
    img.onerror = () => {
      nw = nh = 0;
      spin.innerHTML = '<div class="err">' + esc(list[index].name) + '</div>';
      spin.hidden = false;
    };
    img.src = src;
    caption();
  }

  function slideshow(on) {
    clearInterval(slideTimer);
    slideTimer = on ? setInterval(() => show(index + 1), settings.get('slide') * 1000) : null;
    caption();
  }

  async function zoomMenu() {
    const r = await menu(t('zoom'), [
      { id: 'fit', label: t('zoomFit'), icon: 'image', checked: mode === 'fit' },
      { id: 'fill', label: t('zoomFill'), icon: 'image', checked: mode === 'fill' },
      { id: 'actual', label: t('zoomActual'), icon: 'image', checked: mode === 'actual' },
      { id: 'in', label: t('zoomIn'), icon: 'plus' },
      { id: 'out', label: t('zoomOut'), icon: 'minus' },
      { id: 'slide', label: slideTimer ? t('slideshowStop') : t('slideshow'), icon: 'play' },
    ]);
    if (r === 'in') zoomIn();
    else if (r === 'out') zoomOut();
    else if (r === 'slide') { setMode('fit'); slideshow(!slideTimer); }
    else if (r) setMode(r);
  }

  const layer = {
    el,
    onKey(e) {
      const c = e.keyCode;
      if (isBack(e)) {
        if (mode !== 'fit' && nw) { setMode('fit'); return true; }
        close();
        return true;
      }
      if (c === K.STOP) { close(); return true; }
      if (c === K.CH_UP || c === K.CH_DOWN) {
        if (chZoomEnabled()) { if (c === K.CH_UP) zoomIn(); else zoomOut(); }
        else show(index + (c === K.CH_UP ? 1 : -1));
        return true;
      }
      if (c === K.RED || c === K.INFO || (c === K.OK && e.long)) { zoomMenu(); return true; }
      if (c === K.GREEN) { setMode(mode === 'fit' ? 'fill' : mode === 'fill' ? 'actual' : 'fit'); return true; }
      const arrows = { 37: [-1, 0], 38: [0, -1], 39: [1, 0], 40: [0, 1] };
      if (arrows[c]) {
        if (mode !== 'fit' && pannable()) { pan(arrows[c][0], arrows[c][1]); return true; }
        // Photos follow the physical direction regardless of UI language.
        if (c === K.RIGHT || c === K.LEFT) {
          show(index + (c === K.RIGHT ? 1 : -1));
          if (slideTimer) slideshow(true);
        } else {
          caption();
        }
        return true;
      }
      if (c === K.OK || c === K.PLAY || c === K.PLAYPAUSE || c === K.PAUSE) {
        if (mode !== 'fit') setMode('fit');
        slideshow(!slideTimer);
        return true;
      }
      return true;
    },
  };
  function close() {
    clearInterval(slideTimer);
    clearTimeout(capTimer);
    clearTimeout(badgeTimer);
    img.removeAttribute('src');
    pop(layer);
  }

  // Magic Remote / mouse: wheel zooms at the pointer, drag pans, click turns pages.
  let drag = null, moved = false;
  el.addEventListener('wheel', (ev) => {
    ev.preventDefault();
    if (!nw) return;
    const r = el.getBoundingClientRect();
    const k = W / r.width;
    const cx = (ev.clientX - r.left) * k, cy = (ev.clientY - r.top) * k;
    const next = ev.deltaY < 0 ? Math.min(MAX_SCALE, scale * STEP) : scale / STEP;
    if (next <= fitScale() * 1.01) setMode('fit'); else setScale(next, 'free', cx, cy);
  }, { passive: false });
  el.addEventListener('mousedown', (ev) => { drag = { x: ev.clientX, y: ev.clientY, ox: x, oy: y }; moved = false; });
  el.addEventListener('mousemove', (ev) => {
    if (!drag || mode === 'fit') return;
    const r = el.getBoundingClientRect();
    const k = W / r.width;
    const dx = (ev.clientX - drag.x) * k, dy = (ev.clientY - drag.y) * k;
    if (Math.abs(dx) + Math.abs(dy) > 6) moved = true;
    x = drag.ox + dx;
    y = drag.oy + dy;
    apply(false);
  });
  document.addEventListener('mouseup', () => { drag = null; });
  el.addEventListener('click', (ev) => {
    if (moved) return;
    if (mode !== 'fit') return;
    const r = el.getBoundingClientRect();
    show(index + (ev.clientX - r.left > r.width / 2 ? 1 : -1));
  });
  push(layer);
  show(index);
}

export function openText(opts) {
  const el = h('<div class="viewer"><div class="textview"><h2></h2><pre></pre></div></div>');
  el.querySelector('h2').textContent = opts.entry.name;
  const pre = el.querySelector('pre');
  const box = el.querySelector('.textview');
  pre.textContent = t('loading');
  api.text(opts.c, opts.path).then((r) => { pre.textContent = r.text; }, (e) => { pre.textContent = errText(e); });
  const layer = {
    el,
    onKey(e) {
      if (isBack(e)) { pop(layer); return true; }
      if (e.keyCode === K.DOWN) box.scrollTop += 120;
      if (e.keyCode === K.UP) box.scrollTop -= 120;
      if (e.keyCode === K.CH_DOWN || e.keyCode === K.RIGHT) box.scrollTop += 800;
      if (e.keyCode === K.CH_UP || e.keyCode === K.LEFT) box.scrollTop -= 800;
      return true;
    },
  };
  box.addEventListener('wheel', (ev) => { box.scrollTop += ev.deltaY; });
  push(layer);
}
