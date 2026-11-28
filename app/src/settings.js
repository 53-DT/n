// User settings, stored in localStorage as nf.<key> (JSON).
const DEFAULTS = {
  hidden: false, // show hidden files
  confirmDelete: true,
  rememberLast: true, // reopen the last folder on start
  scanOnStart: true, // look for servers on the network when the app opens
  resume: 'ask', // ask | always | never
  autoNext: true, // play the next file when one ends (repeat off)
  skip: 15, // seconds for the skip buttons and FF/RW
  autoSubs: true, // load a matching subtitle automatically
  subLang: 'auto', // auto (app language when the audio is in another language) | none | language code
  forcedSubs: true, // turn on forced subtitles by themselves
  dtsConvert: true, // convert DTS sound to Dolby Digital while streaming (the TV has no DTS decoder)
  chZoom: true, // CH +/- zooms photos
  slide: 5, // slideshow seconds
  photoZoom: 'fit', // fit | fill
};

export function get(key) {
  try {
    const v = localStorage.getItem('nf.' + key);
    return v === null ? DEFAULTS[key] : JSON.parse(v);
  } catch (e) {
    return DEFAULTS[key];
  }
}

export function set(key, value) {
  try { localStorage.setItem('nf.' + key, JSON.stringify(value)); } catch (e) { /* storage full */ }
}
