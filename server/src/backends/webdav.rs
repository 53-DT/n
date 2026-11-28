//! WebDAV (also Nextcloud / ownCloud): PROPFIND listing, ranged GET, PUT,
//! MKCOL, MOVE, DELETE. Basic and Digest authentication.
use crate::backend::*;
use crate::httpc::*;
use crate::util::*;
use base64::Engine;
use md5::{Digest as _, Md5};
use serde_json::{json, Value};
use std::io::Read;
use std::sync::Mutex;
use url::Url;

enum Auth {
    None,
    Basic(String),
    Digest { user: String, pass: String, realm: String, nonce: String, opaque: Option<String>, qop: bool, nc: u32 },
}

pub struct WebDav {
    base: String, // always ends with '/'
    base_path: String,
    user: String,
    pass: String,
    auth: Mutex<Auth>,
    agent: ureq::Agent,
}

fn md5hex(s: &str) -> String {
    let mut h = Md5::new();
    h.update(s.as_bytes());
    hex(&h.finalize())
}

fn parse_challenge(h: &str) -> Option<Vec<(String, String)>> {
    let rest = h.trim();
    if !rest.get(0..6)?.eq_ignore_ascii_case("digest") {
        return None;
    }
    let mut out = Vec::new();
    let mut chars = rest[6..].chars().peekable();
    loop {
        while matches!(chars.peek(), Some(c) if c.is_whitespace() || *c == ',') {
            chars.next();
        }
        let mut key = String::new();
        while let Some(&c) = chars.peek() {
            if c == '=' {
                break;
            }
            key.push(c);
            chars.next();
        }
        if chars.next().is_none() {
            break;
        }
        let mut val = String::new();
        if chars.peek() == Some(&'"') {
            chars.next();
            while let Some(c) = chars.next() {
                if c == '\\' {
                    if let Some(n) = chars.next() {
                        val.push(n);
                    }
                } else if c == '"' {
                    break;
                } else {
                    val.push(c);
                }
            }
        } else {
            while let Some(&c) = chars.peek() {
                if c == ',' {
                    break;
                }
                val.push(c);
                chars.next();
            }
        }
        out.push((key.trim().to_ascii_lowercase(), val.trim().to_string()));
    }
    Some(out)
}

fn status_error(status: u16, what: &str) -> FsError {
    let msg = format!("{}: HTTP {}", what, status);
    match status {
        401 => err("EAUTH", format!("Wrong user name or password ({})", msg)),
        403 | 423 => err("EACCES", format!("Permission denied ({})", msg)),
        404 | 410 | 409 => err("ENOENT", format!("Not found ({})", msg)),
        412 => err("EEXIST", format!("Already exists ({})", msg)),
        405 => err("EEXIST", format!("Not allowed / already exists ({})", msg)),
        408 | 504 => err("ETIMEDOUT", format!("Timed out ({})", msg)),
        _ => err("EIO", msg),
    }
}

fn find_text(n: roxmltree::Node, name: &str) -> Option<String> {
    n.descendants()
        .filter(|d| d.is_element() && d.tag_name().name().eq_ignore_ascii_case(name))
        .filter_map(|d| d.text())
        .map(|t| t.trim().to_string())
        .find(|t| !t.is_empty())
}

impl WebDav {
    pub fn new(cfg: &Value) -> R<WebDav> {
        let s = |k: &str| cfg.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
        let mut base = s("url");
        if base.is_empty() {
            return Err(err("EBADREQ", "Missing server URL"));
        }
        if !base.contains("://") {
            base = format!("https://{}", base);
        }
        if !base.ends_with('/') {
            base.push('/');
        }
        let u = Url::parse(&base).map_err(|e| err("EBADREQ", format!("Bad URL: {}", e)))?;
        let base_path = crate::http::decode(u.path());
        let (user, pass) = (s("user"), s("password"));
        let auth = if user.is_empty() {
            Auth::None
        } else {
            Auth::Basic(format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{}:{}", user, pass))))
        };
        Ok(WebDav { base, base_path, user, pass, auth: Mutex::new(auth), agent: agent() })
    }

    fn url_for(&self, p: &str, dir: bool) -> String {
        let rel = p.trim_matches('/');
        let mut u = format!("{}{}", self.base, enc_path(rel));
        if dir && !rel.is_empty() && !u.ends_with('/') {
            u.push('/');
        }
        u
    }

    fn auth_header(&self, method: &str, url: &str) -> Option<String> {
        let mut a = self.auth.lock().unwrap();
        match &mut *a {
            Auth::None => None,
            Auth::Basic(h) => Some(h.clone()),
            Auth::Digest { user, pass, realm, nonce, opaque, qop, nc } => {
                let uri = match Url::parse(url) {
                    Ok(u) => match u.query() {
                        Some(q) => format!("{}?{}", u.path(), q),
                        None => u.path().to_string(),
                    },
                    Err(_) => "/".to_string(),
                };
                *nc += 1;
                let ncs = format!("{:08x}", *nc);
                let cnonce = format!("{:016x}", now_ms().wrapping_mul(2654435761));
                let ha1 = md5hex(&format!("{}:{}:{}", user, realm, pass));
                let ha2 = md5hex(&format!("{}:{}", method, uri));
                let mut h;
                if *qop {
                    let resp = md5hex(&format!("{}:{}:{}:{}:auth:{}", ha1, nonce, ncs, cnonce, ha2));
                    h = format!(
                        "Digest username=\"{}\", realm=\"{}\", nonce=\"{}\", uri=\"{}\", algorithm=MD5, response=\"{}\", qop=auth, nc={}, cnonce=\"{}\"",
                        user, realm, nonce, uri, resp, ncs, cnonce
                    );
                } else {
                    let resp = md5hex(&format!("{}:{}:{}", ha1, nonce, ha2));
                    h = format!("Digest username=\"{}\", realm=\"{}\", nonce=\"{}\", uri=\"{}\", response=\"{}\"", user, realm, nonce, uri, resp);
                }
                if let Some(o) = opaque {
                    h.push_str(&format!(", opaque=\"{}\"", o));
                }
                Some(h)
            }
        }
    }

    fn once(&self, method: &str, url: &str, hdrs: &[(&str, String)], payload: Payload) -> R<ureq::Response> {
        let mut req = self.agent.request(method, url);
        for (k, v) in hdrs {
            req = req.set(k, v);
        }
        if let Some(a) = self.auth_header(method, url) {
            req = req.set("Authorization", &a);
        }
        send(req, payload)
    }

    fn call(&self, method: &str, url: &str, hdrs: &[(&str, String)], payload: Payload) -> R<ureq::Response> {
        let retryable = !matches!(payload, Payload::Stream(_));
        let saved = if let Payload::Bytes(b) = &payload { Some(b.clone()) } else { None };
        let resp = self.once(method, url, hdrs, payload)?;
        if resp.status() == 401 && retryable && !self.user.is_empty() {
            if let Some(ch) = resp.header("WWW-Authenticate").and_then(parse_challenge) {
                let get = |k: &str| ch.iter().find(|(a, _)| a == k).map(|(_, v)| v.clone());
                if let (Some(realm), Some(nonce)) = (get("realm"), get("nonce")) {
                    let qop = get("qop").map(|q| q.split(',').any(|x| x.trim() == "auth")).unwrap_or(false);
                    *self.auth.lock().unwrap() =
                        Auth::Digest { user: self.user.clone(), pass: self.pass.clone(), realm, nonce, opaque: get("opaque"), qop, nc: 0 };
                    let p2 = match saved {
                        Some(b) => Payload::Bytes(b),
                        None => Payload::None,
                    };
                    return self.once(method, url, hdrs, p2);
                }
            }
        }
        Ok(resp)
    }

    fn propfind(&self, p: &str, depth: &str, dir: bool, body: &str) -> R<roxmltree_owned::Doc> {
        let url = self.url_for(p, dir);
        let resp = self.call("PROPFIND", &url, &[("Depth", depth.to_string()), ("Content-Type", "application/xml".to_string())], Payload::Bytes(body.as_bytes().to_vec()))?;
        let st = resp.status();
        if st != 207 && st != 200 {
            return Err(status_error(st, "PROPFIND"));
        }
        let text = body_text(resp, 32 * 1024 * 1024)?;
        Ok(roxmltree_owned::Doc { text, url })
    }

    fn parse_responses(&self, doc: &roxmltree_owned::Doc) -> R<Vec<(String, Entry)>> {
        let d = roxmltree::Document::parse(&doc.text).map_err(|e| err("EIO", format!("Bad WebDAV answer: {}", e)))?;
        let mut out = Vec::new();
        for r in d.descendants().filter(|n| n.is_element() && n.tag_name().name().eq_ignore_ascii_case("response")) {
            let href = match find_text(r, "href") {
                Some(h) => h,
                None => continue,
            };
            let raw_path = if href.contains("://") {
                Url::parse(&href).map(|u| u.path().to_string()).unwrap_or(href.clone())
            } else {
                href.split('?').next().unwrap_or("").to_string()
            };
            let path = crate::http::decode(&raw_path);
            let name = path.trim_end_matches('/').rsplit('/').next().unwrap_or("").to_string();
            let is_dir = r.descendants().any(|n| n.is_element() && n.tag_name().name().eq_ignore_ascii_case("collection"));
            let size: u64 = find_text(r, "getcontentlength").and_then(|s| s.parse().ok()).unwrap_or(0);
            let mtime = find_text(r, "getlastmodified").map(|s| parse_http_date(&s)).unwrap_or(0);
            out.push((path, Entry::new(name, is_dir, if is_dir { 0 } else { size }, mtime)));
        }
        Ok(out)
    }

    fn dest_url(&self, p: &str, dir: bool) -> String {
        self.url_for(p, dir)
    }
}

/// Tiny owner for the response text so roxmltree borrows stay local.
mod roxmltree_owned {
    pub struct Doc {
        pub text: String,
        pub url: String,
    }
}

const PROPS: &str = "<?xml version=\"1.0\" encoding=\"utf-8\"?><d:propfind xmlns:d=\"DAV:\"><d:prop><d:resourcetype/><d:getcontentlength/><d:getlastmodified/></d:prop></d:propfind>";

impl Backend for WebDav {
    fn test(&self) -> R<Value> {
        let doc = self.propfind("/", "0", true, PROPS)?;
        let _ = self.parse_responses(&doc)?;
        Ok(json!({ "server": self.base }))
    }

    fn list(&self, p: &str) -> R<Vec<Entry>> {
        let doc = self.propfind(p, "1", true, PROPS)?;
        let want = crate::http::decode(Url::parse(&doc.url).map(|u| u.path().to_string()).unwrap_or_default().as_str());
        let want = want.trim_matches('/').to_string();
        let mut out = Vec::new();
        for (path, e) in self.parse_responses(&doc)? {
            if path.trim_matches('/') == want || e.name.is_empty() {
                continue;
            }
            out.push(e);
        }
        Ok(out)
    }

    fn stat(&self, p: &str) -> R<Stat> {
        if p.trim_matches('/').is_empty() {
            return Ok(Stat { is_directory: true, size: 0, mtime: 0 });
        }
        let doc = self.propfind(p, "0", false, PROPS)?;
        let v = self.parse_responses(&doc)?;
        match v.into_iter().next() {
            Some((_, e)) => Ok(Stat { is_directory: e.is_directory, size: e.size, mtime: e.mtime }),
            None => Err(err("ENOENT", "Not found")),
        }
    }

    fn read(&self, p: &str, start: u64, end: Option<u64>) -> R<Box<dyn Read + Send>> {
        let url = self.url_for(p, false);
        let mut hdrs: Vec<(&str, String)> = Vec::new();
        if start > 0 || end.is_some() {
            hdrs.push(("Range", match end {
                Some(e) => format!("bytes={}-{}", start, e),
                None => format!("bytes={}-", start),
            }));
        }
        let resp = self.call("GET", &url, &hdrs, Payload::None)?;
        let st = resp.status();
        if st != 200 && st != 206 {
            return Err(status_error(st, "GET"));
        }
        let mut rd = resp.into_reader();
        if st == 200 && start > 0 {
            // server ignored the Range header: skip ahead
            std::io::copy(&mut (&mut rd).take(start), &mut std::io::sink())?;
        }
        match end {
            Some(e) => Ok(Box::new(rd.take(e + 1 - start))),
            None => Ok(Box::new(rd)),
        }
    }

    fn mkdir(&self, p: &str) -> R<()> {
        let resp = self.call("MKCOL", &self.url_for(p, true), &[], Payload::None)?;
        match resp.status() {
            200 | 201 | 204 => Ok(()),
            405 => Err(err("EEXIST", "Already exists")),
            s => Err(status_error(s, "MKCOL")),
        }
    }

    fn rename(&self, from: &str, to: &str) -> R<()> {
        let is_dir = self.stat(from).map(|s| s.is_directory).unwrap_or(false);
        let resp = self.call("MOVE", &self.url_for(from, is_dir), &[("Destination", self.dest_url(to, is_dir)), ("Overwrite", "F".to_string())], Payload::None)?;
        match resp.status() {
            200 | 201 | 204 => Ok(()),
            s => Err(status_error(s, "MOVE")),
        }
    }

    fn remove(&self, p: &str) -> R<()> {
        let is_dir = self.stat(p).map(|s| s.is_directory).unwrap_or(false);
        let resp = self.call("DELETE", &self.url_for(p, is_dir), &[], Payload::None)?;
        match resp.status() {
            200 | 202 | 204 => Ok(()),
            s => Err(status_error(s, "DELETE")),
        }
    }

    fn put(&self, p: &str, data: Box<dyn Read + Send>, size: Option<u64>, overwrite: bool) -> R<()> {
        let url = self.url_for(p, false);
        let mut hdrs: Vec<(&str, String)> = Vec::new();
        if !overwrite {
            hdrs.push(("If-None-Match", "*".to_string()));
        }
        let payload = match size {
            Some(n) if n == 0 => Payload::Bytes(Vec::new()),
            Some(n) => {
                hdrs.push(("Content-Length", n.to_string()));
                Payload::Stream(data)
            }
            None => {
                let mut buf = Vec::new();
                let mut data = data;
                (&mut data).take(256 * 1024 * 1024).read_to_end(&mut buf)?;
                Payload::Bytes(buf)
            }
        };
        let resp = self.call("PUT", &url, &hdrs, payload)?;
        match resp.status() {
            200 | 201 | 204 => Ok(()),
            412 => Err(err("EEXIST", "Already exists")),
            s => Err(status_error(s, "PUT")),
        }
    }

    fn space(&self, p: &str) -> R<Option<(u64, u64)>> {
        let body = "<?xml version=\"1.0\"?><d:propfind xmlns:d=\"DAV:\"><d:prop><d:quota-available-bytes/><d:quota-used-bytes/></d:prop></d:propfind>";
        let doc = match self.propfind(p, "0", true, body) {
            Ok(d) => d,
            Err(_) => return Ok(None),
        };
        let d = match roxmltree::Document::parse(&doc.text) {
            Ok(d) => d,
            Err(_) => return Ok(None),
        };
        let root = d.root();
        let free: Option<u64> = find_text(root, "quota-available-bytes").and_then(|s| s.parse().ok());
        let used: u64 = find_text(root, "quota-used-bytes").and_then(|s| s.parse().ok()).unwrap_or(0);
        Ok(free.map(|f| (f + used, f)))
    }
}
