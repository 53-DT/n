// Talks to the app's JS service: luna for start/keep-alive, HTTP for everything else.
const SERVICE = 'luna://com.netfiles.rust.service/';
let base = '';
let token = '';
const bridges = [];

function luna(method, params, onReply, subscribe) {
  /* global PalmServiceBridge */
  const bridge = new PalmServiceBridge();
  bridge.onservicecallback = (msg) => {
    let r;
    try { r = JSON.parse(msg); } catch (e) { r = { returnValue: false, errorText: String(msg) }; }
    onReply(r);
  };
  const p = Object.assign({}, params || {});
  if (subscribe) p.subscribe = true;
  bridge.call(SERVICE + method, JSON.stringify(p));
  if (subscribe) bridges.push(bridge); // keep a reference so the subscription stays open
  return bridge;
}

export function isTV() {
  return typeof PalmServiceBridge !== 'undefined';
}

export function start() {
  if (!isTV()) {
    base = location.origin;
    token = 'dev';
    return Promise.resolve();
  }
  return new Promise((resolve, reject) => {
    let tries = 0;
    const attempt = () => {
      let answered = false;
      const timer = setTimeout(() => {
        if (answered) return;
        answered = true;
        if (++tries < 3) attempt();
        else reject(new Error('the service did not answer (is the app installed with its service?)'));
      }, 20000);
      luna('start', {}, (r) => {
        if (answered) return;
        answered = true;
        clearTimeout(timer);
        if (r.returnValue && r.port) {
          base = 'http://127.0.0.1:' + r.port;
          token = r.token;
          luna('keepAlive', {}, () => {}, true);
          resolve();
        } else if (++tries < 5) {
          setTimeout(attempt, 800);
        } else {
          reject(new Error(r.errorText || 'service unavailable'));
        }
      });
    };
    attempt();
  });
}

function enc(p) {
  return p.split('/').map(encodeURIComponent).join('/');
}

export function fileUrl(c, p) {
  return base + '/f/' + encodeURIComponent(c) + enc(p) + '?t=' + token;
}

export function subUrl(c, p) {
  return base + '/sub/' + encodeURIComponent(c) + enc(p) + '?t=' + token;
}

// If the service died (killed by the TV, crashed, or reinstalled), start it
// again, resend the server list and retry the request once.
let lastConnections = [];
let restarting = null;
function restartService() {
  if (!isTV()) return Promise.reject(Object.assign(new Error('service unreachable'), { code: 'ESERVICE' }));
  if (!restarting) {
    restarting = start()
      .then(() => rawCall('POST', '/api/connections', { connections: lastConnections }))
      .finally(() => { restarting = null; });
  }
  return restarting;
}

async function call(method, path, bodyObj, query) {
  try {
    return await rawCall(method, path, bodyObj, query);
  } catch (e) {
    if (e.code !== 'ESERVICE' && e.code !== 'ETOKEN') throw e;
    await restartService();
    return rawCall(method, path, bodyObj, query);
  }
}

async function rawCall(method, path, bodyObj, query) {
  let u = base + path;
  if (query) {
    const qs = Object.keys(query).map((k) => k + '=' + encodeURIComponent(query[k])).join('&');
    u += '?' + qs;
  }
  const opts = { method, headers: { 'X-Token': token } };
  if (bodyObj) {
    opts.headers['Content-Type'] = 'application/json';
    opts.body = JSON.stringify(bodyObj);
  }
  let res;
  try {
    res = await fetch(u, opts);
  } catch (e) {
    throw Object.assign(new Error('service unreachable'), { code: 'ESERVICE' });
  }
  const data = await res.json().catch(() => ({}));
  if (!res.ok) throw Object.assign(new Error(data.message || 'HTTP ' + res.status), { code: data.error });
  return data;
}

// Streams search results (NDJSON). onMsg gets {item} / {scanned} / {done}.
// Returns a function that cancels the search.
// Reads an NDJSON response line by line. Returns a cancel function.
function ndjson(u, onMsg, onError, onEnd) {
  let cancelled = false, reader = null;
  const ctrl = typeof AbortController !== 'undefined' ? new AbortController() : null;
  fetch(u, { headers: { 'X-Token': token }, signal: ctrl ? ctrl.signal : undefined }).then((res) => {
    if (!res.ok) {
      return res.json().catch(() => ({})).then((j) => {
        throw Object.assign(new Error(j.message || 'HTTP ' + res.status), { code: j.error || 'EIO' });
      });
    }
    reader = res.body.getReader();
    const dec = new TextDecoder();
    let buf = '';
    const pump = () => reader.read().then((r) => {
      if (cancelled) return;
      if (r.done) { if (onEnd) onEnd(); return; }
      buf += dec.decode(r.value, { stream: true });
      let i;
      while ((i = buf.indexOf('\n')) >= 0) {
        const line = buf.slice(0, i);
        buf = buf.slice(i + 1);
        if (line) { try { onMsg(JSON.parse(line)); } catch (e) { /* partial */ } }
      }
      return pump();
    });
    return pump();
  }).catch((e) => { if (!cancelled && onError) onError(e); });
  return () => {
    cancelled = true;
    if (ctrl) ctrl.abort();
    else if (reader) reader.cancel().catch(() => {});
  };
}

export function searchStream(c, p, q, scope, onMsg, onError) {
  return ndjson(base + '/api/search?c=' + encodeURIComponent(c) + '&p=' + encodeURIComponent(p) + '&q=' + encodeURIComponent(q) + '&scope=' + scope, onMsg, onError);
}

// Embedded subtitles of an MKV file: onMsg gets {s, e, text} / {s, e, pgs} / {done} / {error}.
export function embeddedSubStream(c, p, track, from, onMsg, onError) {
  return ndjson(base + '/api/media/subs?c=' + encodeURIComponent(c) + '&p=' + encodeURIComponent(p) + '&track=' + track + '&from=' + Math.floor(from || 0), onMsg, onError);
}

export const api = {
  touch: (c, p) => call('POST', '/api/touch', { c, p }),
  cloud: () => call('GET', '/api/cloud'),
  linkStart: (provider, opts) => call('POST', '/api/link/start', Object.assign({ provider }, opts || {})),
  linkWait: (id, seen) => call('GET', '/api/link/wait', null, { id, ms: 25000, seen: seen ? 1 : 0 }),
  linkCancel: (id) => call('POST', '/api/link/cancel', { id }),
  updated: () => call('GET', '/api/updated'),
  setConnections: (connections) => { lastConnections = connections; return call('POST', '/api/connections', { connections }); },
  test: (connection) => call('POST', '/api/test', { connection }),
  list: (c, p) => call('GET', '/api/list', null, { c, p }),
  stat: (c, p) => call('GET', '/api/stat', null, { c, p }),
  mediaTracks: (c, p) => call('GET', '/api/media/tracks', null, { c, p }),
  wol: (mac, host) => call('POST', '/api/wol', { mac, host }),
  arp: (host) => call('GET', '/api/arp', null, { host }),
  space: (c, p) => call('GET', '/api/space', null, { c, p }),
  text: (c, p) => call('GET', '/api/text', null, { c, p }),
  mkdir: (c, p) => call('POST', '/api/mkdir', { c, p }),
  rename: (c, p, name) => call('POST', '/api/rename', { c, p, name }),
  remove: (c, paths) => call('POST', '/api/delete', { c, paths }),
  startJob: (op, c, paths, dest) => call('POST', '/api/jobs', { op, c, paths, dest }),
  jobs: () => call('GET', '/api/jobs'),
  cancelJob: (id) => call('POST', '/api/jobs/cancel', { id }),
  clearJobs: () => call('POST', '/api/jobs/clear', {}),
  discover: () => call('GET', '/api/discover'),
};
