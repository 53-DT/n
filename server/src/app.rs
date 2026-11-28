//! API routes: the same local HTTP API the original Node service exposed.
use crate::backend::*;
use crate::backends;
use crate::http::*;
use crate::jobs::{Getter, Jobs, Spec};
use crate::subs;
use crate::embedded;
use crate::util::*;
use crate::wol;
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::io::{self, Read};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

struct Conn {
    key: String,
    backend: Arc<dyn Backend>,
}

pub struct Registry {
    conns: Mutex<HashMap<String, Conn>>,
}

impl Registry {
    fn get(&self, id: &str) -> R<Arc<dyn Backend>> {
        match self.conns.lock().unwrap().get(id) {
            Some(c) => Ok(c.backend.clone()),
            None => Err(err("ENOCONN", "Unknown connection")),
        }
    }
}

pub struct App {
    token: String,
    reg: Arc<Registry>,
    jobs: Jobs,
    stats: Mutex<HashMap<String, (Instant, Stat)>>,
}

fn status_of(code: &str) -> u16 {
    match code {
        "ENOKEY" => 501,
        "ENOENT" | "ENOCONN" => 404,
        "EACCES" | "EPERM" => 403,
        "EAUTH" => 401,
        "EEXIST" | "ENOTEMPTY" | "EXDEV" => 409,
        "EBUSY" => 423,
        "EBADREQ" | "EINVAL" => 400,
        "EFBIG" => 413,
        _ => 500,
    }
}

fn base_headers(ct: &str) -> Vec<(String, String)> {
    vec![
        ("Content-Type".into(), ct.into()),
        ("Access-Control-Allow-Origin".into(), "*".into()),
        ("Cache-Control".into(), "no-store".into()),
    ]
}

fn json_resp(status: u16, v: Value) -> Response {
    Response { status, headers: base_headers("application/json; charset=utf-8"), body: Body::Bytes(v.to_string().into_bytes()) }
}

fn fail(e: FsError) -> Response {
    json_resp(status_of(e.code), json!({ "error": e.code, "message": e.msg }))
}

fn ok() -> Response {
    json_resp(200, json!({ "ok": true }))
}

/// Reader fed by a channel, used for NDJSON streams. Sets `closed` when the client goes away.
struct ChanReader {
    rx: Receiver<Vec<u8>>,
    buf: Vec<u8>,
    pos: usize,
    closed: Arc<AtomicBool>,
}

impl Read for ChanReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.pos >= self.buf.len() {
            match self.rx.recv() {
                Ok(v) => {
                    self.buf = v;
                    self.pos = 0;
                }
                Err(_) => return Ok(0),
            }
        }
        let n = out.len().min(self.buf.len() - self.pos);
        out[..n].copy_from_slice(&self.buf[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

impl Drop for ChanReader {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::Relaxed);
    }
}

fn ndjson_resp(rx: Receiver<Vec<u8>>, closed: Arc<AtomicBool>) -> Response {
    let reader = ChanReader { rx, buf: Vec::new(), pos: 0, closed };
    Response { status: 200, headers: base_headers("application/x-ndjson; charset=utf-8"), body: Body::Stream(Box::new(reader), None) }
}

fn norm(s: &str) -> String {
    s.to_lowercase().replace('\u{064a}', "\u{06cc}").replace('\u{0643}', "\u{06a9}").replace('\u{200c}', "")
}

fn s<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(|x| x.as_str()).unwrap_or("")
}

struct Shared {
    queue: Mutex<VecDeque<String>>,
    active: AtomicUsize,
    found: AtomicUsize,
    scanned: AtomicUsize,
    last_progress: Mutex<Instant>,
    closed: Arc<AtomicBool>,
    needle: String,
    start: String,
    skip_top: bool,
    max: usize,
}

fn send_line(tx: &Sender<Vec<u8>>, v: Value) {
    let mut t = v.to_string();
    t.push('\n');
    let _ = tx.send(t.into_bytes());
}

fn search_worker(be: &Arc<dyn Backend>, sh: &Shared, tx: Sender<Vec<u8>>) {
    loop {
        if sh.closed.load(Ordering::Relaxed) || sh.found.load(Ordering::Relaxed) >= sh.max {
            break;
        }
        let dir = {
            let mut q = sh.queue.lock().unwrap();
            let d = q.pop_front();
            if d.is_some() {
                sh.active.fetch_add(1, Ordering::SeqCst);
            }
            d
        };
        let dir = match dir {
            Some(d) => d,
            None => {
                if sh.active.load(Ordering::SeqCst) == 0 {
                    break;
                }
                thread::sleep(Duration::from_millis(15));
                continue;
            }
        };
        if let Ok(entries) = be.list(&dir) {
            for e in entries {
                let path = if dir == "/" { format!("/{}", e.name) } else { format!("{}/{}", dir.trim_end_matches('/'), e.name) };
                if e.is_directory && !(e.hidden && e.name.starts_with('.')) {
                    sh.queue.lock().unwrap().push_back(path.clone());
                }
                if sh.found.load(Ordering::Relaxed) < sh.max && !(sh.skip_top && dir == sh.start) && norm(&e.name).contains(&sh.needle) {
                    sh.found.fetch_add(1, Ordering::Relaxed);
                    send_line(&tx, json!({ "item": { "name": e.name, "dir": dir, "path": path, "isDirectory": e.is_directory, "isShare": e.is_share, "size": e.size, "mtime": e.mtime, "hidden": e.hidden } }));
                }
            }
        }
        sh.scanned.fetch_add(1, Ordering::Relaxed);
        sh.active.fetch_sub(1, Ordering::SeqCst);
        let mut lp = sh.last_progress.lock().unwrap();
        if lp.elapsed() > Duration::from_millis(500) {
            *lp = Instant::now();
            send_line(&tx, json!({ "scanned": sh.scanned.load(Ordering::Relaxed), "queued": sh.queue.lock().unwrap().len() }));
        }
    }
}

fn path_of(path: &str, prefix: &str) -> (String, String) {
    let segs: Vec<String> = path[prefix.len()..].split('/').map(decode).collect();
    let c = segs.get(0).cloned().unwrap_or_default();
    let rest: Vec<&str> = segs.iter().skip(1).filter(|x| !x.is_empty()).map(|x| x.as_str()).collect();
    (c, format!("/{}", rest.join("/")))
}

impl App {
    pub fn new(token: String) -> Arc<App> {
        let reg = Arc::new(Registry { conns: Mutex::new(HashMap::new()) });
        let r2 = reg.clone();
        let getter: Getter = Arc::new(move |id: &str| r2.get(id));
        Arc::new(App { token, reg, jobs: Jobs::new(getter), stats: Mutex::new(HashMap::new()) })
    }

    fn backend(&self, id: &str) -> R<Arc<dyn Backend>> {
        self.reg.get(id)
    }

    fn stat_cached(&self, c: &str, p: &str, b: &Arc<dyn Backend>) -> R<Stat> {
        let key = format!("{}|{}", c, p);
        if let Some((t, st)) = self.stats.lock().unwrap().get(&key) {
            if t.elapsed() < Duration::from_secs(30) {
                return Ok(st.clone());
            }
        }
        let st = b.stat(p)?;
        let mut m = self.stats.lock().unwrap();
        if m.len() > 512 {
            m.clear();
        }
        m.insert(key, (Instant::now(), st.clone()));
        Ok(st)
    }

    fn dirty(&self) {
        self.stats.lock().unwrap().clear();
    }

    fn set_connections(&self, list: &[Value]) {
        let mut conns = self.reg.conns.lock().unwrap();
        let mut seen: Vec<String> = Vec::new();
        for cfg in list {
            let id = match cfg.get("id") {
                Some(Value::String(x)) => x.clone(),
                Some(v) => v.to_string(),
                None => continue,
            };
            seen.push(id.clone());
            let key = cfg.to_string();
            if let Some(old) = conns.get(&id) {
                if old.key == key {
                    continue;
                }
                old.backend.close();
            }
            match backends::make(cfg) {
                Ok(b) => {
                    conns.insert(id, Conn { key, backend: b });
                }
                Err(_) => {
                    conns.remove(&id);
                }
            }
        }
        let gone: Vec<String> = conns.keys().filter(|k| !seen.contains(k)).cloned().collect();
        for k in gone {
            if let Some(c) = conns.remove(&k) {
                c.backend.close();
            }
        }
        drop(conns);
        self.dirty();
    }

    fn stream(&self, req: &Request, c: &str, p: &str) -> R<Response> {
        let b = self.backend(c)?;
        let st = self.stat_cached(c, p, &b)?;
        if st.is_directory {
            return Err(err("EINVAL", "Is a folder"));
        }
        let size = st.size;
        let (mut start, mut end, mut partial) = (0u64, size.saturating_sub(1), false);
        if let Some(r) = req.headers.get("range") {
            if let Some(spec) = r.trim().strip_prefix("bytes=") {
                if let Some((a, z)) = spec.split_once('-') {
                    let (a, z) = (a.trim(), z.trim());
                    if !a.is_empty() {
                        partial = true;
                        start = a.parse().unwrap_or(0);
                        if !z.is_empty() {
                            end = z.parse::<u64>().unwrap_or(end).min(size.saturating_sub(1));
                        }
                    } else if !z.is_empty() {
                        partial = true;
                        start = size.saturating_sub(z.parse().unwrap_or(0));
                    }
                }
            }
            if partial && (start >= size || start > end) {
                let mut h = base_headers("text/plain");
                h.push(("Content-Range".into(), format!("bytes */{}", size)));
                return Ok(Response { status: 416, headers: h, body: Body::Empty });
            }
        }
        let len = if size > 0 { end - start + 1 } else { 0 };
        let mut h = base_headers(mime_of(p));
        h.push(("Accept-Ranges".into(), "bytes".into()));
        if partial {
            h.push(("Content-Range".into(), format!("bytes {}-{}/{}", start, end, size)));
        }
        let status = if partial { 206 } else { 200 };
        if req.method == "HEAD" {
            return Ok(Response { status, headers: h, body: Body::HeadOnly(len) });
        }
        if len == 0 {
            return Ok(Response { status, headers: h, body: Body::Empty });
        }
        let rd = b.read(p, start, Some(end))?;
        Ok(Response { status, headers: h, body: Body::Stream(rd, Some(len)) })
    }

    fn search(self: &Arc<Self>, q: &HashMap<String, String>) -> R<Response> {
        let be = self.backend(q.get("c").map(|x| x.as_str()).unwrap_or(""))?;
        let needle = norm(q.get("q").map(|x| x.as_str()).unwrap_or("")).trim().to_string();
        let start = q.get("p").filter(|x| !x.is_empty()).cloned().unwrap_or_else(|| "/".to_string());
        let skip_top = q.get("scope").map(|x| x == "sub").unwrap_or(false);
        let max = q.get("max").and_then(|v| v.parse::<usize>().ok()).unwrap_or(2000).min(5000);
        let (tx, rx) = channel::<Vec<u8>>();
        let closed = Arc::new(AtomicBool::new(false));
        let resp = ndjson_resp(rx, closed.clone());
        let _ = thread::Builder::new().stack_size(512 * 1024).spawn(move || {
            if needle.is_empty() {
                send_line(&tx, json!({ "done": true, "scanned": 0 }));
                return;
            }
            let sh = Shared {
                queue: Mutex::new(VecDeque::from(vec![start.clone()])),
                active: AtomicUsize::new(0),
                found: AtomicUsize::new(0),
                scanned: AtomicUsize::new(0),
                last_progress: Mutex::new(Instant::now()),
                closed,
                needle,
                start,
                skip_top,
                max,
            };
            thread::scope(|sc| {
                for _ in 0..4 {
                    let tx2 = tx.clone();
                    let shr = &sh;
                    let be2 = &be;
                    sc.spawn(move || search_worker(be2, shr, tx2));
                }
            });
            send_line(&tx, json!({ "done": true, "scanned": sh.scanned.load(Ordering::Relaxed), "truncated": sh.found.load(Ordering::Relaxed) >= sh.max }));
        });
        Ok(resp)
    }

    fn route(self: &Arc<Self>, req: &Request) -> R<Response> {
        let path = req.path.as_str();
        let q = &req.query;
        if req.method == "OPTIONS" {
            let mut h = base_headers("text/plain");
            h.push(("Access-Control-Allow-Headers".into(), "Content-Type, X-Token, Range".into()));
            h.push(("Access-Control-Allow-Methods".into(), "GET, POST, HEAD, OPTIONS".into()));
            return Ok(Response { status: 204, headers: h, body: Body::Empty });
        }
        if path == "/api/ping" {
            return Ok(json_resp(200, json!({ "ok": true, "version": VERSION, "engine": "rust", "protocols": backends::SUPPORTED })));
        }
        let tok = q.get("t").or_else(|| req.headers.get("x-token"));
        if tok.map(|t| t.as_str()) != Some(self.token.as_str()) {
            return Ok(json_resp(401, json!({ "error": "ETOKEN", "message": "Bad token" })));
        }
        if path.starts_with("/f/") {
            let (c, p) = path_of(path, "/f/");
            return self.stream(req, &c, &p);
        }
        if path.starts_with("/sub/") {
            let (c, p) = path_of(path, "/sub/");
            let data = read_file(&self.backend(&c)?, &p, 4 * 1048576)?;
            let vtt = subs::to_vtt(&data, &p).into_bytes();
            let mut h = base_headers("text/vtt; charset=utf-8");
            h.retain(|(k, _)| k != "Cache-Control");
            return Ok(Response { status: 200, headers: h, body: Body::Bytes(vtt) });
        }
        let body: Value = if req.method == "POST" && !req.body.is_empty() {
            serde_json::from_slice(&req.body).map_err(|e| err("EBADREQ", e.to_string()))?
        } else {
            json!({})
        };
        let qs = |k: &str| q.get(k).map(|x| x.as_str()).unwrap_or("");
        let qp = || {
            let p = qs("p");
            if p.is_empty() { "/" } else { p }
        };
        match (req.method.as_str(), path) {
            ("POST", "/api/connections") => {
                let list = body.get("connections").and_then(|v| v.as_array()).cloned().unwrap_or_default();
                self.set_connections(&list);
                Ok(ok())
            }
            ("POST", "/api/test") => {
                let cfg = body.get("connection").cloned().unwrap_or(json!({}));
                let be = backends::make(&cfg)?;
                let res = (|| -> R<Value> {
                    let info = be.test()?;
                    let top = be.list("/")?;
                    Ok(json!({ "ok": true, "info": info, "entries": top.len() }))
                })();
                be.close();
                res.map(|v| json_resp(200, v))
            }
            ("GET", "/api/list") => {
                let entries = self.backend(qs("c"))?.list(qp())?;
                Ok(json_resp(200, json!({ "entries": entries })))
            }
            ("GET", "/api/stat") => {
                let st = self.backend(qs("c"))?.stat(qp())?;
                Ok(json_resp(200, serde_json::to_value(st).unwrap_or(json!({}))))
            }
            ("GET", "/api/space") => {
                let sp = self.backend(qs("c"))?.space(qp())?;
                Ok(json_resp(200, match sp {
                    Some((t, f)) => json!({ "total": t, "free": f }),
                    None => json!({}),
                }))
            }
            ("GET", "/api/text") => {
                let data = read_file(&self.backend(qs("c"))?, qs("p"), 1048576)?;
                Ok(json_resp(200, json!({ "text": subs::decode(&data) })))
            }
            ("POST", "/api/mkdir") => {
                self.backend(s(&body, "c"))?.mkdir(s(&body, "p"))?;
                self.dirty();
                Ok(ok())
            }
            ("POST", "/api/rename") => {
                let name = s(&body, "name");
                if name.is_empty() || name.chars().any(|c| "\\/:*?\"<>|".contains(c)) {
                    return Err(err("EINVAL", "Invalid name"));
                }
                let p = s(&body, "p");
                let dir = match p.trim_end_matches('/').rfind('/') {
                    Some(i) => &p[..i],
                    None => "",
                };
                self.backend(s(&body, "c"))?.rename(p, &format!("{}/{}", dir, name))?;
                self.dirty();
                Ok(ok())
            }
            ("POST", "/api/delete") => {
                let be = self.backend(s(&body, "c"))?;
                for p in body.get("paths").and_then(|v| v.as_array()).cloned().unwrap_or_default() {
                    be.remove(p.as_str().unwrap_or(""))?;
                }
                self.dirty();
                Ok(ok())
            }
            ("POST", "/api/touch") => {
                let be = self.backend(s(&body, "c"))?;
                be.put(s(&body, "p"), Box::new(io::empty()), Some(0), false)?;
                self.dirty();
                Ok(ok())
            }
            ("POST", "/api/jobs") => {
                let c = s(&body, "c").to_string();
                let dest = body.get("dest").cloned().unwrap_or(json!({}));
                self.backend(&c)?;
                self.backend(s(&dest, "c"))?;
                let paths: Vec<String> = body.get("paths").and_then(|v| v.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(|y| y.to_string())).collect()).unwrap_or_default();
                let op = if s(&body, "op") == "move" { "move" } else { "copy" };
                let id = self.jobs.start(Spec { op: op.into(), c, paths, dest_c: s(&dest, "c").to_string(), dest_p: s(&dest, "p").to_string() });
                self.dirty();
                Ok(json_resp(200, json!({ "id": id })))
            }
            ("GET", "/api/jobs") => Ok(json_resp(200, json!({ "jobs": self.jobs.list() }))),
            ("POST", "/api/jobs/cancel") => {
                self.jobs.cancel(body.get("id").and_then(|v| v.as_u64()).unwrap_or(0));
                Ok(ok())
            }
            ("POST", "/api/jobs/clear") => {
                self.jobs.clear();
                Ok(ok())
            }
            ("GET", "/api/search") => self.search(q),
            ("POST", "/api/wol") => {
                let r = wol::wake(s(&body, "mac"), s(&body, "host"))?;
                let mut v = json!({ "ok": true });
                if let (Some(o), Some(src)) = (v.as_object_mut(), r.as_object()) {
                    for (k, x) in src {
                        o.insert(k.clone(), x.clone());
                    }
                }
                Ok(json_resp(200, v))
            }
            ("GET", "/api/arp") => Ok(json_resp(200, json!({ "mac": wol::arp(qs("host")) }))),
            // Not ported yet: report "nothing" so the UI simply hides these features.
            ("GET", "/api/media/tracks") => {
                let be = self.backend(qs("c"))?;
                embedded::tracks(&be, qs("p")).map(|v| json_resp(200, v))
            }
            ("GET", "/api/media/subs") => {
                let be = self.backend(qs("c"))?;
                let track = qs("track").parse::<u64>().map_err(|_| err("EBADREQ", "Invalid subtitle track"))?;
                let from = qs("from").parse::<f64>().unwrap_or(0.0);
                embedded::subs(&be, qs("p"), track, from).map(|v| Response {
                    status: 200,
                    headers: base_headers("application/x-ndjson; charset=utf-8"),
                    body: Body::Bytes(v),
                })
            },
            ("GET", "/api/discover") => Ok(json_resp(200, json!({ "hosts": crate::discover::discover(), "dlna": [] }))),
            ("GET", "/api/cloud") => Ok(json_resp(200, json!({ "google": false, "onedrive": false, "dropbox": false }))),
            ("GET", "/api/updated") => Ok(json_resp(200, json!({ "configs": [] }))),
            ("POST", "/api/link/start") | ("GET", "/api/link/wait") | ("POST", "/api/link/cancel") => Err(err("ENOKEY", "Cloud sign-in is not available in this build")),
            _ => Err(err("ENOENT", "No such endpoint")),
        }
    }

    pub fn handle(self: &Arc<Self>, req: &Request) -> Response {
        match self.route(req) {
            Ok(r) => r,
            Err(e) => fail(e),
        }
    }
}
