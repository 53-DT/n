// UI strings, number/date/size formatting. Packs live in ./lang/<code>.js.
import en from './lang/en';
import fa from './lang/fa';
import ar from './lang/ar';
import de from './lang/de';
import es from './lang/es';
import fr from './lang/fr';
import hi from './lang/hi';
import id from './lang/id';
import it from './lang/it';
import ja from './lang/ja';
import ko from './lang/ko';
import my from './lang/my';
import pt from './lang/pt';
import ru from './lang/ru';
import th from './lang/th';
import tr from './lang/tr';
import vi from './lang/vi';
import zh from './lang/zh';

// Language packs. Missing keys fall back to English.
const STR = { en, fa, ar, de, es, fr, hi, id, it, ja, ko, my, pt, ru, th, tr, vi, zh };
export const LANGS = [
  ['en', 'English'], ['fa', 'فارسی'], ['ar', 'العربية'], ['de', 'Deutsch'], ['es', 'Español'],
  ['fr', 'Français'], ['hi', 'हिन्दी'], ['id', 'Bahasa Indonesia'], ['it', 'Italiano'], ['ja', '日本語'],
  ['ko', '한국어'], ['my', 'မြန်မာ'], ['pt', 'Português'], ['ru', 'Русский'], ['th', 'ไทย'],
  ['tr', 'Türkçe'], ['vi', 'Tiếng Việt'], ['zh', '简体中文'],
];
const RTL = { fa: true, ar: true, he: true, ur: true };
export function registerLang(code, pack) { STR[code] = pack; }
export function isRtl(code) { return !!RTL[code || lang]; }

let lang = 'en';
try { lang = localStorage.getItem('nf.lang') || 'en'; } catch (e) { /* storage unavailable */ }

export function getLang() { return lang; }
export function setLang(l) {
  lang = STR[l] ? l : 'en';
  try { localStorage.setItem('nf.lang', lang); } catch (e) { /* ignore */ }
  applyDocLang();
}
export function applyDocLang() {
  document.documentElement.lang = lang;
  document.documentElement.dir = isRtl(lang) ? 'rtl' : 'ltr';
  const nodes = document.querySelectorAll('[data-t]');
  for (let i = 0; i < nodes.length; i++) nodes[i].textContent = t(nodes[i].getAttribute('data-t'));
}

export function t(key, vars) {
  let s = (STR[lang] || STR.en)[key];
  if (s === undefined) s = STR.en[key] !== undefined ? STR.en[key] : key;
  if (vars) s = s.replace(/\{(\w+)\}/g, (m, k) => (vars[k] !== undefined ? num(vars[k]) : m));
  return s;
}

export function errText(e) {
  const code = e && (e.error || e.code);
  const map = Object.assign({}, STR.en.errors, (STR[lang] || {}).errors || {});
  if (code && map[code]) return map[code];
  return (e && e.message) || String(e);
}

const FA_DIGITS = '۰۱۲۳۴۵۶۷۸۹';
export function num(v) {
  const s = String(v);
  return lang === 'fa' ? s.replace(/\d/g, (d) => FA_DIGITS[d]) : s;
}

export function fmtSize(n) {
  if (n === undefined || n === null) return '';
  const u = String(t('sizeUnits')).split(',');
  let i = 0;
  while (n >= 1024 && i < u.length - 1) { n /= 1024; i++; }
  const v = i === 0 ? String(n) : n < 10 ? n.toFixed(1) : String(Math.round(n));
  return num(v) + ' ' + u[i];
}

function toJalali(gy, gm, gd) {
  const gdm = [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334];
  let jy = gy <= 1600 ? 0 : 979;
  gy -= gy <= 1600 ? 621 : 1600;
  const gy2 = gm > 2 ? gy + 1 : gy;
  let days = 365 * gy + Math.floor((gy2 + 3) / 4) - Math.floor((gy2 + 99) / 100) + Math.floor((gy2 + 399) / 400) - 80 + gd + gdm[gm - 1];
  jy += 33 * Math.floor(days / 12053);
  days %= 12053;
  jy += 4 * Math.floor(days / 1461);
  days %= 1461;
  if (days > 365) {
    jy += Math.floor((days - 1) / 365);
    days = (days - 1) % 365;
  }
  const jm = days < 186 ? 1 + Math.floor(days / 31) : 7 + Math.floor((days - 186) / 30);
  const jd = 1 + (days < 186 ? days % 31 : (days - 186) % 30);
  return [jy, jm, jd];
}

const pad = (n) => (n < 10 ? '0' : '') + n;
export function fmtDate(ms) {
  if (!ms) return '';
  const d = new Date(ms);
  if (lang === 'fa') {
    const j = toJalali(d.getFullYear(), d.getMonth() + 1, d.getDate());
    return num(j[0] + '/' + pad(j[1]) + '/' + pad(j[2]) + '  ' + pad(d.getHours()) + ':' + pad(d.getMinutes()));
  }
  return d.getFullYear() + '-' + pad(d.getMonth() + 1) + '-' + pad(d.getDate()) + '  ' + pad(d.getHours()) + ':' + pad(d.getMinutes());
}

export function fmtTime(sec) {
  if (!isFinite(sec) || sec < 0) sec = 0;
  sec = Math.floor(sec);
  const h = Math.floor(sec / 3600), m = Math.floor((sec % 3600) / 60), s = sec % 60;
  return (h ? h + ':' + pad(m) : m) + ':' + pad(s);
}

export const _test = { toJalali };
