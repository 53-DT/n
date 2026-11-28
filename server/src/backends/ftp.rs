//! Plain FTP (passive mode, MLSD or LIST). A small pool of logged-in control
//! connections serves concurrent requests. FTPS is not available in this build.
use crate::backend::*;
use crate::util::*;
use serde_json::{json, Value};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const IDLE: Duration = Duration::from_secs(120);
const IO_TIMEOUT: Duration = Duration::from_secs(30);

struct Reply {
    code: u32,
    text: String,
}

struct Conn {
    ctl: BufReader<TcpStream>,
    peer: String,
    mlst: bool,
    home: String,
    banner: String,
}

type Pool = Arc<Mutex<Vec<(Conn, Instant)>>>;

pub struct Ftp {
    host: String,
    port: u16,
    user: String,
    pass: String,
    base: String,
    pool: Pool,
}

fn reply_error(r: &Reply, what: &str) -> FsError {
    let t = r.text.to_lowercase();
    let c = r.code;
    let msg = format!("{}: {} {}", what, c, r.text.split_whitespace().collect::<Vec<_>>().join(" "));
    let code = match c {
        530 | 532 | 331 | 332 => "EAUTH",
        421 | 425 | 426 => "ECONNRESET",
        521 => {
            if t.contains("not empty") { "ENOTEMPTY" } else { "EEXIST" }
        }
        450 | 550 | 553 => {
            if t.contains("not empty") {
                "ENOTEMPTY"
            } else if ["no such", "not found", "does not exist", "doesn't exist", "not exist", "cannot find", "can't find", "could not find", "couldn't find", "unavailable", "no files"]
                .iter()
                .any(|k| t.contains(k))
            {
                "ENOENT"
            } else if t.contains("exists") {
                "EEXIST"
            } else if ["permission", "denied", "not allowed", "forbidden", "read-only", "access", "not permitted", "refused"].iter().any(|k| t.contains(k)) || c == 553 {
                "EACCES"
            } else {
                "ENOENT"
            }
        }
        _ => "EIO",
    };
    err(code, msg)
}

impl Conn {
    fn read_reply(&mut self) -> R<Reply> {
        let mut raw = Vec::new();
        let n = self.ctl.read_until(b'\n', &mut raw)?;
        if n == 0 {
            return Err(err("ECONNRESET", "FTP connection closed"));
        }
        let line = String::from_utf8_lossy(&raw).to_string();
        let pre = line.get(0..3).unwrap_or("").to_string();
        let code: u32 = pre.parse().map_err(|_| err("EIO", "Bad FTP reply"))?;
        let mut text = line.get(4..).unwrap_or("").to_string();
        if line.as_bytes().get(3) == Some(&b'-') {
            loop {
                raw.clear();
                let n = self.ctl.read_until(b'\n', &mut raw)?;
                if n == 0 {
                    return Err(err("ECONNRESET", "FTP connection closed"));
                }
                let l = String::from_utf8_lossy(&raw).to_string();
                text.push_str(&l);
                if l.starts_with(&pre) && l.as_bytes().get(3) == Some(&b' ') {
                    break;
                }
            }
        }
        Ok(Reply { code, text })
    }

    fn cmd(&mut self, c: &str) -> R<Reply> {
        if c.contains('\r') || c.contains('\n') {
            return Err(err("EINVAL", "Invalid name"));
        }
        let s = self.ctl.get_mut();
        s.write_all(c.as_bytes())?;
        s.write_all(b"\r\n")?;
        self.read_reply()
    }
}

fn open_data(c: &mut Conn) -> R<TcpStream> {
    let r = c.cmd("PASV")?;
    if r.code != 227 {
        return Err(reply_error(&r, "PASV"));
    }
    let t = &r.text;
    let mut nums: Option<Vec<u32>> = None;
    for (i, ch) in t.char_indices() {
        if !ch.is_ascii_digit() {
            continue;
        }
        let run: String = t[i..].chars().take_while(|x| x.is_ascii_digit() || *x == ',').collect();
        let parts: Vec<&str> = run.split(',').collect();
        if parts.len() >= 6 {
            let v: Vec<u32> = parts.iter().take(6).filter_map(|x| x.parse().ok()).collect();
            if v.len() == 6 {
                nums = Some(v);
                break;
            }
        }
    }
    let n = nums.ok_or_else(|| err("EIO", "Bad PASV reply"))?;
    let port = (n[4] * 256 + n[5]) as u16;
    let addr: SocketAddr = format!("{}:{}", c.peer, port).parse().map_err(|_| err("EIO", "Bad data address"))?;
    let s = TcpStream::connect_timeout(&addr, Duration::from_secs(15))?;
    s.set_read_timeout(Some(IO_TIMEOUT))?;
    s.set_write_timeout(Some(IO_TIMEOUT))?;
    Ok(s)
}

fn expect_start(r: &Reply, what: &str) -> R<()> {
    if r.code == 150 || r.code == 125 { Ok(()) } else { Err(reply_error(r, what)) }
}

// ---- listing parsers ----
fn parse_mlsx_line(line: &str) -> Option<Entry> {
    let line = line.trim_end_matches(&['\r', '\n'][..]);
    let line = line.trim_start();
    let sp = line.find(' ')?;
    let (facts, name) = (&line[..sp], &line[sp + 1..]);
    let (mut ty, mut size, mut mtime) = (String::new(), 0u64, 0u64);
    for f in facts.split(';') {
        if let Some(eq) = f.find('=') {
            let k = f[..eq].to_ascii_lowercase();
            let v = &f[eq + 1..];
            match k.as_str() {
                "type" => ty = v.to_ascii_lowercase(),
                "size" | "sizd" => size = v.parse().unwrap_or(0),
                "modify" => mtime = parse_ftp_time(v),
                _ => {}
            }
        }
    }
    if ty == "cdir" || ty == "pdir" || name == "." || name == ".." || name.is_empty() {
        return None;
    }
    let dir = ty == "dir";
    Some(Entry::new(name.to_string(), dir, if dir { 0 } else { size }, mtime))
}

fn parse_unix_line(line: &str) -> Option<Entry> {
    let b = line.as_bytes();
    if b.len() < 10 || !b"-dlbcps".contains(&b[0]) {
        return None;
    }
    let mut rest = line;
    let mut f: Vec<&str> = Vec::new();
    for _ in 0..8 {
        rest = rest.trim_start();
        let end = rest.find(char::is_whitespace)?;
        f.push(&rest[..end]);
        rest = &rest[end..];
    }
    let mut name = rest.strip_prefix(' ').unwrap_or(rest.trim_start()).to_string();
    let size: u64 = f[4].parse().ok()?;
    let mon = month_index(f[5])?;
    let day: i64 = f[6].parse().ok()?;
    let mtime = if f[7].contains(':') {
        let hm: Vec<i64> = f[7].split(':').map(|x| x.parse().unwrap_or(0)).collect();
        let mut y = current_year();
        let mut t = epoch_ms(y, mon, day, hm[0], *hm.get(1).unwrap_or(&0), 0);
        if t > now_ms() + 86_400_000 {
            y -= 1;
            t = epoch_ms(y, mon, day, hm[0], *hm.get(1).unwrap_or(&0), 0);
        }
        t
    } else {
        epoch_ms(f[7].parse().unwrap_or(1970), mon, day, 0, 0, 0)
    };
    if b[0] == b'l' {
        if let Some(i) = name.find(" -> ") {
            name.truncate(i);
        }
    }
    if name == "." || name == ".." || name.is_empty() {
        return None;
    }
    let dir = b[0] == b'd';
    Some(Entry::new(name, dir, if dir { 0 } else { size }, mtime))
}

fn parse_dos_line(line: &str) -> Option<Entry> {
    // 01-02-24  03:04PM       <DIR>          name   |   01-02-2024 03:04PM 1234 name
    let mut rest = line.trim_start();
    let mut t: Vec<&str> = Vec::new();
    for _ in 0..3 {
        let end = rest.find(char::is_whitespace)?;
        t.push(&rest[..end]);
        rest = rest[end..].trim_start();
    }
    let name = rest.to_string();
    let d: Vec<i64> = t[0].split('-').map(|x| x.parse().unwrap_or(-1)).collect();
    if d.len() != 3 || d.iter().any(|x| *x < 0) || name.is_empty() {
        return None;
    }
    let y = if d[2] < 100 { if d[2] < 70 { 2000 + d[2] } else { 1900 + d[2] } } else { d[2] };
    let up = t[1].to_ascii_uppercase();
    let pm = up.ends_with("PM");
    let hm: Vec<i64> = up.trim_end_matches(|c| c == 'A' || c == 'P' || c == 'M').split(':').map(|x| x.parse().unwrap_or(0)).collect();
    let mut h = hm[0] % 12;
    if pm {
        h += 12;
    }
    let mtime = epoch_ms(y, d[0], d[1], h, *hm.get(1).unwrap_or(&0), 0);
    let dir = t[2].eq_ignore_ascii_case("<dir>");
    let size = if dir { 0 } else { t[2].replace(',', "").parse().unwrap_or(0) };
    if name == "." || name == ".." {
        return None;
    }
    Some(Entry::new(name, dir, size, mtime))
}

fn parse_listing(text: &str, mlsx: bool) -> Vec<Entry> {
    text.lines()
        .filter_map(|l| {
            let l = l.trim_end_matches('\r');
            if l.is_empty() {
                None
            } else if mlsx {
                parse_mlsx_line(l)
            } else {
                parse_unix_line(l).or_else(|| parse_dos_line(l))
            }
        })
        .collect()
}

impl Ftp {
    pub fn new(cfg: &Value) -> R<Ftp> {
        let s = |k: &str| cfg.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
        let host = s("host");
        if host.is_empty() {
            return Err(err("EBADREQ", "Missing host"));
        }
        let port = cfg.get("port").and_then(|v| v.as_u64()).unwrap_or(21) as u16;
        Ok(Ftp { host, port, user: s("user"), pass: s("password"), base: s("path"), pool: Arc::new(Mutex::new(Vec::new())) })
    }

    fn connect(&self) -> R<Conn> {
        let addr = (self.host.as_str(), self.port)
            .to_socket_addrs()
            .map_err(|e| err("ENOTFOUND", e.to_string()))?
            .find(|a| a.is_ipv4())
            .ok_or_else(|| err("ENOTFOUND", "Host not found"))?;
        let s = TcpStream::connect_timeout(&addr, Duration::from_secs(15))?;
        s.set_nodelay(true).ok();
        s.set_read_timeout(Some(IO_TIMEOUT))?;
        s.set_write_timeout(Some(IO_TIMEOUT))?;
        let mut c = Conn { ctl: BufReader::new(s), peer: addr.ip().to_string(), mlst: false, home: "/".into(), banner: String::new() };
        let r = c.read_reply()?;
        if r.code != 220 {
            return Err(reply_error(&r, "greeting"));
        }
        c.banner = r.text.trim().to_string();
        let user = if self.user.is_empty() { "anonymous".to_string() } else { self.user.clone() };
        let r = c.cmd(&format!("USER {}", user))?;
        if r.code == 331 || r.code == 332 {
            let pw = if self.pass.is_empty() && self.user.is_empty() { "anonymous@".to_string() } else { self.pass.clone() };
            let r = c.cmd(&format!("PASS {}", pw))?;
            if r.code / 100 != 2 {
                return Err(if r.code == 530 { err("EAUTH", "Wrong user name or password") } else { reply_error(&r, "login") });
            }
        } else if r.code / 100 != 2 {
            return Err(reply_error(&r, "login"));
        }
        if let Ok(f) = c.cmd("FEAT") {
            if f.code == 211 {
                c.mlst = f.text.to_ascii_uppercase().contains("MLST");
            }
        }
        let _ = c.cmd("OPTS UTF8 ON");
        let _ = c.cmd("TYPE I");
        if let Ok(r) = c.cmd("PWD") {
            if r.code == 257 {
                if let Some(a) = r.text.find('"') {
                    if let Some(b) = r.text[a + 1..].find('"') {
                        c.home = r.text[a + 1..a + 1 + b].to_string();
                    }
                }
            }
        }
        Ok(c)
    }

    /// (connection, came from the pool)
    fn acquire(&self) -> R<(Conn, bool)> {
        loop {
            let item = self.pool.lock().unwrap().pop();
            match item {
                Some((mut c, t)) => {
                    let age = t.elapsed();
                    if age > IDLE {
                        continue;
                    }
                    if age > Duration::from_secs(10) && !c.cmd("NOOP").map(|r| r.code == 200).unwrap_or(false) {
                        continue;
                    }
                    return Ok((c, true));
                }
                None => return Ok((self.connect()?, false)),
            }
        }
    }

    fn release(&self, c: Conn) {
        let mut p = self.pool.lock().unwrap();
        p.push((c, Instant::now()));
        while p.len() > 4 {
            p.remove(0);
        }
    }

    fn with_conn<T, F: Fn(&mut Conn) -> R<T>>(&self, f: F) -> R<T> {
        let mut last: Option<FsError> = None;
        for _ in 0..2 {
            let (mut c, pooled) = self.acquire()?;
            match f(&mut c) {
                Ok(v) => {
                    self.release(c);
                    return Ok(v);
                }
                Err(e) => {
                    let broken = e.code == "ECONNRESET" || e.code == "ETIMEDOUT" || e.code == "EIO" && e.msg.contains("reply");
                    if !broken {
                        self.release(c);
                        return Err(e);
                    }
                    if !pooled {
                        return Err(e);
                    }
                    last = Some(e);
                }
            }
        }
        Err(last.unwrap_or_else(|| err("EIO", "FTP failed")))
    }

    fn map(&self, home: &str, p: &str) -> String {
        let base = if self.base.is_empty() { home } else { self.base.as_str() };
        let base = base.trim_end_matches('/');
        let rel = p.trim_matches('/');
        if rel.is_empty() {
            if base.is_empty() { "/".to_string() } else { base.to_string() }
        } else {
            format!("{}/{}", base, rel)
        }
    }

    fn list_raw(c: &mut Conn, path: &str) -> R<Vec<u8>> {
        let mut data = open_data(c)?;
        let cmd = if c.mlst { format!("MLSD {}", path) } else { format!("LIST {}", path) };
        let r = c.cmd(&cmd)?;
        expect_start(&r, "LIST")?;
        let mut buf = Vec::new();
        data.read_to_end(&mut buf)?;
        drop(data);
        let r = c.read_reply()?;
        if r.code / 100 != 2 {
            return Err(reply_error(&r, "LIST"));
        }
        Ok(buf)
    }

    /// Open a RETR data connection. Retries once on a stale pooled connection.
    fn open_retr(&self, p: &str, start: u64) -> R<(Conn, TcpStream)> {
        let mut last = None;
        for _ in 0..2 {
            let (mut c, pooled) = self.acquire()?;
            let path = self.map(&c.home, p);
            let res = (|| -> R<TcpStream> {
                let data = open_data(&mut c)?;
                if start > 0 {
                    let r = c.cmd(&format!("REST {}", start))?;
                    if r.code != 350 {
                        return Err(reply_error(&r, "REST"));
                    }
                }
                let r = c.cmd(&format!("RETR {}", path))?;
                expect_start(&r, "RETR")?;
                Ok(data)
            })();
            match res {
                Ok(d) => return Ok((c, d)),
                Err(e) => {
                    let broken = e.code == "ECONNRESET" || e.code == "ETIMEDOUT";
                    if !broken {
                        self.release(c);
                        return Err(e);
                    }
                    if !pooled {
                        return Err(e);
                    }
                    last = Some(e);
                }
            }
        }
        Err(last.unwrap_or_else(|| err("EIO", "FTP failed")))
    }
}

struct FtpReader {
    data: Option<TcpStream>,
    conn: Option<Conn>,
    left: Option<u64>,
    pool: Pool,
}

impl FtpReader {
    fn finish(&mut self, clean: bool) {
        self.data.take();
        if let Some(mut c) = self.conn.take() {
            if clean {
                c.ctl.get_ref().set_read_timeout(Some(Duration::from_secs(10))).ok();
                if let Ok(r) = c.read_reply() {
                    if r.code / 100 == 2 {
                        c.ctl.get_ref().set_read_timeout(Some(IO_TIMEOUT)).ok();
                        let mut p = self.pool.lock().unwrap();
                        p.push((c, Instant::now()));
                        while p.len() > 4 {
                            p.remove(0);
                        }
                    }
                }
            }
        }
    }
}

impl Read for FtpReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.data.is_none() {
            return Ok(0);
        }
        let mut max = buf.len();
        if let Some(l) = self.left {
            if l == 0 {
                self.finish(false);
                return Ok(0);
            }
            if l < max as u64 {
                max = l as usize;
            }
        }
        let n = match self.data.as_mut() {
            Some(d) => d.read(&mut buf[..max])?,
            None => 0,
        };
        if n == 0 {
            self.finish(true);
            return Ok(0);
        }
        if let Some(l) = self.left.as_mut() {
            *l -= n as u64;
        }
        Ok(n)
    }
}

impl Drop for FtpReader {
    fn drop(&mut self) {
        self.finish(false);
    }
}

fn parse_mlst_reply(text: &str) -> Option<Stat> {
    for line in text.lines() {
        let t = line.trim_start();
        let low = t.to_ascii_lowercase();
        if low.contains("type=") && t.contains(';') {
            // the name part may be missing for MLST of a single object; add a dummy
            let probe = if t.contains("; ") { t.to_string() } else { format!("{} x", t) };
            if let Some(e) = parse_mlsx_line(&probe) {
                return Some(Stat { is_directory: e.is_directory, size: e.size, mtime: e.mtime });
            }
            let mut dir = false;
            let (mut size, mut mtime) = (0, 0);
            for f in t.split(';') {
                let fl = f.to_ascii_lowercase();
                if fl.starts_with("type=dir") || fl.starts_with("type=cdir") {
                    dir = true;
                }
                if let Some(v) = fl.strip_prefix("size=") {
                    size = v.trim().parse().unwrap_or(0);
                }
                if let Some(v) = fl.strip_prefix("modify=") {
                    mtime = parse_ftp_time(v.trim());
                }
            }
            return Some(Stat { is_directory: dir, size, mtime });
        }
    }
    None
}

impl Backend for Ftp {
    fn test(&self) -> R<Value> {
        let c = self.connect()?;
        let info = json!({ "server": c.banner, "mlst": c.mlst, "tls": false });
        self.release(c);
        Ok(info)
    }

    fn list(&self, p: &str) -> R<Vec<Entry>> {
        self.with_conn(|c| {
            let path = self.map(&c.home, p);
            let raw = Ftp::list_raw(c, &path)?;
            Ok(parse_listing(&String::from_utf8_lossy(&raw), c.mlst))
        })
    }

    fn stat(&self, p: &str) -> R<Stat> {
        if p.trim_matches('/').is_empty() {
            return Ok(Stat { is_directory: true, size: 0, mtime: 0 });
        }
        self.with_conn(|c| {
            let path = self.map(&c.home, p);
            if c.mlst {
                let r = c.cmd(&format!("MLST {}", path))?;
                if r.code == 250 {
                    if let Some(s) = parse_mlst_reply(&r.text) {
                        return Ok(s);
                    }
                } else {
                    return Err(reply_error(&r, "MLST"));
                }
            }
            let r = c.cmd(&format!("SIZE {}", path))?;
            if r.code == 213 {
                let size: u64 = r.text.trim().parse().unwrap_or(0);
                let mtime = match c.cmd(&format!("MDTM {}", path)) {
                    Ok(m) if m.code == 213 => parse_ftp_time(m.text.trim()),
                    _ => 0,
                };
                return Ok(Stat { is_directory: false, size, mtime });
            }
            let r = c.cmd(&format!("CWD {}", path))?;
            if r.code / 100 == 2 {
                let home = c.home.clone();
                let _ = c.cmd(&format!("CWD {}", home));
                return Ok(Stat { is_directory: true, size: 0, mtime: 0 });
            }
            Err(err("ENOENT", "No such file or folder"))
        })
    }

    fn read(&self, p: &str, start: u64, end: Option<u64>) -> R<Box<dyn Read + Send>> {
        let (c, data) = self.open_retr(p, start)?;
        let left = end.map(|e| if e + 1 > start { e + 1 - start } else { 0 });
        Ok(Box::new(FtpReader { data: Some(data), conn: Some(c), left, pool: self.pool.clone() }))
    }

    fn mkdir(&self, p: &str) -> R<()> {
        self.with_conn(|c| {
            let path = self.map(&c.home, p);
            let r = c.cmd(&format!("MKD {}", path))?;
            if r.code / 100 == 2 { Ok(()) } else { Err(reply_error(&r, "MKD")) }
        })
    }

    fn rename(&self, from: &str, to: &str) -> R<()> {
        self.with_conn(|c| {
            let a = self.map(&c.home, from);
            let b = self.map(&c.home, to);
            let r = c.cmd(&format!("RNFR {}", a))?;
            if r.code != 350 {
                return Err(reply_error(&r, "RNFR"));
            }
            let r = c.cmd(&format!("RNTO {}", b))?;
            if r.code / 100 == 2 { Ok(()) } else { Err(reply_error(&r, "RNTO")) }
        })
    }

    fn remove(&self, p: &str) -> R<()> {
        let st = self.stat(p)?;
        if st.is_directory {
            for e in self.list(p)? {
                self.remove(&join_path(p, &e.name))?;
            }
            self.with_conn(|c| {
                let path = self.map(&c.home, p);
                let r = c.cmd(&format!("RMD {}", path))?;
                if r.code / 100 == 2 { Ok(()) } else { Err(reply_error(&r, "RMD")) }
            })
        } else {
            self.with_conn(|c| {
                let path = self.map(&c.home, p);
                let r = c.cmd(&format!("DELE {}", path))?;
                if r.code / 100 == 2 { Ok(()) } else { Err(reply_error(&r, "DELE")) }
            })
        }
    }

    fn put(&self, p: &str, data: Box<dyn Read + Send>, _size: Option<u64>, overwrite: bool) -> R<()> {
        let mut data = data;
        if !overwrite {
            match self.stat(p) {
                Ok(_) => return Err(err("EEXIST", "Already exists")),
                Err(e) if e.code == "ENOENT" => {}
                Err(e) => return Err(e),
            }
        }
        let (mut c, _) = self.acquire()?;
        let path = self.map(&c.home, p);
        let mut ds = open_data(&mut c)?;
        let r = c.cmd(&format!("STOR {}", path))?;
        expect_start(&r, "STOR")?;
        let res = io::copy(&mut data, &mut ds);
        let _ = ds.flush();
        drop(ds);
        res?;
        let r = c.read_reply()?;
        if r.code / 100 != 2 {
            return Err(reply_error(&r, "STOR"));
        }
        self.release(c);
        Ok(())
    }

    fn close(&self) {
        self.pool.lock().unwrap().clear();
    }
}
