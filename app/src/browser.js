// Main screen: server sidebar, toolbar and the (windowed) file list.
import { api, fileUrl, searchStream } from './api';
import { t, num, fmtSize, fmtDate, errText, getLang, setLang, isRtl, LANGS } from './i18n';
import * as settingsStore from './settings';
import qrcode from 'qrcode-generator';
import { icon, kindOf } from './icons';
import { K, setBase, esc, isBack, dirKey, dialog, confirmBox, prompt, menu, toast } from './ui';
import { openPlayer } from './player';
import { openPhotos, openText } from './viewer';
import { isWatched, setWatched, progress, clearAll as clearWatched } from './watched';
import { SUB_LANGS, langName } from './langs';

const VERSION = __VERSION__;
const $ = (id) => document.getElementById(id);

function load(key, def) {
  try { const v = localStorage.getItem(key); return v ? JSON.parse(v) : def; } catch (e) { return def; }
}
function store(key, v) {
  try { localStorage.setItem(key, JSON.stringify(v)); } catch (e) { /* ignore */ }
}

const S = {
  conns: load('nf.conns', []),
  cur: null, // { c, path, stack: [{path, sel, top}] }
  entries: [],
  items: [],
  sel: 0,
  top: 0,
  zone: 'side',
  sideSel: 0,
  toolSel: 0,
  selectMode: false,
  checked: new Set(),
  clip: null,
  sort: load('nf.sort', { by: 'name', desc: false, foldersFirst: true }),
  view: load('nf.view', 'list'),
  search: null,
  showHidden: settingsStore.get('hidden'),
  loading: false,
  error: null,
  loadSeq: 0,
  jobs: [],
  net: { hosts: [], dlna: [], scanning: false, scanned: false, at: 0 },
};

function conn(id) {
  return S.conns.find((c) => c.id === id);
}

function join(dir, name) {
  return (dir === '/' ? '' : dir) + '/' + name;
}

function syncConnections() {
  store('nf.conns', S.conns);
  return api.setConnections(S.conns);
}

// ---------------- sidebar ----------------
// Saved servers, then the devices found on this network, then actions.
function foundHosts() {
  const saved = new Set(S.conns.filter((c) => (c.type || 'smb') === 'smb').map((c) => c.host));
  const savedDlna = new Set(S.conns.filter((c) => c.type === 'dlna').map((c) => c.location));
  return S.net.hosts.filter((x) => !saved.has(x.host)).map((x) => Object.assign({ kind: 'smb' }, x))
    .concat(S.net.dlna.filter((x) => !savedDlna.has(x.location)).map((x) => Object.assign({ kind: 'dlna' }, x)));
}

function sideItems() {
  const items = S.conns.map((c) => ({ type: 'conn', conn: c }));
  for (const x of foundHosts()) items.push({ type: 'found', host: x });
  items.push({ type: 'rescan' }, { type: 'add' }, { type: 'jobs' }, { type: 'settings' });
  return items;
}

function renderSide() {
  const items = sideItems();
  if (S.sideSel >= items.length) S.sideSel = items.length - 1;
  let html = '';
  if (S.conns.length) html += '<div class="side-title">' + esc(t('servers')) + '</div>';
  let netTitle = false;
  items.forEach((it, i) => {
    if ((it.type === 'found' || it.type === 'rescan') && !netTitle) {
      netTitle = true;
      html += '<div class="side-title">' + esc(t('thisNetwork')) + '</div>';
      if (!S.net.scanning && S.net.scanned && !foundHosts().length) html += '<div class="side-title" style="padding-top:0">' + esc(t('scanNoneShort')) + '</div>';
    }
    if (it.type === 'add') html += '<div style="height:14px"></div>';
    let ic, title, sub = '', extra = '', cls = '';
    if (it.type === 'conn') {
      ic = 'server';
      title = esc(it.conn.name || it.conn.host);
      sub = connSubtitle(it.conn);
    } else if (it.type === 'found') {
      ic = it.host.kind === 'dlna' ? 'wifi' : 'server';
      cls = ' found';
      title = esc(it.host.name || it.host.host);
      sub = (it.host.kind === 'dlna' ? 'DLNA · ' : 'SMB · ') + it.host.host;
    } else if (it.type === 'rescan') {
      ic = 'search';
      title = esc(S.net.scanning ? t('scanningShort') : t('scanAgain'));
      if (S.net.scanning) extra = '<div class="spinner spin-sm"></div>';
    } else if (it.type === 'add') { ic = 'plus'; title = esc(t('addServer')); }
    else if (it.type === 'jobs') {
      ic = 'transfer';
      title = esc(t('transfers'));
      const running = S.jobs.filter((j) => j.state === 'running' || j.state === 'queued').length;
      if (running) title += ' <span class="badge">' + num(running) + '</span>';
    } else { ic = 'gear'; title = esc(t('settings')); }
    const active = it.type === 'conn' && S.cur && S.cur.c === it.conn.id;
    html += '<div class="side-item' + cls + (i === S.sideSel ? ' sel' : '') + (active ? ' active' : '') + '" data-i="' + i + '">' + icon(ic, 'ic') +
      '<div class="txt"><div class="t">' + title + '</div>' + (sub ? '<div class="s">' + esc(sub) + '</div>' : '') + '</div>' + extra + '</div>';
  });
  const list = $('side-list');
  list.innerHTML = html;
  const sel = list.querySelector('.side-item.sel');
  if (sel && sel.scrollIntoView) sel.scrollIntoView({ block: 'nearest' });
}

async function sideActivate(long) {
  const it = sideItems()[S.sideSel];
  if (!it) return;
  if (it.type === 'conn') {
    if (long) return connMenu(it.conn);
    return openConn(it.conn);
  }
  if (it.type === 'found') {
    if (it.host.kind === 'dlna') return addDlna(it.host);
    return editConn(null, { type: 'smb', host: it.host.host, name: it.host.name || '' });
  }
  if (it.type === 'rescan') return scanNetwork();
  if (it.type === 'add') return editConn(null);
  if (it.type === 'jobs') return showJobs();
  if (it.type === 'settings') return settings();
}

async function connMenu(c) {
  const cloud = !!CLOUD[c.type];
  const r = await menu(c.name || c.host, [
    { id: 'open', label: t('open'), icon: 'folder' },
    { id: 'edit', label: cloud ? t('signInAgain') : t('edit'), icon: 'edit', disabled: c.type === 'dlna' },
    ...(WOL_TYPES.indexOf(c.type || 'smb') >= 0 ? [{ id: 'wake', label: t('wakeUp'), sub: c.mac || t('macUnknown'), icon: 'wifi', disabled: !c.mac }] : []),
    { id: 'remove', label: t('remove'), icon: 'trash' },
  ]);
  if (r === 'open') openConn(c);
  if (r === 'edit') editConn(c);
  if (r === 'wake') {
    try { await api.wol(c.mac, c.host); toast(t('wakeSent')); } catch (e) { toast(errText(e), true); }
  }
  if (r === 'remove' && await confirmBox(t('remove'), t('confirmRemoveServer', { name: c.name || c.host }), t('remove'), true)) {
    S.conns = S.conns.filter((x) => x.id !== c.id);
    if (S.cur && S.cur.c === c.id) { S.cur = null; S.zone = 'side'; }
    await syncConnections().catch(() => {});
    render();
  }
}

// Server types offered in "Add server". Nextcloud/ownCloud is WebDAV with a URL helper.
const PROTOCOLS = [
  { id: 'smb', label: 'SMB', sub: 'p_smb' },
  { id: 'ftp', label: 'FTP', sub: 'p_ftp' },
  { id: 'ftps', label: 'FTPS', sub: 'p_ftps' },
  { id: 'sftp', label: 'SFTP', sub: 'p_sftp' },
  { id: 'webdav', label: 'WebDAV', sub: 'p_webdav' },
  { id: 'nextcloud', label: 'Nextcloud / ownCloud', sub: 'p_nextcloud' },
  { id: 's3', label: 'S3', sub: 'p_s3' },
  { id: 'dlna', label: 'DLNA', sub: 'p_dlna' },
  { id: 'gdrive', label: 'Google Drive', sub: 'p_gdrive', cloud: 'google' },
  { id: 'onedrive', label: 'OneDrive', sub: 'p_onedrive', cloud: 'onedrive' },
  { id: 'dropbox', label: 'Dropbox', sub: 'p_dropbox', cloud: 'dropbox' },
  { id: 'mega', label: 'MEGA', sub: 'p_mega' },
];
// Protocols implemented by the Rust service (server/src/backends). Others are hidden.
const SUPPORTED = ['smb', 'ftp', 'webdav', 'nextcloud', 's3'];
const CLOUD = { gdrive: 'google', onedrive: 'onedrive', dropbox: 'dropbox' };

function protoLabel(c) {
  if (c.type === 'webdav' && c.flavor === 'nextcloud') return 'Nextcloud';
  const p = PROTOCOLS.find((x) => x.id === (c.type || 'smb'));
  return p ? p.label : c.type;
}

function connSubtitle(c) {
  const type = c.type || 'smb';
  if (type === 'dlna') return 'DLNA · ' + (c.host || '');
  if (CLOUD[type]) return protoLabel(c) + (c.account ? ' · ' + c.account : '');
  if (type === 'mega') return 'MEGA · ' + (c.email || '');
  if (type === 'webdav') return protoLabel(c) + ' · ' + (c.flavor === 'nextcloud' ? c.base : c.url);
  if (type === 's3') return 'S3 · ' + (c.bucket ? c.bucket + ' @ ' : '') + String(c.endpoint || 's3.amazonaws.com').replace(/^https?:\/\//, '');
  const defPort = { smb: 445, ftp: 21, ftps: c.implicit ? 990 : 21, sftp: 22 }[type];
  return protoLabel(c) + ' · ' + (c.user ? c.user + '@' : '') + c.host + (c.port && +c.port !== defPort ? ':' + c.port : '') + (c.share ? '/' + c.share : '') + (c.path ? c.path : '');
}

function connFields(type, c) {
  const F = (key, label, extra) => Object.assign({ key, label, value: c[key] !== undefined && c[key] !== null ? String(c[key]) : '' }, extra || {});
  const name = F('name', t('serverName'), { placeholder: t('optional') });
  switch (type) {
    case 'ftp':
    case 'ftps':
    case 'sftp': {
      const port = c.port || (type === 'sftp' ? 22 : type === 'ftps' && c.implicit ? 990 : 21);
      const fields = [
        F('host', t('serverHost'), { ltr: true, pair: 'start', grow: 3, placeholder: '192.168.1.10' }),
        Object.assign(F('port', t('serverPort'), { ltr: true, pair: 'end', grow: 1 }), { value: String(port) }),
        F('user', t('serverUser'), { ltr: true, pair: 'start', placeholder: type === 'sftp' ? '' : 'anonymous' }),
        F('password', t('serverPass'), { type: 'password', ltr: true, pair: 'end' }),
        Object.assign(name, { pair: 'start' }),
        F('path', t('startFolder'), { ltr: true, pair: 'end', placeholder: '/' }),
      ];
      fields.push(F('mac', t('macAddress'), { ltr: true, placeholder: t('macAuto') }));
      if (type === 'ftps') fields.push({ key: 'tls', label: t('tlsMode'), value: c.implicit ? 'implicit' : 'explicit', options: [{ v: 'explicit', l: t('tlsExplicit') }, { v: 'implicit', l: t('tlsImplicit') }] });
      return fields;
    }
    case 'webdav':
      return [
        F('url', t('serverUrl'), { ltr: true, placeholder: 'https://nas.local:5006/' }),
        F('user', t('serverUser'), { ltr: true, pair: 'start' }),
        F('password', t('serverPass'), { type: 'password', ltr: true, pair: 'end' }),
        name,
      ];
    case 'nextcloud':
      return [
        F('base', t('serverUrl'), { ltr: true, placeholder: 'https://cloud.example.com' }),
        F('user', t('serverUser'), { ltr: true, pair: 'start' }),
        F('password', t('appPassword'), { type: 'password', ltr: true, pair: 'end' }),
        name,
      ];
    case 'mega':
      return [
        F('email', t('email'), { ltr: true, placeholder: 'name@example.com' }),
        F('password', t('serverPass'), { type: 'password', ltr: true, pair: 'start' }),
        Object.assign(name, { pair: 'end' }),
      ];
    case 's3':
      return [
        F('endpoint', t('endpoint'), { ltr: true, pair: 'start', grow: 3, placeholder: 'https://s3.amazonaws.com' }),
        F('region', t('region'), { ltr: true, pair: 'end', grow: 1, placeholder: 'us-east-1' }),
        F('accessKey', t('accessKey'), { ltr: true, pair: 'start' }),
        F('secretKey', t('secretKey'), { type: 'password', ltr: true, pair: 'end' }),
        Object.assign(F('bucket', t('bucket'), { ltr: true, placeholder: t('allBuckets') }), { pair: 'start' }),
        Object.assign(name, { pair: 'end' }),
      ];
    default: // smb
      return [
        F('host', t('serverHost'), { ltr: true, pair: 'start', grow: 3, placeholder: '192.168.1.10' }),
        Object.assign(F('port', t('serverPort'), { ltr: true, pair: 'end', grow: 1 }), { value: String(c.port || 445) }),
        F('user', t('serverUser'), { ltr: true, pair: 'start' }),
        F('password', t('serverPass'), { type: 'password', ltr: true, pair: 'end' }),
        Object.assign(name, { pair: 'start' }),
        F('share', t('serverShare'), { ltr: true, pair: 'end', placeholder: t('optional') }),
        F('mac', t('macAddress'), { ltr: true, placeholder: t('macAuto') }),
      ];
  }
}

// "AA-BB-CC-DD-EE-FF", "aabb.ccdd.eeff", ... -> "aa:bb:cc:dd:ee:ff"; '' if empty; null if invalid.
function normMac(v) {
  const hex = String(v || '').toLowerCase().replace(/[^0-9a-f]/g, '');
  if (!String(v || '').trim()) return '';
  return hex.length === 12 ? hex.match(/../g).join(':') : null;
}

function cleanHost(v) {
  return String(v || '').trim().replace(/^[a-z0-9+.-]+:\/\//i, '').replace(/^\\\\/, '').replace(/[\\/].*$/, '');
}

function toConfig(type, id, v, guest) {
  const base = { id: id || 'c' + Date.now().toString(36), name: (v.name || '').trim() };
  const user = guest || String(v.user || '').trim().toLowerCase() === 'guest' ? '' : String(v.user || '').trim();
  const password = guest ? '' : v.password || '';
  // Empty = the login (home) folder; '/' = the server root.
  const folder = (x) => (String(x || '').trim() ? '/' + String(x).split(/[\\/]+/).filter(Boolean).join('/') : '');
  switch (type) {
    case 'ftp': case 'ftps': case 'sftp': {
      const implicit = type === 'ftps' && v.tls === 'implicit';
      return Object.assign(base, { type, host: cleanHost(v.host), port: parseInt(v.port, 10) || (type === 'sftp' ? 22 : implicit ? 990 : 21), user, password, path: folder(v.path), implicit, mac: normMac(v.mac) });
    }
    case 'webdav':
      return Object.assign(base, { type: 'webdav', url: String(v.url || '').trim(), user, password });
    case 'mega':
      return Object.assign(base, { type: 'mega', email: String(v.email || '').trim(), password: v.password || '' });
    case 'nextcloud': {
      const b = String(v.base || '').trim().replace(/\/+$/, '');
      const withScheme = /^https?:\/\//i.test(b) ? b : 'https://' + b;
      return Object.assign(base, { type: 'webdav', flavor: 'nextcloud', base: withScheme, url: withScheme + '/remote.php/dav/files/' + encodeURIComponent(user) + '/', user, password });
    }
    case 's3':
      return Object.assign(base, { type: 's3', endpoint: String(v.endpoint || '').trim() || 'https://s3.amazonaws.com', region: String(v.region || '').trim(), accessKey: String(v.accessKey || '').trim(), secretKey: v.secretKey || '', bucket: String(v.bucket || '').trim().replace(/^\/+|\/+$/g, '') });
    default:
      return Object.assign(base, { type: 'smb', host: cleanHost(v.host), port: parseInt(v.port, 10) || 445, user, password, share: String(v.share || '').trim().replace(/^[\\/]+|[\\/]+$/g, ''), mac: normMac(v.mac) });
  }
}

function defaultName(cfg) {
  if (cfg.type === 's3') return cfg.bucket || 'S3';
  if (cfg.type === 'mega') return 'MEGA — ' + cfg.email;
  if (cfg.type === 'webdav') return cfg.flavor === 'nextcloud' ? 'Nextcloud' : String(cfg.url).replace(/^https?:\/\//, '').replace(/\/.*$/, '');
  return cfg.share ? cfg.share + ' — ' + cfg.host : cfg.host;
}

async function editConn(existing, preset) {
  let type = existing ? (existing.flavor === 'nextcloud' ? 'nextcloud' : existing.type || 'smb') : preset && preset.type;
  if (!type) {
    const r = await menu(t('chooseProtocol'), PROTOCOLS.filter((p) => SUPPORTED.indexOf(p.id) >= 0).map((p) => ({ id: p.id, label: p.label, sub: t(p.sub), icon: p.id === 'dlna' ? 'wifi' : 'server' })));
    if (!r) return;
    type = r;
    if (type === 'dlna') {
      if (!S.net.scanned || !S.net.dlna.length) await scanNetwork();
      if (!S.net.dlna.length) { toast(t('noDlna'), true); return; }
      const d = await menu(t('p_dlna'), S.net.dlna.map((x, i) => ({ id: String(i), label: x.name || x.host, sub: x.host, icon: 'wifi' })));
      if (d !== null) addDlna(S.net.dlna[+d]);
      return;
    }
  }
  if (CLOUD[type]) return cloudSignIn(type, existing);
  const c = existing || Object.assign({}, preset || {});
  const guestOk = type === 'smb' || type === 'ftp' || type === 'ftps';
  const hint = { smb: 'guestHint', ftp: 'anonHint', ftps: 'anonHint', sftp: 'sftpHint', webdav: 'webdavHint', nextcloud: 'ncHint', s3: 's3Hint', mega: 'megaHint' }[type];
  const protoName = (PROTOCOLS.find((p) => p.id === type) || { label: type }).label;
  let guestChosen = false;
  const r = await dialog({
    title: existing ? t('editTitle') : preset && preset.host ? t('connectTo', { name: preset.name || preset.host }) : t('addServerOf', { p: protoName }),
    html: '<p class="hint">' + esc(t(hint)) + '</p>',
    wide: true,
    fields: connFields(type, c),
    focus: preset && preset.host && !existing ? 2 : 0,
    buttons: [{ id: 'save', label: t('connect'), primary: true }]
      .concat(guestOk ? [{ id: 'guest', label: t('connectGuest') }] : [])
      .concat([{ id: 'test', label: t('test') }, { id: 'cancel', label: t('cancel') }]),
    async onButton(id, ctl) {
      if (id === 'cancel') return true;
      const guest = id === 'guest';
      const cfg = toConfig(type, c.id, ctl.values(), guest);
      const missing = (type === 'webdav' && !cfg.url) || (type === 'nextcloud' && !cfg.base) || (type === 's3' && (!cfg.accessKey || !cfg.secretKey)) ||
        (type === 'mega' && (!cfg.email || !cfg.password)) ||
        (['smb', 'ftp', 'ftps', 'sftp'].indexOf(type) >= 0 && !cfg.host);
      if (missing) { ctl.setMsg(t('needHost'), 'err'); return false; }
      if (cfg.mac === null) { ctl.setMsg(t('badMac'), 'err'); return false; }
      ctl.setMsg(t('testing'));
      try {
        const res = await api.test(cfg);
        const info = res.info || {};
        ctl.setMsg(t('connectedOk') + (info.dialect ? ' — SMB ' + info.dialect : info.server ? ' — ' + info.server : '') + (info.guest ? ' (' + t('guest') + ')' : '') + (info.encrypted || info.tls ? ' 🔒' : ''), 'ok');
        if (id === 'test') return false;
      } catch (e) {
        ctl.setMsg(errText(e), 'err');
        if (id === 'test' || e.code === 'EAUTH') return false;
        if (!(await confirmBox(t('saveAnyway'), errText(e)))) return false;
      }
      guestChosen = guest;
      return true;
    },
  });
  if (r.button !== 'save' && r.button !== 'guest') return;
  const cfg = toConfig(type, c.id, r.values, guestChosen);
  if (!cfg.name) cfg.name = (preset && preset.name) || defaultName(cfg);
  saveConn(cfg);
}

function qrSvg(text) {
  const q = qrcode(0, 'M');
  q.addData(text);
  q.make();
  return q.createSvgTag({ cellSize: 8, margin: 3, scalable: true });
}

// OAuth sign-in: OneDrive shows a device code; Google Drive and Dropbox show a
// QR code for a sign-in page served by the TV on the home network. Without a
// built-in app key (or on request) that page first asks for the user's own key.
async function cloudSignIn(type, existing, ownKey) {
  const provider = CLOUD[type];
  const name = (PROTOCOLS.find((p) => p.id === type) || {}).label;
  let ready = {};
  try { ready = await api.cloud(); } catch (e) { /* older service */ }
  const saved = (load('nf.cloudKeys', {}) || {})[provider];
  const opts = {};
  if (ownKey || (!ready[provider] && !saved)) opts.askKeys = true;
  else if (saved) opts.keys = saved;
  let link;
  try { link = await api.linkStart(provider, opts); } catch (e) { toast(errText(e), true); return; }

  const deviceHtml = (info) => '<div class="link-box"><div class="qr">' + qrSvg(info.verificationUri) + '</div><div class="link-txt"><p>' + esc(t('cloudDeviceSteps')) + '</p>' +
    '<div class="link-url">' + esc(info.verificationUri.replace(/^https?:\/\//, '')) + '</div><div class="link-code">' + esc(info.userCode) + '</div></div></div>';
  const phoneHtml = () => '<div class="link-box"><div class="qr">' + qrSvg(link.url) + '</div><div class="link-txt"><p>' + esc(t(link.askKeys ? 'cloudKeySteps' : 'cloudPhoneSteps')) + '</p>' +
    '<div class="link-url">' + esc(link.url) + '</div><p class="hint">' + esc(t('cloudPhoneHint')) + '</p></div></div>';
  let result = null, switchToOwn = false;
  const buttons = [{ id: 'cancel', label: t('cancel') }];
  if (!opts.askKeys) buttons.push({ id: 'own', label: t('cloudOwnKey') });
  await dialog({
    title: t('cloudTitle', { p: name }),
    html: '<div class="link-area">' + (link.mode === 'device' ? deviceHtml(link) : phoneHtml()) + '</div><div class="msg">' + esc(t('cloudWaiting')) + '</div>',
    wide: true,
    buttons,
    onButton(id) {
      if (id === 'own') switchToOwn = true;
      return true;
    },
    onOpen(ctl) {
      (async () => {
        let seen = link.mode === 'device';
        for (;;) {
          let r;
          try { r = await api.linkWait(link.id, seen); } catch (e) { r = { state: 'error', error: e }; }
          if (!ctl.el.isConnected) return;
          if (r.state === 'done') { result = r.cfg; ctl.close({ button: 'done' }); return; }
          if (r.state === 'error') { ctl.setMsg(errText(r.error), 'err'); return; }
          if (r.info && !seen) {
            // The user entered their own OneDrive key on the phone: show the device code here too.
            seen = true;
            ctl.el.querySelector('.link-area').innerHTML = deviceHtml(r.info);
          }
        }
      })();
    },
  });
  if (!result) {
    api.linkCancel(link.id).catch(() => {});
    if (switchToOwn) cloudSignIn(type, existing, true);
    return;
  }
  if (result.clientId) {
    const all = load('nf.cloudKeys', {}) || {};
    all[provider] = { clientId: result.clientId, clientSecret: result.clientSecret || '' };
    store('nf.cloudKeys', all);
  }
  const cfg = Object.assign(result, { id: existing ? existing.id : 'c' + Date.now().toString(36) });
  if (existing && existing.name && existing.name !== result.name) cfg.name = existing.name;
  saveConn(cfg);
}

// Cloud backends refresh tokens on their own; keep the stored copies current.
async function syncUpdatedConfigs() {
  try {
    const r = await api.updated();
    if (!r.configs || !r.configs.length) return;
    for (const c of r.configs) {
      const i = S.conns.findIndex((x) => x.id === c.id);
      if (i >= 0) S.conns[i] = Object.assign({}, S.conns[i], c);
    }
    store('nf.conns', S.conns);
  } catch (e) { /* ignore */ }
}

async function saveConn(cfg) {
  const i = S.conns.findIndex((x) => x.id === cfg.id);
  if (i >= 0) S.conns[i] = cfg; else S.conns.push(cfg);
  await syncConnections().catch(() => {});
  S.sideSel = S.conns.findIndex((x) => x.id === cfg.id);
  openConn(cfg);
}

function addDlna(d) {
  const existing = S.conns.find((x) => x.type === 'dlna' && x.location === d.location);
  if (existing) return openConn(existing);
  saveConn({ id: 'c' + Date.now().toString(36), type: 'dlna', name: d.name || d.host, host: d.host, location: d.location });
}

// Looks for SMB servers on the TV's network. Runs when the app opens and when
// it comes back to the foreground (at most once a minute), or on request.
async function scanNetwork() {
  if (S.net.scanning) return;
  S.net.scanning = true;
  renderSide();
  try {
    const r = await api.discover();
    S.net.hosts = r.hosts || [];
    S.net.dlna = r.dlna || [];
  } catch (e) { /* keep the previous list */ }
  S.net.scanning = false;
  S.net.scanned = true;
  S.net.at = Date.now();
  renderSide();
}

function subLangLabel(v) {
  if (!v || v === 'auto') return t('subLangAuto');
  if (v === 'none') return t('subLangNone');
  return langName(v) || v;
}

async function settings(startId) {
  const g = settingsStore.get;
  const onOff = (v) => (v ? t('on') : t('off'));
  const langName = (LANGS.find((l) => l[0] === getLang()) || ['', getLang()])[1];
  const subStyle = Object.assign({ size: 'm', bg: true }, load('nf.subStyle', {}));
  const items = [
    { id: 'lang', label: t('language'), sub: langName, icon: 'lang' },
    { id: 'hidden', label: t('showHidden'), sub: onOff(g('hidden')), icon: 'eye', sep: true },
    { id: 'confirmDelete', label: t('confirmDeleteSetting'), sub: onOff(g('confirmDelete')), icon: 'trash' },
    { id: 'rememberLast', label: t('rememberLast'), sub: onOff(g('rememberLast')), icon: 'folder' },
    { id: 'scanOnStart', label: t('scanOnStart'), sub: onOff(g('scanOnStart')), icon: 'wifi' },
    { id: 'resume', label: t('resumeSetting'), sub: t('resume_' + g('resume')), icon: 'play', sep: true },
    { id: 'autoNext', label: t('autoNext'), sub: onOff(g('autoNext')), icon: 'next' },
    { id: 'skip', label: t('skipInterval'), sub: num(g('skip')) + ' ' + t('seconds'), icon: 'fwd15' },
    { id: 'autoSubs', label: t('autoSubs'), sub: onOff(g('autoSubs')), icon: 'sub' },
    { id: 'subLang', label: t('subLang'), sub: subLangLabel(g('subLang')), icon: 'lang' },
    { id: 'forcedSubs', label: t('forcedSubs'), sub: onOff(g('forcedSubs')), icon: 'sub' },
    { id: 'dtsConvert', label: t('dtsConvert'), sub: onOff(g('dtsConvert')), icon: 'audio' },
    { id: 'subSize', label: t('subSize'), sub: t('size_' + subStyle.size), icon: 'text' },
    { id: 'subBg', label: t('subBg'), sub: onOff(subStyle.bg), icon: 'sub' },
    { id: 'chZoom', label: t('chZoom'), sub: onOff(g('chZoom')), icon: 'search', sep: true },
    { id: 'photoZoom', label: t('photoZoomSetting'), sub: g('photoZoom') === 'fill' ? t('zoomFill') : t('zoomFit'), icon: 'image' },
    { id: 'slide', label: t('slideInterval'), sub: num(g('slide')) + ' ' + t('seconds'), icon: 'play' },
    { id: 'clearHistory', label: t('clearHistory'), icon: 'refresh', sep: true },
    { id: 'forgetKeys', label: t('forgetKeys'), icon: 'trash', disabled: !Object.keys(load('nf.cloudKeys', {}) || {}).length },
    { id: 'about', label: 'Netfiles ' + VERSION, sub: t('aboutText'), icon: 'info' },
  ];
  const r = await menu(t('settings'), items, startId);
  if (!r) return;
  const toggle = (k) => settingsStore.set(k, !g(k));
  const pick = async (title, values, current, label) => {
    const v = await menu(title, values.map((x) => ({ id: String(x), label: label(x), icon: 'check', checked: String(x) === String(current) })));
    return v;
  };
  switch (r) {
    case 'lang': {
      const v = await menu(t('language'), LANGS.map((l) => ({ id: l[0], label: l[1], icon: 'lang', checked: l[0] === getLang() })));
      if (v) { setLang(v); render(); }
      break;
    }
    case 'hidden': toggle('hidden'); S.showHidden = g('hidden'); applyEntries(); render(); break;
    case 'confirmDelete': case 'rememberLast': case 'scanOnStart': case 'autoNext': case 'autoSubs': case 'forcedSubs': case 'dtsConvert': case 'chZoom': toggle(r); break;
    case 'subLang': {
      const v = await pick(t('subLang'), ['auto', 'none'].concat(SUB_LANGS), g('subLang'), subLangLabel);
      if (v) settingsStore.set('subLang', v);
      break;
    }
    case 'resume': {
      const v = await pick(t('resumeSetting'), ['ask', 'always', 'never'], g('resume'), (x) => t('resume_' + x));
      if (v) settingsStore.set('resume', v);
      break;
    }
    case 'skip': {
      const v = await pick(t('skipInterval'), [5, 10, 15, 30, 60], g('skip'), (x) => num(x) + ' ' + t('seconds'));
      if (v) settingsStore.set('skip', +v);
      break;
    }
    case 'slide': {
      const v = await pick(t('slideInterval'), [3, 5, 8, 10, 20, 30], g('slide'), (x) => num(x) + ' ' + t('seconds'));
      if (v) settingsStore.set('slide', +v);
      break;
    }
    case 'photoZoom': {
      const v = await pick(t('photoZoomSetting'), ['fit', 'fill'], g('photoZoom'), (x) => (x === 'fill' ? t('zoomFill') : t('zoomFit')));
      if (v) settingsStore.set('photoZoom', v);
      break;
    }
    case 'subSize': {
      const v = await pick(t('subSize'), ['s', 'm', 'l', 'xl'], subStyle.size, (x) => t('size_' + x));
      if (v) { subStyle.size = v; store('nf.subStyle', subStyle); }
      break;
    }
    case 'subBg': subStyle.bg = !subStyle.bg; store('nf.subStyle', subStyle); break;
    case 'forgetKeys':
      if (await confirmBox(t('forgetKeys'), t('forgetKeysConfirm'), t('yes'))) {
        try { localStorage.removeItem('nf.cloudKeys'); } catch (e) { /* ignore */ }
        toast(t('done'));
      }
      break;
    case 'clearHistory':
      if (await confirmBox(t('clearHistory'), t('clearHistoryConfirm'), t('yes'))) {
        try { localStorage.removeItem('nf.pos'); } catch (e) { /* ignore */ }
        clearWatched();
        toast(t('done'));
      }
      break;
    default:
  }
  if (r !== 'about') settings(r);
}

// ---------------- jobs ----------------
let jobsTimer = null;
async function refreshJobs() {
  try {
    const before = S.jobs;
    S.jobs = (await api.jobs()).jobs;
    const finished = S.jobs.filter((j) => j.state !== 'running' && j.state !== 'queued' && before.some((b) => b.id === j.id && (b.state === 'running' || b.state === 'queued')));
    for (const j of finished) {
      if (j.state === 'error') toast(t('jobError') + ': ' + errText(j.error), true);
      else if (j.state === 'done') toast(t('done'));
      if (S.cur && j.dest && j.dest.c === S.cur.c) openPath(S.cur.path, true);
    }
  } catch (e) { /* service restarting */ }
  renderSide();
  const running = S.jobs.some((j) => j.state === 'running' || j.state === 'queued');
  clearTimeout(jobsTimer);
  if (running) jobsTimer = setTimeout(refreshJobs, 1000);
}

function jobsHtml() {
  if (!S.jobs.length) return '<p>' + esc(t('noJobs')) + '</p>';
  return '<div class="jobs">' + S.jobs.slice().reverse().map((j) => {
    const pct = j.bytes ? Math.round((j.bytesDone / j.bytes) * 100) : (j.state === 'done' ? 100 : 0);
    const st = { running: t('jobRunning'), done: t('jobDone'), error: t('jobError'), cancelled: t('jobCancelled'), queued: t('jobQueuedState') }[j.state];
    const dest = conn(j.dest.c);
    return '<div class="job ' + j.state + '"><div class="jt"><span class="jn">' + esc((j.op === 'move' ? t('jobMove') : t('jobCopy')) + ' → ' + (dest ? dest.name : '') + j.dest.p) + '</span><span>' + esc(st) + '</span></div>' +
      '<div class="bar"><i style="width:' + pct + '%"></i></div><div class="js">' +
      esc(num(j.filesDone) + '/' + num(j.files) + ' ' + t('files') + ' · ' + fmtSize(j.bytesDone) + ' / ' + fmtSize(j.bytes) + (j.current ? ' · ' + j.current : '') + (j.error ? ' · ' + errText(j.error) : '')) + '</div></div>';
  }).join('') + '</div>';
}

async function showJobs() {
  await refreshJobs();
  let timer = null;
  await dialog({
    title: t('transfers'),
    html: '<div class="jobs-box">' + jobsHtml() + '</div>',
    buttons: [{ id: 'close', label: t('close'), primary: true }, { id: 'cancel-all', label: t('cancelJob') }, { id: 'clear', label: t('clearDone') }],
    onOpen(ctl) {
      const tick = async () => {
        await refreshJobs();
        const box = ctl.el.querySelector('.jobs-box');
        if (!box) return;
        box.innerHTML = jobsHtml();
        timer = setTimeout(tick, 1000);
      };
      timer = setTimeout(tick, 1000);
    },
    async onButton(id, ctl) {
      if (id === 'clear') { await api.clearJobs(); await refreshJobs(); ctl.el.querySelector('.jobs-box').innerHTML = jobsHtml(); return false; }
      if (id === 'cancel-all') {
        for (const j of S.jobs) if (j.state === 'running' || j.state === 'queued') await api.cancelJob(j.id);
        return false;
      }
      return true;
    },
  });
  clearTimeout(timer);
}

// ---------------- file list ----------------
function sortEntries(list) {
  const by = S.sort.by, dir = S.sort.desc ? -1 : 1;
  const foldersFirst = S.sort.foldersFirst !== false;
  const ext = (n) => (/\.([^.]+)$/.exec(n) || ['', ''])[1].toLowerCase();
  return list.slice().sort((a, b) => {
    if (foldersFirst && a.isDirectory !== b.isDirectory) return a.isDirectory ? -1 : 1;
    let r = 0;
    if (by === 'date') r = (a.mtime || 0) - (b.mtime || 0);
    else if (by === 'size') r = (a.size || 0) - (b.size || 0);
    else if (by === 'type') r = ext(a.name).localeCompare(ext(b.name));
    if (!r) r = a.name.localeCompare(b.name, undefined, { numeric: true, sensitivity: 'base' });
    return r * dir;
  });
}

function normQ(x) {
  return String(x || '').toLowerCase().replace(/ي/g, 'ی').replace(/ك/g, 'ک').replace(/‌/g, '');
}

// Builds S.items from the folder listing or from the search results.
function applyEntries() {
  const keep = S.items[S.sel] ? itemPath(S.items[S.sel]) : null;
  if (S.search) {
    let res;
    if (S.search.scope === 'folder') {
      const n = normQ(S.search.query.trim());
      res = n ? S.entries.filter((e) => normQ(e.name).indexOf(n) >= 0).map((e) => Object.assign({ path: join(S.cur.path, e.name) }, e)) : [];
    } else {
      res = S.search.results;
    }
    S.items = sortEntries(res.filter((e) => S.showHidden || !e.hidden));
  } else {
    const items = sortEntries(S.entries.filter((e) => S.showHidden || !e.hidden));
    S.items = S.cur && S.cur.path !== '/' ? [{ up: true, name: '..' }].concat(items) : items;
  }
  if (keep) {
    const i = S.items.findIndex((x) => itemPath(x) === keep);
    if (i >= 0) S.sel = i;
  }
  if (S.sel >= S.items.length) S.sel = Math.max(0, S.items.length - 1);
}

function itemPath(it) {
  if (it.up) return '..';
  return it.path || join(S.cur.path, it.name);
}

function openConn(c) {
  closeSearch(true);
  S.cur = { c: c.id, path: '/', stack: [] };
  S.zone = 'list';
  S.selectMode = false;
  S.checked.clear();
  openPath('/');
}

async function openPath(path, keepSel, selName) {
  const seq = ++S.loadSeq;
  store('nf.last', { c: S.cur.c, path });
  const prevName = keepSel && S.items[S.sel] ? S.items[S.sel].name : null;
  S.cur.path = path;
  S.loading = true;
  S.error = null;
  S.waking = null;
  if (!keepSel) { S.items = []; S.sel = 0; S.top = 0; }
  render();
  try {
    const r = await api.list(S.cur.c, path);
    if (seq !== S.loadSeq) return;
    S.entries = r.entries;
    S.loading = false;
    applyEntries();
    if (CLOUD[(conn(S.cur.c) || {}).type]) syncUpdatedConfigs();
    const want = selName || prevName;
    if (want) {
      const i = S.items.findIndex((x) => x.name === want);
      if (i >= 0) S.sel = i;
    }
    learnMac(conn(S.cur.c));
  } catch (e) {
    if (seq !== S.loadSeq) return;
    if (await wakeAndRetry(e, seq, path, keepSel, selName)) return;
    S.loading = false;
    S.error = e;
  }
  render();
}

// ---------------- Wake-on-LAN ----------------
const WOL_TYPES = ['smb', 'ftp', 'ftps', 'sftp'];
const WAKE_CODES = ['ETIMEDOUT', 'EHOSTUNREACH', 'EHOSTDOWN', 'ENETUNREACH', 'ECONNREFUSED'];
const arpTried = {};

// Remembers the server's MAC address (from the TV's ARP table) after it answered once.
function learnMac(c) {
  if (!c || c.mac || arpTried[c.id] || WOL_TYPES.indexOf(c.type || 'smb') < 0 || !c.host) return;
  arpTried[c.id] = true;
  api.arp(c.host).then((r) => {
    if (!r || !r.mac || c.mac) return;
    c.mac = r.mac;
    syncConnections().catch(() => {});
  }, () => {});
}

// A server that does not answer and has a MAC address: send a magic packet and
// try again until it is up (or two minutes pass, or the user goes elsewhere).
async function wakeAndRetry(err, seq, path, keepSel, selName) {
  const c = conn(S.cur.c);
  if (!c || !c.mac || c.wol === false || WAKE_CODES.indexOf(err.code) < 0) return false;
  if (S.wokeAt && S.wokeAt[c.id] && Date.now() - S.wokeAt[c.id] < 120000) return false;
  S.wokeAt = S.wokeAt || {};
  S.wokeAt[c.id] = Date.now();
  S.waking = c.name || c.host;
  render();
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  let lastSend = 0;
  try {
    while (seq === S.loadSeq && Date.now() - S.wokeAt[c.id] < 120000) {
      if (Date.now() - lastSend > 20000) { lastSend = Date.now(); api.wol(c.mac, c.host).catch(() => {}); }
      await sleep(4000);
      if (seq !== S.loadSeq) return true;
      try {
        await api.list(S.cur.c, path);
        S.waking = null;
        openPath(path, keepSel, selName);
        return true;
      } catch (e) { /* still asleep */ }
    }
  } finally {
    if (seq === S.loadSeq) S.waking = null;
  }
  return seq !== S.loadSeq;
}

function enterDir(path) {
  S.cur.stack.push({ path: S.cur.path, sel: S.sel, top: S.top });
  S.selectMode = false;
  S.checked.clear();
  openPath(path);
}

function goUp() {
  if (!S.cur || S.cur.path === '/') return false;
  const prev = S.cur.stack.pop();
  const leaving = S.cur.path.split('/').pop();
  S.selectMode = false;
  S.checked.clear();
  if (prev) {
    S.sel = prev.sel;
    S.top = prev.top;
    openPath(prev.path, true, leaving);
  } else {
    openPath(S.cur.path.replace(/\/[^/]+$/, '') || '/', false, leaving);
  }
  return true;
}

// ---------------- search ----------------
function openSearch() {
  if (!S.cur) return;
  S.search = { query: '', scope: load('nf.searchScope', 'folder'), results: [], running: false, scanned: 0, done: false, cancel: null, home: { sel: S.sel, top: S.top } };
  S.zone = 'tools';
  S.toolSel = 0;
  S.sel = 0;
  S.top = 0;
  applyEntries();
  render();
  const input = $('tools').querySelector('input');
  if (input) setTimeout(() => input.focus(), 50);
}

function closeSearch(silent) {
  if (!S.search) return;
  if (S.search.cancel) S.search.cancel();
  const home = S.search.home;
  S.search = null;
  if (silent) return;
  S.sel = home.sel;
  S.top = home.top;
  applyEntries();
  S.zone = 'list';
  render();
}

let searchTimer = null;
function runSearch() {
  const sr = S.search;
  if (!sr) return;
  if (sr.cancel) { sr.cancel(); sr.cancel = null; }
  sr.results = [];
  sr.done = false;
  sr.scanned = 0;
  S.sel = 0;
  S.top = 0;
  const qv = sr.query.trim();
  if (sr.scope === 'folder' || !qv) {
    sr.running = false;
    applyEntries();
    renderList();
    renderTop();
    return;
  }
  sr.running = true;
  let pending = false;
  const flush = () => {
    pending = false;
    if (S.search !== sr) return;
    applyEntries();
    renderList();
    renderTop();
  };
  sr.cancel = searchStream(S.cur.c, S.cur.path, qv, sr.scope, (m) => {
    if (S.search !== sr) return;
    if (m.item) sr.results.push(m.item);
    if (m.scanned !== undefined) sr.scanned = m.scanned;
    if (m.done) { sr.running = false; sr.done = true; }
    if (!pending) { pending = true; setTimeout(flush, m.done ? 0 : 250); }
  }, (e) => {
    sr.running = false;
    toast(errText(e), true);
    flush();
  });
  renderTop();
  renderList();
}

function scheduleSearch() {
  clearTimeout(searchTimer);
  searchTimer = setTimeout(runSearch, S.search && S.search.scope === 'folder' ? 150 : 600);
}

// ---------------- rendering ----------------
const ROW_H = 80, TILE_W = 236, TILE_H = 262, GAP = 20;

function gridCols() {
  const w = $('content').clientWidth || 1330;
  return Math.max(2, Math.floor((w + GAP) / (TILE_W + GAP)));
}
function gridRows() {
  const hgt = $('content').clientHeight || 860;
  return Math.max(1, Math.floor((hgt + GAP) / (TILE_H + GAP)));
}
function visibleRows() {
  const c = $('content');
  return Math.max(3, Math.floor((c.clientHeight || 860) / ROW_H));
}

function emptyState() {
  const content = $('content');
  if (!S.cur) {
    content.innerHTML = '<div class="center">' + icon('wifi', 'hero') + '<div class="big">' + esc(t('welcomeTitle')) + '</div><div>' + esc(t('welcomeText')) + '</div></div>';
    return true;
  }
  if (S.search && !S.items.length) {
    const sr = S.search;
    let msg;
    if (!sr.query.trim()) msg = t('searchHint');
    else if (sr.running) msg = t('searching') + (sr.scanned ? ' — ' + t('foldersScanned', { n: sr.scanned }) : '');
    else msg = t('noResults');
    content.innerHTML = '<div class="center">' + (sr.running ? '<div class="spinner"></div>' : icon('search', 'hero')) + '<div class="big">' + esc(msg) + '</div></div>';
    return true;
  }
  if (S.waking && S.loading) {
    content.innerHTML = '<div class="center"><div class="spinner"></div><div class="big">' + esc(t('waking', { name: S.waking })) + '</div></div>';
    return true;
  }
  if (S.loading && !S.items.length) {
    content.innerHTML = '<div class="center"><div class="spinner"></div><div>' + esc(t('loading')) + '</div></div>';
    return true;
  }
  if (S.error && !S.search) {
    content.innerHTML = '<div class="center"><div class="big err">' + esc(errText(S.error)) + '</div><div>' + esc(t('retry')) + ': OK</div></div>';
    return true;
  }
  if (!S.items.length) {
    content.innerHTML = '<div class="center">' + icon('folder', 'hero') + '<div class="big">' + esc(t('empty')) + '</div></div>';
    return true;
  }
  return false;
}

function isCut(it) {
  return S.clip && S.clip.op === 'move' && S.clip.c === S.cur.c && S.clip.paths.indexOf(itemPath(it)) >= 0;
}

function checkBox(it) {
  if (!S.selectMode || it.up) return '';
  const on = S.checked.has(itemPath(it));
  return '<div class="chk' + (on ? ' on' : '') + '">' + (on ? icon('check') : '') + '</div>';
}

// ✓ for watched videos, a progress bar for started ones.
function watchMark(it, kind) {
  if (kind !== 'video' || it.isDirectory) return '';
  const p = itemPath(it);
  if (isWatched(S.cur.c, p)) return '<div class="wmark" title="' + esc(t('watched')) + '">' + icon('check') + '</div>';
  const f = progress(S.cur.c, p);
  return f > 0 ? '<div class="wprog"><i style="width:' + Math.max(4, Math.round(f * 100)) + '%"></i></div>' : '';
}

function scrollbar(total, shown, first, px) {
  if (total <= shown) return '';
  const hgt = Math.max(40, (shown / total) * px);
  const pos = (first / Math.max(1, total - shown)) * (px - hgt);
  return '<div class="scrollbar"><i style="top:' + pos + 'px;height:' + hgt + 'px"></i></div>';
}

function renderListView() {
  const n = visibleRows();
  if (S.sel < S.top) S.top = S.sel;
  if (S.sel >= S.top + n) S.top = S.sel - n + 1;
  S.top = Math.max(0, Math.min(S.top, Math.max(0, S.items.length - n)));
  let html = '<div class="list">';
  for (let i = S.top; i < Math.min(S.items.length, S.top + n); i++) {
    const it = S.items[i];
    const y = (i - S.top) * ROW_H;
    if (it.up) {
      html += '<div class="row' + (i === S.sel ? ' sel' : '') + '" data-i="' + i + '" style="top:' + y + 'px">' + icon('up', 'ic ic-up') + '<div class="name">' + esc(t('up')) + '</div></div>';
      continue;
    }
    const kind = kindOf(it);
    const where = S.search && it.dir !== undefined ? '<small class="where">' + esc(it.dir || '/') + '</small>' : '';
    html += '<div class="row' + (i === S.sel ? ' sel' : '') + (isCut(it) ? ' dimmed' : '') + '" data-i="' + i + '" style="top:' + y + 'px">' +
      checkBox(it) + icon(kind === 'share' ? 'share' : kind, 'ic ic-' + kind) +
      '<div class="name"><span>' + esc(it.name) + '</span>' + where + '</div>' + watchMark(it, kind) +
      '<div class="meta">' + (it.isDirectory ? (it.comment ? esc(it.comment) : '') : esc(fmtSize(it.size))) + '</div>' +
      '<div class="date">' + esc(fmtDate(it.mtime)) + '</div></div>';
  }
  html += '</div>' + scrollbar(S.items.length, n, S.top, n * ROW_H);
  $('content').innerHTML = html;
}

function renderGridView() {
  const cols = gridCols(), rows = gridRows();
  const selRow = Math.floor(S.sel / cols);
  let topRow = Math.floor(S.top / cols);
  if (selRow < topRow) topRow = selRow;
  if (selRow >= topRow + rows) topRow = selRow - rows + 1;
  const totalRows = Math.ceil(S.items.length / cols);
  topRow = Math.max(0, Math.min(topRow, Math.max(0, totalRows - rows)));
  S.top = topRow * cols;
  const rtl = isRtl();
  let html = '<div class="grid">';
  const end = Math.min(S.items.length, (topRow + rows + 1) * cols);
  for (let i = S.top; i < end; i++) {
    const it = S.items[i];
    const r = Math.floor(i / cols) - topRow, col = i % cols;
    const x = col * (TILE_W + GAP), y = r * (TILE_H + GAP);
    const pos = 'top:' + y + 'px;' + (rtl ? 'right:' : 'left:') + x + 'px';
    if (it.up) {
      html += '<div class="tile' + (i === S.sel ? ' sel' : '') + '" data-i="' + i + '" style="' + pos + '"><div class="thumb">' + icon('up', 'ic ic-up') + '</div><div class="tn">' + esc(t('up')) + '</div></div>';
      continue;
    }
    const kind = kindOf(it);
    let thumb = icon(kind === 'share' ? 'share' : kind, 'ic ic-' + kind);
    if (kind === 'image' && it.size && it.size < 12 * 1048576) {
      thumb += '<img class="ti" loading="lazy" src="' + esc(fileUrl(S.cur.c, itemPath(it))) + '" onerror="this.remove()">';
    }
    html += '<div class="tile' + (i === S.sel ? ' sel' : '') + (isCut(it) ? ' dimmed' : '') + '" data-i="' + i + '" style="' + pos + '">' + checkBox(it) +
      '<div class="thumb">' + thumb + watchMark(it, kind) + '</div><div class="tn">' + esc(it.name) + '</div><div class="td">' +
      esc(S.search && it.dir !== undefined ? it.dir || '/' : it.isDirectory ? fmtDate(it.mtime).split('  ')[0] : fmtSize(it.size)) + '</div></div>';
  }
  html += '</div>' + scrollbar(totalRows, rows, topRow, rows * (TILE_H + GAP));
  $('content').innerHTML = html;
}

function renderList() {
  if (emptyState()) return;
  if (S.view === 'grid') renderGridView(); else renderListView();
}

function crumbs() {
  if (!S.cur) return '';
  const c = conn(S.cur.c);
  const parts = S.cur.path.split('/').filter(Boolean);
  const sep = '<span class="sep">' + '›' + '</span>';
  return '<bdi class="host">' + esc(c ? c.name : '') + '</bdi>' + parts.map((p) => sep + '<bdi>' + esc(p) + '</bdi>').join('');
}

function atConnRoot() {
  return S.cur && S.cur.path === '/' && !(conn(S.cur.c) || {}).share;
}

// Top bar controls. In search mode: the search field, the three scopes and close.
function tools() {
  if (!S.cur) return [];
  if (S.search) {
    return [
      { id: 'input', kind: 'input' },
      { id: 'scope:folder', label: t('scopeFolder'), on: S.search.scope === 'folder', kind: 'chip' },
      { id: 'scope:sub', label: t('scopeSub'), on: S.search.scope === 'sub', kind: 'chip' },
      { id: 'scope:all', label: t('scopeAll'), on: S.search.scope === 'all', kind: 'chip' },
      { id: 'closesearch', icon: 'close', label: '' },
    ];
  }
  const out = [{ id: 'search', icon: 'search', label: t('search') }];
  if (S.clip && !atConnRoot()) out.push({ id: 'paste', icon: 'paste', label: t('paste') });
  if (S.selectMode) out.push({ id: 'select', icon: 'close', label: t('doneSelecting'), on: true });
  out.push({ id: 'view', icon: S.view === 'grid' ? 'grid' : 'list', label: t('sortView') }, { id: 'more', icon: 'more', label: '' });
  return out;
}

let topMode = '';
function renderTop() {
  $('crumbs').innerHTML = crumbs();
  const tl = tools();
  if (S.toolSel >= tl.length) S.toolSel = Math.max(0, tl.length - 1);
  const box = $('tools');
  const mode = S.search ? 'search' : 'normal';
  box.className = mode === 'search' ? 'searching' : '';
  $('top').classList.toggle('searching', mode === 'search');
  if (mode === 'search' && topMode === 'search' && box.querySelector('input')) {
    // Never rebuild the field while it may be in use: just update states.
    box.querySelectorAll('[data-i]').forEach((el) => {
      const i = +el.getAttribute('data-i');
      el.classList.toggle('sel', S.zone === 'tools' && i === S.toolSel);
      el.classList.toggle('on', !!tl[i].on);
    });
  } else {
    box.innerHTML = tl.map((x, i) => {
      const sel = S.zone === 'tools' && i === S.toolSel ? ' sel' : '';
      if (x.kind === 'input') {
        return '<div class="sfield' + sel + '" data-i="' + i + '">' + icon('search') + '<input type="text" placeholder="' + esc(t('searchPlaceholder')) + '" value="' + esc(S.search.query) + '" autocomplete="off" spellcheck="false"></div>';
      }
      return '<div class="tool' + (x.kind === 'chip' ? ' chiptool' : '') + (x.disabled ? ' disabled' : '') + (x.on ? ' on' : '') + sel + '" data-i="' + i + '">' + (x.icon ? icon(x.icon) : '') + (x.label ? '<span>' + esc(x.label) + '</span>' : '') + '</div>';
    }).join('');
    const input = box.querySelector('input');
    if (input) {
      input.addEventListener('input', () => { S.search.query = input.value; scheduleSearch(); });
      input.addEventListener('focus', () => { S.zone = 'tools'; S.toolSel = 0; document.body.className = 'zone-tools'; });
    }
  }
  topMode = mode;
  const banner = $('banner');
  if (S.search) {
    banner.hidden = !(S.search.query.trim() && S.search.scope !== 'folder');
    const sr = S.search;
    banner.textContent = (sr.running ? t('searching') + ' ' : '') + t('resultsCount', { n: S.items.length }) + (sr.scanned ? ' · ' + t('foldersScanned', { n: sr.scanned }) : '');
  } else if (S.selectMode) {
    banner.hidden = false;
    banner.textContent = t('selected', { n: S.checked.size });
  } else if (S.clip) {
    banner.hidden = false;
    banner.textContent = t(S.clip.op === 'move' ? 'clipMove' : 'clipCopy', { n: S.clip.paths.length });
  } else {
    banner.hidden = true;
  }
}

function renderHints() {
  const k = (cls, txt) => '<span><b class="' + cls + '"></b>' + esc(txt) + '</span>';
  const key = (label, txt) => '<span><b class="key">' + esc(label) + '</b>' + esc(txt) + '</span>';
  let html = key('OK', t('hintOk')) + key('BACK', t('hintBack'));
  if (S.zone === 'list' && S.cur) html += k('red', t('hintOptions')) + k('green', t('hintSelect')) + k('yellow', t('sortView')) + k('blue', t('search'));
  $('hints').innerHTML = html;
}

function render() {
  document.body.className = 'zone-' + S.zone;
  renderSide();
  renderTop();
  renderList();
  renderHints();
}

// ---------------- actions ----------------
function selectedPaths() {
  if (S.selectMode && S.checked.size) return Array.from(S.checked);
  const it = S.items[S.sel];
  return it && !it.up ? [itemPath(it)] : [];
}

function selectedSameDir(paths) {
  const dirs = paths.map((p) => p.replace(/\/[^/]*$/, '') || '/');
  return dirs.every((d) => d === dirs[0]);
}

async function activateItem(long) {
  if (S.error && !S.search) return openPath(S.cur.path, true);
  const it = S.items[S.sel];
  if (!it) return;
  if (it.up) return goUp();
  if (long) return itemMenu();
  if (S.selectMode) {
    const p = itemPath(it);
    if (S.checked.has(p)) S.checked.delete(p); else S.checked.add(p);
    if (S.sel < S.items.length - 1) S.sel++;
    return render();
  }
  if (it.isDirectory) {
    const target = itemPath(it);
    if (S.search) closeSearch(true);
    return enterDir(target);
  }
  openFile(it, false);
}

// The playlist is the list on screen, in its current order (folder or search results).
function openFile(it, fromStart) {
  const kind = kindOf(it);
  const same = S.items.filter((x) => !x.up && kindOf(x) === kind).map((x) => ({ name: x.name, path: itemPath(x), size: x.size }));
  const index = Math.max(0, same.findIndex((x) => x.path === itemPath(it)));
  if (kind === 'video' || kind === 'audio') return openPlayer({ c: S.cur.c, playlist: same, index, fromStart });
  if (kind === 'image') return openPhotos({ c: S.cur.c, items: same, index });
  if (kind === 'text') return openText({ c: S.cur.c, entry: it, path: itemPath(it) });
  return showInfo(it);
}

async function showInfo(it) {
  const path = itemPath(it);
  const rows = [[t('path'), path], [t('type'), it.isShare ? t('share') : it.isDirectory ? t('folder') : (/\.([^.]+)$/.exec(it.name) || ['', '—'])[1].toUpperCase()]];
  if (!it.isDirectory) rows.push([t('size'), fmtSize(it.size) + (it.size >= 1024 ? '  (' + num(it.size.toLocaleString('en-US')) + ')' : '')]);
  if (it.mtime) rows.push([t('modified'), fmtDate(it.mtime)]);
  if (it.isShare) {
    try {
      const sp = await api.space(S.cur.c, path);
      if (sp.total) rows.push([t('size'), fmtSize(sp.free) + ' / ' + fmtSize(sp.total)]);
    } catch (e) { /* no info */ }
  }
  await dialog({
    title: it.name,
    html: '<table class="info-table">' + rows.map((r) => '<tr><td>' + esc(r[0]) + '</td><td>' + esc(r[1]) + '</td></tr>').join('') + '</table>',
    buttons: [{ id: 'close', label: t('close'), primary: true }],
  });
}

function reloadView(selName) {
  if (S.search) { if (S.search.scope === 'folder') return openPath(S.cur.path, true, selName); return runSearch(); }
  return openPath(S.cur.path, true, selName);
}

async function itemMenu() {
  const it = S.items[S.sel];
  const multi = S.selectMode && S.checked.size;
  const atRoot = atConnRoot() && !S.search;
  let items;
  if (multi) {
    items = [
      { id: 'copy', label: t('copy'), icon: 'copy' },
      { id: 'move', label: t('move'), icon: 'move' },
      { id: 'delete', label: t('del'), icon: 'trash' },
    ];
    if (selectedPaths().some((p) => kindOf({ name: p }) === 'video')) {
      items.push({ id: 'watchedOn', label: t('markWatched'), icon: 'check' }, { id: 'watchedOff', label: t('markUnwatched'), icon: 'refresh' });
    }
  } else {
    if (!it || it.up) return;
    const kind = kindOf(it);
    items = [{ id: 'open', label: kind === 'video' || kind === 'audio' ? t('play') : t('open'), icon: kind === 'video' || kind === 'audio' ? 'play' : 'folder' }];
    if (kind === 'video') {
      items.push({ id: 'start', label: t('playFromStart'), icon: 'play' });
      const w = isWatched(S.cur.c, itemPath(it));
      items.push({ id: w ? 'watchedOff' : 'watchedOn', label: w ? t('markUnwatched') : t('markWatched'), icon: w ? 'refresh' : 'check' });
    }
    if (S.search && it.dir !== undefined) items.push({ id: 'reveal', label: t('showInFolder'), icon: 'goto' });
    if (!atRoot && !it.isShare) {
      items.push(
        { id: 'rename', label: t('rename'), icon: 'rename' },
        { id: 'copy', label: t('copy'), icon: 'copy' },
        { id: 'move', label: t('move'), icon: 'move' },
        { id: 'delete', label: t('del'), icon: 'trash' }
      );
    }
    items.push({ id: 'info', label: t('info'), icon: 'info' });
  }
  const r = await menu(multi ? t('selected', { n: S.checked.size }) : it.name, items);
  if (!r) return;
  const paths = selectedPaths();
  if (r === 'open') return activateItem(false);
  if (r === 'start') return openFile(it, true);
  if (r === 'info') return showInfo(it);
  if (r === 'watchedOn' || r === 'watchedOff') {
    setWatched(S.cur.c, (multi ? paths : [itemPath(it)]).filter((p) => kindOf({ name: p }) === 'video'), r === 'watchedOn');
    S.selectMode = false;
    S.checked.clear();
    return render();
  }
  if (r === 'reveal') {
    const dir = it.dir || '/';
    closeSearch(true);
    S.cur.stack.push({ path: S.cur.path, sel: S.sel, top: S.top });
    return openPath(dir, false, it.name);
  }
  if (r === 'copy' || r === 'move') {
    S.clip = { op: r, c: S.cur.c, paths };
    S.selectMode = false;
    S.checked.clear();
    return render();
  }
  if (r === 'rename') {
    const name = await prompt(t('rename'), t('newName'), it.name);
    if (!name || name === it.name) return;
    try {
      await api.rename(S.cur.c, itemPath(it), name);
      if (S.search) { it.name = name; it.path = (it.dir === '/' ? '' : it.dir) + '/' + name; applyEntries(); render(); } else reloadView(name);
    } catch (e) { toast(errText(e), true); }
    return;
  }
  if (r === 'delete') {
    const ok = !settingsStore.get('confirmDelete') || await confirmBox(t('del'), paths.length > 1 ? t('confirmDelete', { n: paths.length }) : t('confirmDeleteOne', { name: paths[0].split('/').pop() }), t('del'), true);
    if (!ok) return;
    try {
      await api.remove(S.cur.c, paths);
      toast(t('deleted'));
      if (S.search) { S.search.results = S.search.results.filter((x) => paths.indexOf(x.path) < 0); }
    } catch (e) { toast(errText(e), true); }
    S.selectMode = false;
    S.checked.clear();
    if (S.search && S.search.scope !== 'folder') { applyEntries(); render(); } else openPath(S.cur.path, true);
  }
}

async function sortViewMenu() {
  const sorts = [['name', t('sortName')], ['date', t('sortDate')], ['size', t('sortSize')], ['type', t('sortType')]];
  const items = [
    { id: 'grid', label: t('gridView'), icon: 'grid', checked: S.view === 'grid' },
    { id: 'list', label: t('listView'), icon: 'list', checked: S.view !== 'grid' },
  ];
  sorts.forEach((o, i) => items.push({
    id: 'sort:' + o[0], label: o[1], icon: 'sort', checked: S.sort.by === o[0], sep: i === 0,
    sub: S.sort.by === o[0] ? (S.sort.desc ? t('descending') : t('ascending')) : '',
  }));
  items.push({ id: 'ff', label: t('foldersFirst'), icon: 'folderfirst', checked: S.sort.foldersFirst !== false, sep: true });
  const r = await menu(t('sortView'), items);
  if (!r) return;
  if (r === 'grid' || r === 'list') { S.view = r; store('nf.view', r); }
  else if (r === 'ff') { S.sort.foldersFirst = S.sort.foldersFirst === false; store('nf.sort', S.sort); }
  else {
    const by = r.slice(5);
    S.sort = { by, desc: S.sort.by === by ? !S.sort.desc : by !== 'name', foldersFirst: S.sort.foldersFirst };
    store('nf.sort', S.sort);
  }
  applyEntries();
  render();
}

async function moreMenu() {
  const root = atConnRoot();
  const items = [
    { id: 'select', label: S.selectMode ? t('doneSelecting') : t('select'), icon: 'select', disabled: root },
    { id: 'newfolder', label: t('newFolder'), icon: 'newfolder', disabled: root, sep: true },
    { id: 'newfile', label: t('newFile'), icon: 'newfile', disabled: root },
  ];
  if (S.clip) items.push({ id: 'paste', label: t('paste'), icon: 'paste', disabled: root });
  items.push({ id: 'goto', label: t('goToFolder'), icon: 'goto', sep: true }, { id: 'refresh', label: t('refresh'), icon: 'refresh' });
  const r = await menu('', items);
  if (r) toolAction(r);
}

async function toolAction(id) {
  if (!S.cur) return;
  if (id.indexOf('scope:') === 0) {
    S.search.scope = id.slice(6);
    store('nf.searchScope', S.search.scope);
    renderTop();
    return runSearch();
  }
  switch (id) {
    case 'input': {
      const input = $('tools').querySelector('input');
      if (input) input.focus();
      return;
    }
    case 'closesearch': return closeSearch();
    case 'search': return openSearch();
    case 'view': return sortViewMenu();
    case 'more': return moreMenu();
    case 'refresh': return reloadView();
    case 'select':
      S.selectMode = !S.selectMode;
      S.checked.clear();
      if (S.selectMode) { S.zone = 'list'; if (S.items[S.sel] && S.items[S.sel].up && S.items.length > 1) S.sel = 1; }
      return render();
    case 'goto': {
      const p = await prompt(t('goToFolder'), t('path'), S.cur.path);
      if (!p) return;
      const path = '/' + p.split(/[\\/]+/).filter(Boolean).join('/');
      closeSearch(true);
      S.cur.stack.push({ path: S.cur.path, sel: S.sel, top: S.top });
      return openPath(path);
    }
    case 'newfolder':
    case 'newfile': {
      const name = await prompt(id === 'newfolder' ? t('newFolder') : t('newFile'), id === 'newfolder' ? t('folderName') : t('fileName'), id === 'newfile' ? t('untitled') + '.txt' : '');
      if (!name) return;
      try {
        if (id === 'newfolder') await api.mkdir(S.cur.c, join(S.cur.path, name));
        else await api.touch(S.cur.c, join(S.cur.path, name));
        closeSearch(true);
        openPath(S.cur.path, true, name);
      } catch (e) { toast(errText(e), true); }
      return;
    }
    case 'paste': {
      const clip = S.clip;
      if (!clip || atConnRoot()) return;
      try {
        await api.startJob(clip.op, clip.c, clip.paths, { c: S.cur.c, p: S.cur.path });
        S.clip = null;
        toast(t('jobQueued'));
        refreshJobs();
      } catch (e) { toast(errText(e), true); }
      return render();
    }
    default:
  }
}

// ---------------- keys ----------------
function moveSel(delta) {
  const n = S.items.length;
  if (!n) return;
  S.sel = Math.max(0, Math.min(n - 1, S.sel + delta));
  renderList();
}

function onKey(e) {
  const code = e.keyCode;
  const d = dirKey(code);
  if (S.zone === 'side') {
    const n = sideItems().length;
    if (code === K.UP) { S.sideSel = Math.max(0, S.sideSel - 1); renderSide(); return true; }
    if (code === K.DOWN) { S.sideSel = Math.min(n - 1, S.sideSel + 1); renderSide(); return true; }
    if (code === K.OK) { sideActivate(e.long); return true; }
    if (code === K.RED) { sideActivate(true); return true; }
    if (d === 'next' && S.cur) { S.zone = 'list'; render(); return true; }
    if (isBack(e)) {
      if (S.cur) { S.zone = 'list'; render(); return true; }
      confirmBox(t('exitApp'), '', t('yes')).then((y) => { if (y) window.close(); });
      return true;
    }
    return false;
  }
  if (S.zone === 'tools') {
    const tl = tools();
    const input = $('tools').querySelector('input');
    if (input && document.activeElement === input) {
      // Typing in the search field: Back/OK/Down close the keyboard.
      if (code === K.BACK || code === K.ESC || code === K.OK || code === K.DOWN) {
        input.blur();
        clearTimeout(searchTimer);
        runSearch();
        if (code === K.DOWN && S.items.length) { S.zone = 'list'; render(); }
        return true;
      }
      return false;
    }
    if (d === 'next') { S.toolSel = Math.min(tl.length - 1, S.toolSel + 1); renderTop(); return true; }
    if (d === 'prev') {
      if (S.toolSel === 0) { S.zone = 'side'; render(); } else { S.toolSel--; renderTop(); }
      return true;
    }
    if (code === K.DOWN) { S.zone = 'list'; render(); return true; }
    if (isBack(e)) { if (S.search) closeSearch(); else { S.zone = 'list'; render(); } return true; }
    if (code === K.OK) { if (!e.long) toolAction(tl[S.toolSel].id); return true; }
    return code === K.UP;
  }
  // list zone
  const n = S.items.length;
  const grid = S.view === 'grid';
  const cols = grid ? gridCols() : 1;
  const page = grid ? cols * gridRows() : visibleRows() - 1;
  switch (code) {
    case K.UP:
      if (S.sel - cols < 0 || !n) { S.zone = 'tools'; render(); } else moveSel(-cols);
      return true;
    case K.DOWN:
      if (grid && S.sel + cols >= n && Math.floor(S.sel / cols) < Math.floor((n - 1) / cols)) { S.sel = n - 1; renderList(); } else moveSel(cols);
      return true;
    case K.CH_UP: moveSel(-page); return true;
    case K.CH_DOWN: moveSel(page); return true;
    case K.OK: activateItem(e.long); return true;
    case K.RED: case K.INFO: if (S.items[S.sel]) itemMenu(); return true;
    case K.GREEN: if (!atConnRoot() || S.search) toolAction('select'); return true;
    case K.YELLOW: sortViewMenu(); return true;
    case K.BLUE: if (S.search) closeSearch(); else openSearch(); return true;
    case K.PLAY: {
      const it = S.items[S.sel];
      if (it && !it.isDirectory && !it.up) openFile(it, false);
      return true;
    }
    default:
  }
  if (grid && (d === 'next' || d === 'prev')) {
    if (d === 'prev' && S.sel % cols === 0) { S.zone = 'side'; render(); return true; }
    if (d === 'next' && (S.sel % cols === cols - 1 || S.sel === n - 1)) return true;
    moveSel(d === 'next' ? 1 : -1);
    return true;
  }
  if (d === 'prev') { S.zone = 'side'; render(); return true; }
  if (d === 'next') return true;
  if (isBack(e)) {
    if (S.selectMode) { S.selectMode = false; S.checked.clear(); render(); return true; }
    if (S.search) { closeSearch(); return true; }
    if (goUp()) return true;
    S.zone = 'side';
    render();
    return true;
  }
  return false;
}

// ---------------- pointer (Magic Remote) ----------------
function bindPointer() {
  $('side-list').addEventListener('click', (ev) => {
    const r = ev.target.closest('.side-item');
    if (!r) return;
    S.zone = 'side';
    S.sideSel = +r.getAttribute('data-i');
    render();
    sideActivate(false);
  });
  $('tools').addEventListener('click', (ev) => {
    const r = ev.target.closest('[data-i]');
    if (!r) return;
    S.zone = 'tools';
    S.toolSel = +r.getAttribute('data-i');
    toolAction(tools()[S.toolSel].id);
  });
  const pick = (ev) => ev.target.closest('.row, .tile');
  $('content').addEventListener('click', (ev) => {
    const r = pick(ev);
    if (!r) { if (S.error) openPath(S.cur.path, true); return; }
    S.zone = 'list';
    S.sel = +r.getAttribute('data-i');
    render();
    activateItem(false);
  });
  $('content').addEventListener('contextmenu', (ev) => {
    ev.preventDefault();
    const r = pick(ev);
    if (!r) return;
    S.sel = +r.getAttribute('data-i');
    render();
    itemMenu();
  });
  $('content').addEventListener('wheel', (ev) => {
    if (!S.items.length) return;
    S.zone = 'list';
    const step = S.view === 'grid' ? gridCols() : 3;
    S.sel = Math.max(0, Math.min(S.items.length - 1, S.sel + (ev.deltaY > 0 ? step : -step)));
    render();
  });
}

export function startBrowser() {
  setBase({ onKey });
  bindPointer();
  S.sideSel = 0;
  render();
  refreshJobs();
  if (settingsStore.get('scanOnStart')) scanNetwork();
  document.addEventListener('visibilitychange', () => {
    if (!document.hidden) syncUpdatedConfigs();
    if (!document.hidden && settingsStore.get('scanOnStart') && Date.now() - S.net.at > 60000) scanNetwork();
  });
  const last = load('nf.last', null);
  const lc = last && settingsStore.get('rememberLast') ? conn(last.c) : null;
  if (lc) {
    S.cur = { c: lc.id, path: '/', stack: [] };
    S.zone = 'list';
    S.sideSel = S.conns.indexOf(lc);
    openPath(last.path || '/');
  }
}

export function showFatal(msg) {
  $('content').innerHTML = '<div class="center"><div class="big err">' + esc(msg) + '</div></div>';
}
