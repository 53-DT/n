// Key handling, layer stack, dialogs, menus and toasts.
import { t, isRtl } from './i18n';
import { icon } from './icons';

export const K = {
  LEFT: 37, UP: 38, RIGHT: 39, DOWN: 40, OK: 13, BACK: 461, ESC: 27, BACKSPACE: 8,
  RED: 403, GREEN: 404, YELLOW: 405, BLUE: 406,
  PLAY: 415, PAUSE: 19, PLAYPAUSE: 179, STOP: 413, FF: 417, RW: 412,
  CH_UP: 33, CH_DOWN: 34, INFO: 457,
};

export function isBack(e) {
  return e.keyCode === K.BACK || e.keyCode === K.ESC || (e.keyCode === K.BACKSPACE && !isTyping());
}
function isTyping() {
  const a = document.activeElement;
  return a && (a.tagName === 'INPUT' || a.tagName === 'TEXTAREA');
}

// "Start" and "end" follow reading direction: in RTL, LEFT means forward.
export function dirKey(code) {
  const rtl = isRtl();
  if (code === K.LEFT) return rtl ? 'next' : 'prev';
  if (code === K.RIGHT) return rtl ? 'prev' : 'next';
  return null;
}

export function esc(s) {
  return String(s === undefined || s === null ? '' : s).replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]));
}

export function h(html) {
  const d = document.createElement('div');
  d.innerHTML = html.trim();
  return d.firstChild;
}

// ---------- layers ----------
const stack = [];
let base = null;

export function setBase(handler) { base = handler; }

export function push(layer) {
  stack.push(layer);
  if (layer.el) {
    layer.el.classList.add('layer');
    document.getElementById('layers').appendChild(layer.el);
  }
  return layer;
}

export function pop(layer) {
  const i = stack.indexOf(layer);
  if (i < 0) return;
  stack.splice(i, 1);
  if (layer.el && layer.el.parentNode) layer.el.parentNode.removeChild(layer.el);
  if (layer.onClose) layer.onClose();
}

export function top() { return stack[stack.length - 1] || null; }

// Long press of OK opens the options menu: OK fires on keyup unless it was held.
let okDown = 0, okLong = false, okTimer = null;
document.addEventListener('keydown', (e) => {
  const target = top() || base;
  if (!target) return;
  if (e.keyCode === K.OK && !isTyping() && !(target.rawOk)) {
    e.preventDefault();
    if (!okDown) {
      okDown = Date.now();
      okLong = false;
      okTimer = setTimeout(() => {
        okLong = true;
        const tg = top() || base;
        if (tg.onKey) tg.onKey({ keyCode: K.OK, long: true, preventDefault() {} });
      }, 650);
    }
    return;
  }
  if (target.onKey && target.onKey(e)) e.preventDefault();
}, true);
document.addEventListener('keyup', (e) => {
  if (e.keyCode !== K.OK || !okDown) return;
  clearTimeout(okTimer);
  const wasLong = okLong;
  okDown = 0;
  if (wasLong) return;
  const target = top() || base;
  if (target && target.onKey) target.onKey({ keyCode: K.OK, long: false, preventDefault() {} });
}, true);

// ---------- toast ----------
let toastTimer = null;
export function toast(msg, isErr) {
  const el = document.getElementById('toast');
  el.textContent = msg;
  el.className = isErr ? 'err' : '';
  el.hidden = false;
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => { el.hidden = true; }, isErr ? 5000 : 2800);
}

// ---------- focus within a dialog: .f elements, spatial by DOM order / rows ----------
function focusables(root) {
  return Array.prototype.slice.call(root.querySelectorAll('.f')).filter((x) => !x.closest('[hidden]'));
}

function setSel(root, el) {
  const all = focusables(root);
  all.forEach((x) => x.classList.remove('sel'));
  if (!el) return;
  el.classList.add('sel');
  // Only highlight: the on-screen keyboard opens when OK is pressed on a field.
  if (document.activeElement && document.activeElement.tagName === 'INPUT' && document.activeElement !== el) {
    document.activeElement.blur();
  }
  if (el.scrollIntoView) el.scrollIntoView({ block: 'nearest' });
}

function moveSel(root, keyCode) {
  const all = focusables(root);
  const cur = root.querySelector('.f.sel') || all[0];
  if (!cur) return;
  const r = cur.getBoundingClientRect();
  const cx = r.left + r.width / 2, cy = r.top + r.height / 2;
  let best = null, bestScore = Infinity;
  for (const el of all) {
    if (el === cur) continue;
    const b = el.getBoundingClientRect();
    const x = b.left + b.width / 2, y = b.top + b.height / 2;
    const dx = x - cx, dy = y - cy;
    let ok = false, primary = 0, secondary = 0;
    if (keyCode === K.DOWN) { ok = b.top >= r.bottom - 4; primary = dy; secondary = Math.abs(dx); }
    if (keyCode === K.UP) { ok = b.bottom <= r.top + 4; primary = -dy; secondary = Math.abs(dx); }
    if (keyCode === K.RIGHT) { ok = b.left >= r.right - 4 && Math.abs(dy) < r.height; primary = dx; secondary = Math.abs(dy); }
    if (keyCode === K.LEFT) { ok = b.right <= r.left + 4 && Math.abs(dy) < r.height; primary = -dx; secondary = Math.abs(dy); }
    if (!ok) continue;
    const score = primary + secondary * 3;
    if (score < bestScore) { bestScore = score; best = el; }
  }
  if (best) setSel(root, best);
}

// Generic form dialog. fields: [{key,label,value,type,ltr,options:[{v,l}]}]; buttons: [{id,label,primary,danger}]
export function dialog(opts) {
  return new Promise((resolve) => {
    const el = h('<div class="shade"><div class="dialog' + (opts.wide ? ' wide' : '') + '"></div></div>');
    const box = el.firstChild;
    let html = '<h2>' + esc(opts.title) + '</h2>';
    if (opts.text) html += '<p>' + esc(opts.text) + '</p>';
    if (opts.html) html += opts.html;
    let open = false;
    for (const f of opts.fields || []) {
      if (f.pair === 'start') { html += '<div class="field-row">'; open = true; }
      html += '<div class="field" data-key="' + f.key + '"' + (f.grow ? ' style="flex:' + f.grow + '"' : '') + '><label>' + esc(f.label) + '</label>';
      if (f.options) {
        html += '<div class="opt">' + f.options.map((o) => '<div class="chip f' + (o.v === f.value ? ' on' : '') + '" data-v="' + esc(o.v) + '">' + esc(o.l) + '</div>').join('') + '</div>';
      } else {
        html += '<input class="f' + (f.ltr ? ' ltr' : '') + '" type="' + (f.type || 'text') + '" value="' + esc(f.value || '') + '"' +
          (f.placeholder ? ' placeholder="' + esc(f.placeholder) + '"' : '') + ' autocomplete="off" autocapitalize="off" spellcheck="false">';
      }
      html += '</div>';
      if (f.pair === 'end' && open) { html += '</div>'; open = false; }
    }
    html += '<div class="msg"></div><div class="buttons">' + (opts.buttons || []).map((b) =>
      '<div class="btn f' + (b.primary ? ' primary' : '') + (b.danger ? ' danger' : '') + '" data-id="' + b.id + '">' + esc(b.label) + '</div>').join('') + '</div>';
    box.innerHTML = html;
    const msg = box.querySelector('.msg');
    const values = () => {
      const v = {};
      for (const f of opts.fields || []) {
        const fe = box.querySelector('.field[data-key="' + f.key + '"]');
        if (f.options) {
          const on = fe.querySelector('.chip.on');
          v[f.key] = on ? on.getAttribute('data-v') : f.value;
        } else {
          v[f.key] = fe.querySelector('input').value;
        }
      }
      return v;
    };
    const ctl = {
      values,
      setMsg(text, kind) { msg.textContent = text || ''; msg.className = 'msg' + (kind ? ' ' + kind : ''); },
      close(result) { pop(layer); resolve(result); },
      el: box,
    };
    const activate = async (el) => {
      if (!el) return;
      if (el.classList.contains('chip')) {
        el.parentNode.querySelectorAll('.chip').forEach((c) => c.classList.remove('on'));
        el.classList.add('on');
        return;
      }
      if (el.tagName === 'INPUT') {
        el.focus(); // opens the TV keyboard
        try { el.setSelectionRange(el.value.length, el.value.length); } catch (e) { /* password/number */ }
        return;
      }
      const id = el.getAttribute('data-id');
      if (opts.onButton) {
        const r = await opts.onButton(id, ctl);
        if (r === false) return;
      }
      ctl.close({ button: id, values: values() });
    };
    const layer = {
      el,
      onKey(e) {
        const a = document.activeElement;
        if (a && a.tagName === 'INPUT' && box.contains(a)) {
          // Editing: Back closes the keyboard, OK/Down/Up finish and move on.
          if (e.keyCode === K.BACK || e.keyCode === K.ESC) { a.blur(); return true; }
          if (e.keyCode === K.OK || e.keyCode === K.DOWN) { a.blur(); moveSel(box, K.DOWN); return true; }
          if (e.keyCode === K.UP) { a.blur(); moveSel(box, K.UP); return true; }
          return false;
        }
        if (isBack(e)) {
          ctl.close({ button: 'cancel', values: values() });
          return true;
        }
        if (e.keyCode === K.OK) {
          if (e.long) return true;
          activate(box.querySelector('.f.sel'));
          return true;
        }
        if ([K.UP, K.DOWN, K.LEFT, K.RIGHT].indexOf(e.keyCode) >= 0) {
          moveSel(box, e.keyCode);
          return true;
        }
        return false;
      },
    };
    // Typing Enter in an input should not double fire; keyup handler above handles OK.
    box.addEventListener('click', (ev) => {
      const f = ev.target.closest('.f');
      if (!f) return;
      setSel(box, f);
      activate(f);
    });
    push(layer);
    const first = opts.focus !== undefined ? focusables(box)[opts.focus] : focusables(box)[0];
    setSel(box, first);
    if (opts.onOpen) opts.onOpen(ctl);
  });
}

export function confirmBox(title, text, yesLabel, danger) {
  return dialog({
    title, text,
    buttons: [{ id: 'yes', label: yesLabel || t('yes'), primary: !danger, danger }, { id: 'no', label: t('cancel') }],
  }).then((r) => r.button === 'yes');
}

export function prompt(title, label, value) {
  return dialog({
    title,
    fields: [{ key: 'v', label, value }],
    buttons: [{ id: 'ok', label: t('ok'), primary: true }, { id: 'cancel', label: t('cancel') }],
  }).then((r) => (r.button === 'ok' ? r.values.v.trim() : null));
}

// Menu: items [{id,label,icon,disabled,checked}]
export function menu(title, items, startId) {
  return new Promise((resolve) => {
    const el = h('<div class="shade"><div class="dialog menu"></div></div>');
    const box = el.firstChild;
    box.innerHTML = (title ? '<h2>' + esc(title) + '</h2>' : '') + '<div class="mi-list">' + items.map((it, i) =>
      (it.sep ? '<div class="mi-sep"></div>' : '') +
      '<div class="mi' + (it.disabled ? ' disabled' : '') + '" data-i="' + i + '">' + icon(it.icon || 'file') + '<span class="ml"><span>' + esc(it.label) + '</span>' +
      (it.sub ? '<small>' + esc(it.sub) + '</small>' : '') + '</span>' +
      (it.checked ? '<span class="check">' + icon('check') + '</span>' : '') + '</div>').join('') + '</div>';
    const rows = box.querySelectorAll('.mi');
    let sel = Math.max(0, startId !== undefined ? items.findIndex((it) => it.id === startId) : items.findIndex((it) => !it.disabled && it.checked));
    if (items[sel] && items[sel].disabled) sel = items.findIndex((it) => !it.disabled);
    const render = () => {
      rows.forEach((r, i) => r.classList.toggle('sel', i === sel));
      if (rows[sel] && rows[sel].scrollIntoView) rows[sel].scrollIntoView({ block: 'nearest' });
    };
    const step = (d) => {
      let i = sel;
      for (let n = 0; n < items.length; n++) {
        i = (i + d + items.length) % items.length;
        if (!items[i].disabled) { sel = i; break; }
      }
      render();
    };
    const done = (v) => { pop(layer); resolve(v); };
    const layer = {
      el,
      onKey(e) {
        if (isBack(e)) { done(null); return true; }
        if (e.keyCode === K.UP) { step(-1); return true; }
        if (e.keyCode === K.DOWN) { step(1); return true; }
        if (e.keyCode === K.OK) { if (!e.long && items[sel] && !items[sel].disabled) done(items[sel].id); return true; }
        return true;
      },
    };
    box.addEventListener('click', (ev) => {
      const r = ev.target.closest('.mi');
      if (!r) return;
      const i = +r.getAttribute('data-i');
      if (!items[i].disabled) done(items[i].id);
    });
    box.addEventListener('mousemove', (ev) => {
      const r = ev.target.closest('.mi');
      if (r && !items[+r.getAttribute('data-i')].disabled) { sel = +r.getAttribute('data-i'); render(); }
    });
    push(layer);
    render();
  });
}
