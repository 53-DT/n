//! Low-level SMB2/3 connection: framing, negotiate, NTLM session setup, signing.
//! Synchronous request/response (one request in flight). Encryption is not supported.
use super::crypto::*;
use super::ntlm;
use crate::util::*;
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

pub const NEGOTIATE: u16 = 0;
pub const SESSION_SETUP: u16 = 1;
pub const LOGOFF: u16 = 2;
pub const TREE_CONNECT: u16 = 3;
pub const CREATE: u16 = 5;
pub const CLOSE: u16 = 6;
pub const READ: u16 = 8;
pub const WRITE: u16 = 9;
pub const IOCTL: u16 = 11;
pub const QUERY_DIRECTORY: u16 = 14;
pub const QUERY_INFO: u16 = 16;
pub const SET_INFO: u16 = 17;

pub const ST_SUCCESS: u32 = 0;
pub const ST_PENDING: u32 = 0x103;
pub const ST_BUFFER_OVERFLOW: u32 = 0x8000_0005;
pub const ST_NO_MORE_FILES: u32 = 0x8000_0006;
pub const ST_MORE_PROCESSING: u32 = 0xc000_0016;
pub const ST_END_OF_FILE: u32 = 0xc000_0011;

const D202: u16 = 0x0202;
const D210: u16 = 0x0210;
const D300: u16 = 0x0300;
const D302: u16 = 0x0302;

pub struct Resp {
    pub status: u32,
    pub raw: Vec<u8>,
}

impl Resp {
    pub fn body(&self) -> &[u8] {
        &self.raw[64..]
    }
    pub fn u16at(&self, o: usize) -> usize {
        u16::from_le_bytes([self.raw[64 + o], self.raw[64 + o + 1]]) as usize
    }
    pub fn u32at(&self, o: usize) -> u32 {
        let b = &self.raw[64 + o..64 + o + 4];
        u32::from_le_bytes([b[0], b[1], b[2], b[3]])
    }
}

pub fn le64(b: &[u8], o: usize) -> u64 {
    let mut a = [0u8; 8];
    a.copy_from_slice(&b[o..o + 8]);
    u64::from_le_bytes(a)
}
pub fn le32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

/// NT status -> error code the UI understands
pub fn nt_error(status: u32) -> FsError {
    let (code, msg): (&'static str, &str) = match status {
        0xc0000022 => ("EACCES", "Access denied"),
        0xc000006d => ("EAUTH", "Wrong user name or password"),
        0xc000006e => ("EAUTH", "Account restriction"),
        0xc0000071 => ("EAUTH", "Password expired"),
        0xc0000072 => ("EAUTH", "Account disabled"),
        0xc0000234 => ("EAUTH", "Account locked out"),
        0xc000015b => ("EAUTH", "Logon type not granted"),
        0xc0000064 => ("EAUTH", "No such user"),
        0xc000a100 => ("EAUTH", "Server requires signing or encryption"),
        0xc0000034 => ("ENOENT", "File not found"),
        0xc000003a => ("ENOENT", "Path not found"),
        0xc00000cc => ("ENOENT", "Share not found"),
        0xc0000033 => ("EINVAL", "Invalid file name"),
        0xc000000d => ("EINVAL", "Invalid parameter"),
        0xc0000010 => ("EINVAL", "Invalid request"),
        0xc0000103 => ("EINVAL", "Not a folder"),
        0xc00000ba => ("EINVAL", "Is a folder"),
        0xc0000035 => ("EEXIST", "Already exists"),
        0xc0000101 => ("ENOTEMPTY", "Folder is not empty"),
        0xc0000043 => ("EBUSY", "File is in use"),
        0xc0000056 => ("EBUSY", "Delete pending"),
        0xc0000466 => ("EBUSY", "Server unavailable"),
        0xc00000d0 => ("EXDEV", "Cannot rename across shares"),
        0xc0000203 | 0xc000035c | 0xc00000c9 | 0xc0000128 | 0xc0000008 => ("ECONNRESET", "Session lost"),
        0xc00000b5 => ("ETIMEDOUT", "I/O timeout"),
        0xc000007f => ("EIO", "Disk full"),
        _ => ("EIO", "SMB error"),
    };
    err(code, format!("{} (0x{:08x})", msg, status))
}

pub struct Conn {
    sock: TcpStream,
    msg_id: u64,
    credits: u32,
    pub session_id: [u8; 8],
    signing_key: Option<Vec<u8>>,
    sign: bool,
    pub dialect: u16,
    pub multi_credit: bool,
    pub max_read: u32,
    pub max_write: u32,
    pub max_trans: u32,
    server_mode: u16,
    pub guest: bool,
}

pub struct LoginInfo {
    pub guest: bool,
    pub dialect: u16,
    pub signing: bool,
}

impl Conn {
    pub fn open(host: &str, port: u16) -> R<Conn> {
        let addr = (host, port)
            .to_socket_addrs()
            .map_err(|e| err("ENOTFOUND", e.to_string()))?
            .find(|a| a.is_ipv4())
            .ok_or_else(|| err("ENOTFOUND", "Host not found"))?;
        let sock = TcpStream::connect_timeout(&addr, Duration::from_secs(8))?;
        sock.set_nodelay(true).ok();
        sock.set_read_timeout(Some(Duration::from_secs(30)))?;
        sock.set_write_timeout(Some(Duration::from_secs(30)))?;
        Ok(Conn {
            sock,
            msg_id: 0,
            credits: 1,
            session_id: [0; 8],
            signing_key: None,
            sign: false,
            dialect: 0,
            multi_credit: false,
            max_read: 65536,
            max_write: 65536,
            max_trans: 65536,
            server_mode: 0,
            guest: false,
        })
    }

    pub fn signing(&self) -> bool {
        self.sign
    }

    /// Largest transfer that fits the credits we hold (bytes).
    pub fn max_len(&self, want: u32) -> u32 {
        if !self.multi_credit {
            return want.min(65536);
        }
        want.min(self.credits.max(1) * 65536)
    }

    fn sign_into(&self, msg: &mut Vec<u8>) {
        for b in msg[48..64].iter_mut() {
            *b = 0;
        }
        if let Some(k) = &self.signing_key {
            let sig = if self.dialect >= D300 { aes_cmac(k, msg) } else { hmac_sha256(k, &[&msg[..]])[..16].to_vec() };
            msg[48..64].copy_from_slice(&sig[..16]);
        }
    }

    pub fn request(&mut self, cmd: u16, body: &[u8], tree_id: u32, len_hint: u32, allow: &[u32]) -> R<Resp> {
        let charge: u32 = if self.multi_credit { ((len_hint + 65535) / 65536).max(1) } else { 1 };
        if self.credits < charge {
            // Should not happen (callers use max_len); ask for what we have.
            self.credits = charge;
        }
        self.credits -= charge;
        let mid = self.msg_id;
        self.msg_id += charge as u64;
        let mut msg = vec![0u8; 64];
        msg[..4].copy_from_slice(&[0xfe, b'S', b'M', b'B']);
        msg[4..6].copy_from_slice(&64u16.to_le_bytes());
        msg[6..8].copy_from_slice(&(if self.multi_credit { charge as u16 } else { 0 }).to_le_bytes());
        msg[12..14].copy_from_slice(&cmd.to_le_bytes());
        msg[14..16].copy_from_slice(&((charge + 64).min(512) as u16).to_le_bytes());
        msg[24..32].copy_from_slice(&mid.to_le_bytes());
        msg[32..36].copy_from_slice(&0xfeffu32.to_le_bytes());
        msg[36..40].copy_from_slice(&tree_id.to_le_bytes());
        msg[40..48].copy_from_slice(&self.session_id);
        msg.extend_from_slice(body);
        if self.sign && self.signing_key.is_some() && cmd != NEGOTIATE {
            msg[16..20].copy_from_slice(&8u32.to_le_bytes());
            self.sign_into(&mut msg);
        }
        let mut wire = Vec::with_capacity(msg.len() + 4);
        wire.extend_from_slice(&(msg.len() as u32).to_be_bytes());
        wire.extend_from_slice(&msg);
        self.sock.write_all(&wire)?;
        let resp = self.read_response(mid)?;
        if resp.status != ST_SUCCESS && !allow.contains(&resp.status) {
            return Err(nt_error(resp.status));
        }
        Ok(resp)
    }

    fn read_frame(&mut self) -> R<Vec<u8>> {
        let mut h = [0u8; 4];
        self.sock.read_exact(&mut h)?;
        let len = ((h[1] as usize) << 16) | ((h[2] as usize) << 8) | h[3] as usize;
        let mut buf = vec![0u8; len];
        self.sock.read_exact(&mut buf)?;
        Ok(buf)
    }

    fn read_response(&mut self, mid: u64) -> R<Resp> {
        loop {
            let f = self.read_frame()?;
            if f.len() < 64 || f[..4] != [0xfe, b'S', b'M', b'B'] {
                return Err(err("EIO", "Unexpected SMB frame (encryption is not supported)"));
            }
            let status = le32(&f, 8);
            let flags = le32(&f, 16);
            let grant = u16::from_le_bytes([f[14], f[15]]) as u32;
            self.credits += grant;
            if le64(&f, 24) != mid {
                continue; // oplock break or stale
            }
            if status == ST_PENDING && flags & 2 != 0 {
                continue;
            }
            return Ok(Resp { status, raw: f });
        }
    }

    pub fn negotiate(&mut self) -> R<()> {
        let dialects = [D202, D210, D300, D302];
        let mut body = vec![0u8; 36];
        body[0..2].copy_from_slice(&36u16.to_le_bytes());
        body[2..4].copy_from_slice(&(dialects.len() as u16).to_le_bytes());
        body[4..6].copy_from_slice(&1u16.to_le_bytes()); // signing enabled
        body[8..12].copy_from_slice(&0x4u32.to_le_bytes()); // LARGE_MTU
        let guid = random_bytes(16);
        body[12..28].copy_from_slice(&guid);
        for d in dialects.iter() {
            body.extend_from_slice(&d.to_le_bytes());
        }
        let r = self.request(NEGOTIATE, &body, 0, 0, &[])?;
        self.dialect = r.u16at(4) as u16;
        if ![D202, D210, D300, D302].contains(&self.dialect) {
            return Err(err("EIO", format!("Server chose unsupported SMB dialect 0x{:x}", self.dialect)));
        }
        self.server_mode = r.u16at(2) as u16;
        let caps = r.u32at(24);
        self.max_trans = r.u32at(28);
        self.max_read = r.u32at(32);
        self.max_write = r.u32at(36);
        self.multi_credit = self.dialect >= D210 && caps & 0x4 != 0;
        Ok(())
    }

    fn setup_body(token: &[u8]) -> Vec<u8> {
        let mut f = vec![0u8; 24];
        f[0..2].copy_from_slice(&25u16.to_le_bytes());
        f[3] = 1; // signing enabled
        f[12..14].copy_from_slice(&(64u16 + 24).to_le_bytes());
        f[14..16].copy_from_slice(&(token.len() as u16).to_le_bytes());
        f.extend_from_slice(token);
        f
    }

    pub fn login(&mut self, user: &str, password: &str, domain: &str, mic: bool, list_mic: bool) -> R<LoginInfo> {
        let (mut user, mut domain) = (user.to_string(), domain.to_string());
        if let Some(i) = user.find(|c| c == '\\' || c == '/') {
            domain = user[..i].to_string();
            user = user[i + 1..].to_string();
        } else if let Some(i) = user.find('@') {
            if domain.is_empty() {
                domain = user[i + 1..].to_string();
                user = user[..i].to_string();
            }
        }
        let neg = ntlm::negotiate_message();
        let r1 = self.request(SESSION_SETUP, &Self::setup_body(&ntlm::spnego_init(&neg)), 0, 0, &[ST_MORE_PROCESSING])?;
        if r1.status != ST_MORE_PROCESSING {
            return Err(nt_error(r1.status));
        }
        self.session_id.copy_from_slice(&r1.raw[40..48]);
        let (off, len) = (r1.u16at(4), r1.u16at(6));
        let tok = r1.raw.get(off..off + len).and_then(ntlm::find_ntlm_token).ok_or_else(|| err("EAUTH", "Server did not offer NTLM"))?;
        let chal = ntlm::parse_challenge(&tok).ok_or_else(|| err("EAUTH", "Bad NTLM challenge"))?;
        let auth = ntlm::authenticate(&chal, &user, password, &domain, mic, &neg);
        let lm = if auth.mic && list_mic { auth.session_key.as_ref().map(|k| ntlm::mech_list_mic(k)) } else { None };
        let r2 = self.request(SESSION_SETUP, &Self::setup_body(&ntlm::spnego_resp(&auth.message, lm.as_deref())), 0, 0, &[])?;
        let sflags = r2.u16at(2);
        self.guest = sflags & 0x3 != 0 || user.is_empty();
        if sflags & 0x4 != 0 {
            return Err(err("EAUTH", "Server requires SMB encryption, which is not supported"));
        }
        if let (Some(sk), false) = (auth.session_key.as_ref(), self.guest) {
            self.signing_key = Some(if self.dialect >= D300 { kdf(sk, b"SMB2AESCMAC\0", b"SmbSign\0") } else { sk.clone() });
            self.sign = self.server_mode & 0x2 != 0;
        }
        Ok(LoginInfo { guest: self.guest, dialect: self.dialect, signing: self.sign })
    }

    pub fn logoff(&mut self) {
        let _ = self.request(LOGOFF, &[4, 0, 0, 0], 0, 0, &[]);
    }
}
