//! High-level SMB client: reconnecting session, shares, directories, files.
use super::conn::*;
use super::ntlm::utf16;
use crate::backend::*;
use crate::util::*;
use std::collections::HashMap;
use std::io::{self, Read};
use std::sync::{Arc, Mutex};

const ACC_LIST_DIR: u32 = 0x0010_0081;
const ACC_READ: u32 = 0x0012_0089;
const ACC_WRITE: u32 = 0x0012_019f;
const ACC_STAT: u32 = 0x0010_0080;
const ACC_DELETE: u32 = 0x0011_0080;
const ACC_PIPE: u32 = 0x0012_019f;
const DISP_OPEN: u32 = 1;
const DISP_CREATE: u32 = 2;
const DISP_OVERWRITE_IF: u32 = 5;
const OPT_DIR: u32 = 0x1;
const OPT_NON_DIR: u32 = 0x40;
const OPT_OPEN_REPARSE: u32 = 0x200000;
const ATTR_DIR: u32 = 0x10;
const ATTR_HIDDEN: u32 = 0x2;
const ATTR_SYSTEM: u32 = 0x4;

fn filetime(v: u64) -> u64 {
    if v < 116_444_736_000_000_000 { 0 } else { (v - 116_444_736_000_000_000) / 10000 }
}

fn smb_path(p: &str) -> String {
    p.replace('/', "\\").trim_matches('\\').to_string()
}

pub struct Created {
    pub file_id: [u8; 16],
    pub size: u64,
    pub mtime: u64,
    pub is_dir: bool,
}

pub struct Sess {
    pub conn: Conn,
    trees: HashMap<String, u32>,
    pub gen: u64,
    host: String,
}

struct Inner {
    sess: Option<Sess>,
    gen: u64,
    form: Option<usize>,
}

pub struct SmbClient {
    host: String,
    port: u16,
    user: String,
    password: String,
    domain: String,
    inner: Mutex<Inner>,
}

impl Sess {
    pub fn host(&self) -> &str {
        &self.host
    }

    fn tree(&mut self, share: &str) -> R<u32> {
        let key = share.to_lowercase();
        if let Some(t) = self.trees.get(&key) {
            return Ok(*t);
        }
        let path = utf16(&format!("\\\\{}\\{}", self.host, share));
        let mut b = vec![0u8; 8];
        b[0..2].copy_from_slice(&9u16.to_le_bytes());
        b[4..6].copy_from_slice(&72u16.to_le_bytes());
        b[6..8].copy_from_slice(&(path.len() as u16).to_le_bytes());
        b.extend_from_slice(&path);
        let r = self.conn.request(TREE_CONNECT, &b, 0, 0, &[])?;
        if r.u32at(4) & 0x8000 != 0 {
            return Err(err("EAUTH", "This share requires encryption, which is not supported"));
        }
        let id = le32(&r.raw, 36);
        self.trees.insert(key, id);
        Ok(id)
    }

    fn create(&mut self, tid: u32, path: &str, access: u32, disp: u32, opts: u32, attrs: u32) -> R<Created> {
        let n = utf16(&smb_path(path));
        let mut f = vec![0u8; 56];
        f[0..2].copy_from_slice(&57u16.to_le_bytes());
        f[4..8].copy_from_slice(&2u32.to_le_bytes());
        f[24..28].copy_from_slice(&access.to_le_bytes());
        f[28..32].copy_from_slice(&attrs.to_le_bytes());
        f[32..36].copy_from_slice(&7u32.to_le_bytes());
        f[36..40].copy_from_slice(&disp.to_le_bytes());
        f[40..44].copy_from_slice(&opts.to_le_bytes());
        f[44..46].copy_from_slice(&120u16.to_le_bytes());
        f[46..48].copy_from_slice(&(n.len() as u16).to_le_bytes());
        if n.is_empty() {
            f.push(0);
        } else {
            f.extend_from_slice(&n);
        }
        let r = self.conn.request(CREATE, &f, tid, 0, &[])?;
        let b = r.body();
        let mut id = [0u8; 16];
        id.copy_from_slice(&b[64..80]);
        let attrs = le32(b, 56);
        Ok(Created { file_id: id, size: le64(b, 48), mtime: filetime(le64(b, 24)), is_dir: attrs & ATTR_DIR != 0 })
    }

    fn close_h(&mut self, tid: u32, id: &[u8; 16]) {
        let mut b = vec![0u8; 24];
        b[0..2].copy_from_slice(&24u16.to_le_bytes());
        b[8..24].copy_from_slice(id);
        let _ = self.conn.request(CLOSE, &b, tid, 0, &[]);
    }

    fn read_raw(&mut self, tid: u32, id: &[u8; 16], offset: u64, length: u32) -> R<(Vec<u8>, u32)> {
        let mut b = vec![0u8; 49];
        b[0..2].copy_from_slice(&49u16.to_le_bytes());
        b[2] = 0x50;
        b[4..8].copy_from_slice(&length.to_le_bytes());
        b[8..16].copy_from_slice(&offset.to_le_bytes());
        b[16..32].copy_from_slice(id);
        let r = self.conn.request(READ, &b, tid, length, &[ST_END_OF_FILE, ST_BUFFER_OVERFLOW])?;
        if r.status == ST_END_OF_FILE {
            return Ok((Vec::new(), r.status));
        }
        let off = r.raw[64 + 2] as usize;
        let len = r.u32at(4) as usize;
        let data = r.raw.get(off..off + len).ok_or_else(|| err("EIO", "Short SMB read"))?.to_vec();
        Ok((data, r.status))
    }

    fn write_at(&mut self, tid: u32, id: &[u8; 16], offset: u64, data: &[u8]) -> R<()> {
        let mut b = vec![0u8; 48];
        b[0..2].copy_from_slice(&49u16.to_le_bytes());
        b[2..4].copy_from_slice(&112u16.to_le_bytes());
        b[4..8].copy_from_slice(&(data.len() as u32).to_le_bytes());
        b[8..16].copy_from_slice(&offset.to_le_bytes());
        b[16..32].copy_from_slice(id);
        b.extend_from_slice(data);
        let r = self.conn.request(WRITE, &b, tid, data.len() as u32, &[])?;
        if r.u32at(4) as usize != data.len() {
            return Err(err("EIO", "Short SMB write"));
        }
        Ok(())
    }

    fn set_info(&mut self, tid: u32, id: &[u8; 16], class: u8, data: &[u8]) -> R<()> {
        let mut b = vec![0u8; 32];
        b[0..2].copy_from_slice(&33u16.to_le_bytes());
        b[2] = 1;
        b[3] = class;
        b[4..8].copy_from_slice(&(data.len() as u32).to_le_bytes());
        b[8..10].copy_from_slice(&96u16.to_le_bytes());
        b[16..32].copy_from_slice(id);
        b.extend_from_slice(data);
        self.conn.request(SET_INFO, &b, tid, 0, &[])?;
        Ok(())
    }

    fn chunk(&self, write: bool) -> u32 {
        let m = if write { self.conn.max_write } else { self.conn.max_read };
        let cap = if self.conn.multi_credit { 1_048_576 } else { 65536 };
        self.conn.max_len(m.min(cap).max(4096))
    }

    fn readdir(&mut self, share: &str, dir: &str) -> R<Vec<Entry>> {
        let tid = self.tree(share)?;
        let h = self.create(tid, dir, ACC_LIST_DIR, DISP_OPEN, OPT_DIR, 0)?;
        let res = (|| -> R<Vec<Entry>> {
            let mut out = Vec::new();
            let name = utf16("*");
            let mut first = true;
            loop {
                let out_len = self.conn.max_len(self.conn.max_trans.min(if self.conn.multi_credit { 131072 } else { 65536 }));
                let mut b = vec![0u8; 32];
                b[0..2].copy_from_slice(&33u16.to_le_bytes());
                b[2] = 1;
                b[3] = if first { 1 } else { 0 };
                b[8..24].copy_from_slice(&h.file_id);
                b[24..26].copy_from_slice(&96u16.to_le_bytes());
                b[26..28].copy_from_slice(&(name.len() as u16).to_le_bytes());
                b[28..32].copy_from_slice(&out_len.to_le_bytes());
                b.extend_from_slice(&name);
                first = false;
                let r = self.conn.request(QUERY_DIRECTORY, &b, tid, out_len, &[ST_NO_MORE_FILES])?;
                if r.status == ST_NO_MORE_FILES {
                    break;
                }
                let off = r.u16at(2);
                let len = r.u32at(4) as usize;
                let buf = r.raw.get(off..off + len).ok_or_else(|| err("EIO", "Bad directory data"))?;
                let mut o = 0usize;
                while o + 64 <= buf.len() {
                    let next = le32(buf, o) as usize;
                    let name_len = le32(buf, o + 60) as usize;
                    let attrs = le32(buf, o + 56);
                    if let Some(nb) = buf.get(o + 64..o + 64 + name_len) {
                        let units: Vec<u16> = nb.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
                        let fname = String::from_utf16_lossy(&units);
                        if fname != "." && fname != ".." {
                            let is_dir = attrs & ATTR_DIR != 0;
                            let mut e = Entry::new(fname.clone(), is_dir, if is_dir { 0 } else { le64(buf, o + 40) }, filetime(le64(buf, o + 24)));
                            e.hidden = attrs & (ATTR_HIDDEN | ATTR_SYSTEM) != 0 || fname.starts_with('.');
                            out.push(e);
                        }
                    }
                    if next == 0 {
                        break;
                    }
                    o += next;
                }
            }
            Ok(out)
        })();
        self.close_h(tid, &h.file_id);
        res
    }

    fn list_shares(&mut self) -> R<Vec<(String, bool)>> {
        let tid = self.tree("IPC$")?;
        let h = self.create(tid, "srvsvc", ACC_PIPE, DISP_OPEN, 0, 0)?;
        let res = super::srvsvc::list_shares(self, tid, &h.file_id);
        self.close_h(tid, &h.file_id);
        res
    }

    /// FSCTL_PIPE_TRANSCEIVE. Returns (data, more)
    pub fn pipe_transceive(&mut self, tid: u32, id: &[u8; 16], data: &[u8]) -> R<(Vec<u8>, bool)> {
        let mut b = vec![0u8; 56];
        b[0..2].copy_from_slice(&57u16.to_le_bytes());
        b[4..8].copy_from_slice(&0x0011_c017u32.to_le_bytes());
        b[8..24].copy_from_slice(id);
        b[24..28].copy_from_slice(&120u32.to_le_bytes());
        b[28..32].copy_from_slice(&(data.len() as u32).to_le_bytes());
        b[44..48].copy_from_slice(&4280u32.to_le_bytes());
        b[48..52].copy_from_slice(&1u32.to_le_bytes());
        b.extend_from_slice(data);
        let r = self.conn.request(IOCTL, &b, tid, 0, &[ST_BUFFER_OVERFLOW])?;
        let off = r.u32at(32) as usize;
        let cnt = r.u32at(36) as usize;
        let d = r.raw.get(off..off + cnt).ok_or_else(|| err("EIO", "Bad pipe reply"))?.to_vec();
        Ok((d, r.status == ST_BUFFER_OVERFLOW))
    }

    pub fn pipe_read(&mut self, tid: u32, id: &[u8; 16]) -> R<(Vec<u8>, bool)> {
        let (d, st) = self.read_raw(tid, id, 0, 4280)?;
        Ok((d, st == ST_BUFFER_OVERFLOW))
    }
}

impl SmbClient {
    pub fn new(host: &str, port: u16, user: &str, password: &str, domain: &str) -> SmbClient {
        SmbClient {
            host: host.to_string(),
            port,
            user: user.to_string(),
            password: password.to_string(),
            domain: domain.to_string(),
            inner: Mutex::new(Inner { sess: None, gen: 0, form: None }),
        }
    }

    fn connect(&self, inner: &mut Inner) -> R<Sess> {
        // NTLM forms, most complete first: MIC + mechListMIC, MIC only, plain NTLMv2.
        let forms: [(bool, bool); 3] = [(true, true), (true, false), (false, false)];
        let order: Vec<usize> = match inner.form {
            Some(i) => vec![i],
            None => vec![0, 1, 2],
        };
        let mut last: Option<FsError> = None;
        for i in order {
            let (mic, lm) = forms[i];
            let attempt = (|| -> R<Conn> {
                let mut c = Conn::open(&self.host, self.port)?;
                c.negotiate()?;
                c.login(&self.user, &self.password, &self.domain, mic, lm)?;
                Ok(c)
            })();
            match attempt {
                Ok(c) => {
                    inner.form = Some(i);
                    inner.gen += 1;
                    return Ok(Sess { conn: c, trees: HashMap::new(), gen: inner.gen, host: self.host.clone() });
                }
                Err(e) => {
                    let auth_problem = e.code == "EAUTH" || e.code == "EINVAL";
                    if self.user.is_empty() || !auth_problem {
                        return Err(e);
                    }
                    last = Some(e);
                }
            }
        }
        Err(last.unwrap_or_else(|| err("EAUTH", "Login failed")))
    }

    pub fn with<T, F: FnMut(&mut Sess) -> R<T>>(&self, mut f: F) -> R<T> {
        let mut inner = self.inner.lock().unwrap();
        for attempt in 0..2 {
            if inner.sess.is_none() {
                let s = self.connect(&mut inner)?;
                inner.sess = Some(s);
            }
            let res = match inner.sess.as_mut() {
                Some(s) => f(s),
                None => return Err(err("EIO", "No SMB session")),
            };
            match res {
                Ok(v) => return Ok(v),
                Err(e) => {
                    let lost = e.code == "ECONNRESET" || e.code == "ETIMEDOUT";
                    if lost {
                        inner.sess = None;
                    }
                    if lost && attempt == 0 {
                        continue;
                    }
                    return Err(e);
                }
            }
        }
        Err(err("EIO", "SMB failed"))
    }

    pub fn close(&self) {
        let mut inner = self.inner.lock().unwrap();
        if let Some(mut s) = inner.sess.take() {
            s.conn.logoff();
        }
    }

    pub fn connect_info(&self) -> R<(bool, u16, bool)> {
        self.with(|s| Ok((s.conn.guest, s.conn.dialect, s.conn.signing())))
    }

    pub fn list_shares(&self) -> R<Vec<(String, bool)>> {
        self.with(|s| s.list_shares())
    }

    pub fn readdir(&self, share: &str, dir: &str) -> R<Vec<Entry>> {
        self.with(|s| s.readdir(share, dir))
    }

    pub fn stat(&self, share: &str, path: &str) -> R<Stat> {
        self.with(|s| {
            let tid = s.tree(share)?;
            let h = s.create(tid, path, ACC_STAT, DISP_OPEN, 0, 0)?;
            s.close_h(tid, &h.file_id);
            Ok(Stat { is_directory: h.is_dir, size: if h.is_dir { 0 } else { h.size }, mtime: h.mtime })
        })
    }

    pub fn disk_space(&self, share: &str) -> R<(u64, u64)> {
        self.with(|s| {
            let tid = s.tree(share)?;
            let h = s.create(tid, "", ACC_STAT, DISP_OPEN, OPT_DIR, 0)?;
            let res = (|| -> R<(u64, u64)> {
                let mut b = vec![0u8; 41];
                b[0..2].copy_from_slice(&41u16.to_le_bytes());
                b[2] = 2;
                b[3] = 7;
                b[4..8].copy_from_slice(&32u32.to_le_bytes());
                b[24..40].copy_from_slice(&h.file_id);
                let r = s.conn.request(QUERY_INFO, &b, tid, 0, &[])?;
                let off = r.u16at(2);
                let d = r.raw.get(off..off + 32).ok_or_else(|| err("EIO", "Bad space reply"))?;
                let unit = le32(d, 24) as u64 * le32(d, 28) as u64;
                Ok((le64(d, 0) * unit, le64(d, 8) * unit))
            })();
            s.close_h(tid, &h.file_id);
            res
        })
    }

    pub fn mkdir(&self, share: &str, path: &str) -> R<()> {
        self.with(|s| {
            let tid = s.tree(share)?;
            let h = s.create(tid, path, ACC_STAT, DISP_CREATE, OPT_DIR, ATTR_DIR)?;
            s.close_h(tid, &h.file_id);
            Ok(())
        })
    }

    pub fn rename(&self, share: &str, from: &str, to: &str) -> R<()> {
        self.with(|s| {
            let tid = s.tree(share)?;
            let h = s.create(tid, from, ACC_DELETE, DISP_OPEN, 0, 0)?;
            let name = utf16(&smb_path(to));
            let mut info = vec![0u8; 20];
            info[16..20].copy_from_slice(&(name.len() as u32).to_le_bytes());
            info.extend_from_slice(&name);
            let res = s.set_info(tid, &h.file_id, 10, &info);
            s.close_h(tid, &h.file_id);
            res
        })
    }

    pub fn remove(&self, share: &str, path: &str) -> R<()> {
        let st = self.stat(share, path)?;
        if st.is_directory {
            for it in self.readdir(share, path)? {
                self.remove(share, &format!("{}/{}", path.trim_end_matches('/'), it.name))?;
            }
        }
        self.with(|s| {
            let tid = s.tree(share)?;
            let opts = if st.is_directory { OPT_DIR } else { OPT_NON_DIR | OPT_OPEN_REPARSE };
            let h = s.create(tid, path, ACC_DELETE, DISP_OPEN, opts, 0)?;
            let res = s.set_info(tid, &h.file_id, 13, &[1]);
            s.close_h(tid, &h.file_id);
            res
        })
    }

    pub fn put(&self, share: &str, path: &str, data: &mut dyn Read, overwrite: bool) -> R<()> {
        let (tid, id, gen) = self.with(|s| {
            let tid = s.tree(share)?;
            let h = s.create(tid, path, ACC_WRITE, if overwrite { DISP_OVERWRITE_IF } else { DISP_CREATE }, OPT_NON_DIR, 0x80)?;
            Ok((tid, h.file_id, s.gen))
        })?;
        let mut offset = 0u64;
        let result = (|| -> R<()> {
            let chunk = self.with(|s| Ok(s.chunk(true) as usize))?.max(4096);
            let mut buf = vec![0u8; chunk];
            loop {
                let mut n = 0;
                while n < buf.len() {
                    let k = data.read(&mut buf[n..])?;
                    if k == 0 {
                        break;
                    }
                    n += k;
                }
                if n == 0 {
                    break;
                }
                let off = offset;
                self.with(|s| {
                    if s.gen != gen {
                        return Err(err("EIO", "SMB connection was lost during the upload"));
                    }
                    s.write_at(tid, &id, off, &buf[..n])
                })?;
                offset += n as u64;
                if n < buf.len() {
                    break;
                }
            }
            Ok(())
        })();
        self.close_handle(tid, &id, gen);
        result
    }

    /// Closes a handle only if the session it belongs to is still the current one.
    fn close_handle(&self, tid: u32, id: &[u8; 16], gen: u64) {
        if let Ok(mut inner) = self.inner.lock() {
            if let Some(s) = inner.sess.as_mut() {
                if s.gen == gen {
                    s.close_h(tid, id);
                }
            }
        }
    }

    pub fn open_read(self: &Arc<Self>, share: &str, path: &str, start: u64, end: Option<u64>) -> R<SmbReader> {
        let (tid, id, gen, size) = self.with(|s| {
            let tid = s.tree(share)?;
            let h = s.create(tid, path, ACC_READ, DISP_OPEN, OPT_NON_DIR, 0)?;
            Ok((tid, h.file_id, s.gen, h.size))
        })?;
        let last = match end {
            Some(e) => e.min(size.saturating_sub(1)),
            None => size.saturating_sub(1),
        };
        Ok(SmbReader { client: self.clone(), share: share.to_string(), path: path.to_string(), tid, id, gen, pos: start, last, size, buf: Vec::new(), buf_pos: 0 })
    }
}

/// Sequential read stream that reopens the file if the session was re-established.
pub struct SmbReader {
    client: Arc<SmbClient>,
    share: String,
    path: String,
    tid: u32,
    id: [u8; 16],
    gen: u64,
    pos: u64,
    last: u64,
    size: u64,
    buf: Vec<u8>,
    buf_pos: usize,
}

impl Read for SmbReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.buf_pos >= self.buf.len() {
            if self.size == 0 || self.pos > self.last {
                return Ok(0);
            }
            let (share, path) = (self.share.clone(), self.path.clone());
            let (mut tid, mut id, mut gen, pos, last) = (self.tid, self.id, self.gen, self.pos, self.last);
            let data = self
                .client
                .with(|s| {
                    if s.gen != gen {
                        tid = s.tree(&share)?;
                        id = s.create(tid, &path, ACC_READ, DISP_OPEN, OPT_NON_DIR, 0)?.file_id;
                        gen = s.gen;
                    }
                    let want = ((last - pos + 1).min(u32::MAX as u64) as u32).min(s.chunk(false));
                    let (d, _) = s.read_raw(tid, &id, pos, want)?;
                    Ok(d)
                })
                .map_err(io_err)?;
            self.tid = tid;
            self.id = id;
            self.gen = gen;
            if data.is_empty() {
                return Ok(0);
            }
            self.pos += data.len() as u64;
            self.buf = data;
            self.buf_pos = 0;
        }
        let n = out.len().min(self.buf.len() - self.buf_pos);
        out[..n].copy_from_slice(&self.buf[self.buf_pos..self.buf_pos + n]);
        self.buf_pos += n;
        Ok(n)
    }
}

impl Drop for SmbReader {
    fn drop(&mut self) {
        self.client.close_handle(self.tid, &self.id, self.gen);
    }
}
