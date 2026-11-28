// Language codes used by media files: Matroska/MP4 tracks use ISO 639-2
// ("eng", "per", "fre") or BCP 47 ("en-US", "es-419"); subtitle file names
// carry tags like ".en.", ".fa.", ".english.", ".farsi.".
import { getLang } from './i18n';

export const LANG2 = {
  eng: 'en', fre: 'fr', fra: 'fr', ger: 'de', deu: 'de', spa: 'es', ita: 'it', por: 'pt', rus: 'ru', jpn: 'ja', chi: 'zh', zho: 'zh',
  kor: 'ko', ara: 'ar', per: 'fa', fas: 'fa', tur: 'tr', hin: 'hi', heb: 'he', dut: 'nl', nld: 'nl', swe: 'sv', nor: 'no', nob: 'no',
  dan: 'da', fin: 'fi', pol: 'pl', cze: 'cs', ces: 'cs', hun: 'hu', gre: 'el', ell: 'el', rum: 'ro', ron: 'ro', tha: 'th', vie: 'vi',
  ind: 'id', may: 'ms', msa: 'ms', ukr: 'uk', bul: 'bg', hrv: 'hr', srp: 'sr', slv: 'sl', slo: 'sk', slk: 'sk', ice: 'is', isl: 'is',
  cat: 'ca', baq: 'eu', eus: 'eu', glg: 'gl', bur: 'my', mya: 'my', urd: 'ur', ben: 'bn', tam: 'ta', tel: 'te', fil: 'fil', est: 'et',
  lav: 'lv', lit: 'lt',
};

// Languages offered in the "Subtitle language" setting.
export const SUB_LANGS = ['en', 'fa', 'ar', 'de', 'es', 'fr', 'it', 'pt', 'ru', 'tr', 'zh', 'ja', 'ko', 'hi', 'id', 'th', 'vi', 'my',
  'nl', 'pl', 'sv', 'no', 'da', 'fi', 'el', 'he', 'cs', 'ro', 'hu', 'uk', 'ur', 'ms'];

// Words that mark a language in a file name, besides the 2- and 3-letter codes.
const NAME_WORDS = {
  en: 'english', fa: 'farsi|persian', ar: 'arabic', de: 'german|deutsch', es: 'spanish|espanol|español|castellano|latino', fr: 'french|francais|français',
  it: 'italian|italiano', pt: 'portuguese|portugues|brazilian', ru: 'russian', tr: 'turkish', zh: 'chinese|chs|cht', ja: 'japanese', ko: 'korean',
  hi: 'hindi', id: 'indonesian', th: 'thai', vi: 'vietnamese', nl: 'dutch', pl: 'polish', sv: 'swedish', no: 'norwegian', da: 'danish',
  fi: 'finnish', el: 'greek', he: 'hebrew', cs: 'czech', ro: 'romanian', hu: 'hungarian', uk: 'ukrainian', ur: 'urdu', ms: 'malay', my: 'burmese',
};

export function langBase(code) {
  const c = String(code || '').toLowerCase();
  return LANG2[c] || c.split('-')[0];
}

export function langName(code) {
  if (!code || code === 'und') return '';
  const c = LANG2[code] || code;
  if (typeof Intl === 'undefined' || !Intl.DisplayNames) return code;
  for (const ui of [getLang(), 'en']) {
    try {
      const n = new Intl.DisplayNames([ui], { type: 'language' }).of(c);
      if (n && n !== c) return n;
    } catch (e) { /* bad locale or code */ }
  }
  return code;
}

// Language tag in a subtitle file name ("Movie.2010.en.srt", "Movie.Farsi.srt"), or ''.
export function fileLang(name) {
  const parts = String(name).toLowerCase().replace(/\.[^.]+$/, '').split(/[.\s_\-[\]()]+/).filter(Boolean);
  for (let i = parts.length - 1; i >= 0 && i >= parts.length - 4; i--) {
    const p = parts[i];
    if (p.length === 2 && SUB_LANGS.indexOf(p) >= 0) return p;
    if (p.length === 3 && LANG2[p]) return LANG2[p];
    for (const code of Object.keys(NAME_WORDS)) if (new RegExp('^(' + NAME_WORDS[code] + ')$').test(p)) return code;
  }
  return '';
}

// Subtitle tracks/files marked as forced (only the foreign-language parts of a film).
export function isForcedName(name) { return /(^|[^a-z])forced([^a-z]|$)/i.test(String(name || '')); }
// Subtitles for the deaf and hard of hearing.
export function isSdhName(name) { return /(^|[^a-z])(sdh|cc|hi)([^a-z]|$)/i.test(String(name || '')); }
