//! NTLMv2 (MS-NLMP) wrapped in SPNEGO, enough for SMB2/3 session setup.
//! Key exchange is not requested, so the session key is the NTLMv2 base key.
use super::crypto::*;
use crate::util::*;

const UNICODE: u32 = 0x1;
const REQUEST_TARGET: u32 = 0x4;
const SIGN: u32 = 0x10;
const SEAL: u32 = 0x20;
const NTLM: u32 = 0x200;
const ANONYMOUS: u32 = 0x800;
const ALWAYS_SIGN: u32 = 0x8000;
const EXT_SESSION: u32 = 0x80000;
const TARGET_INFO: u32 = 0x800000;
const VERSION_F: u32 = 0x2000000;
const N128: u32 = 0x20000000;
const N56: u32 = 0x80000000;
const CLIENT_FLAGS: u32 = UNICODE | REQUEST_TARGET | SIGN | SEAL | NTLM | ALWAYS_SIGN | EXT_SESSION | VERSION_F | N128 | N56;

const SIG: &[u8; 8] = b"NTLMSSP\0";
const VERSION: [u8; 8] = [10, 0, 0x61, 0x4a, 0, 0, 0, 15];

pub fn utf16(s: &str) -> Vec<u8> {
    s.encode_utf16().flat_map(|u| u.to_le_bytes()).collect()
}

fn u16le(b: &[u8], o: usize) -> usize {
    u16::from_le_bytes([b[o], b[o + 1]]) as usize
}
fn u32le(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

pub fn negotiate_message() -> Vec<u8> {
    let mut b = vec![0u8; 40];
    b[..8].copy_from_slice(SIG);
    b[8..12].copy_from_slice(&1u32.to_le_bytes());
    b[12..16].copy_from_slice(&CLIENT_FLAGS.to_le_bytes());
    b[32..40].copy_from_slice(&VERSION);
    b
}

pub struct Challenge {
    pub raw: Vec<u8>,
    pub flags: u32,
    pub challenge: Vec<u8>,
    pub target_info: Vec<u8>,
    pub timestamp: Option<Vec<u8>>,
}

pub fn parse_challenge(buf: &[u8]) -> Option<Challenge> {
    if buf.len() < 48 || &buf[..8] != SIG || u32le(buf, 8) != 2 {
        return None;
    }
    let flags = u32le(buf, 20);
    let challenge = buf[24..32].to_vec();
    let mut target_info = Vec::new();
    if flags & TARGET_INFO != 0 {
        let len = u16le(buf, 40);
        let at = u32le(buf, 44) as usize;
        target_info = buf.get(at..at + len)?.to_vec();
    }
    let mut timestamp = None;
    let mut o = 0;
    while o + 4 <= target_info.len() {
        let id = u16le(&target_info, o);
        let len = u16le(&target_info, o + 2);
        if id == 0 {
            break;
        }
        if id == 7 && o + 4 + len <= target_info.len() {
            timestamp = Some(target_info[o + 4..o + 4 + len].to_vec());
        }
        o += 4 + len;
    }
    Some(Challenge { raw: buf.to_vec(), flags, challenge, target_info, timestamp })
}

fn with_av_flags(info: &[u8], bits: u32) -> Vec<u8> {
    let mut out = Vec::new();
    let mut have = false;
    let mut o = 0;
    while o + 4 <= info.len() {
        let id = u16le(info, o);
        let len = u16le(info, o + 2);
        if id == 0 {
            break;
        }
        let mut v = info[o + 4..(o + 4 + len).min(info.len())].to_vec();
        if id == 6 && v.len() >= 4 {
            let f = u32le(&v, 0) | bits;
            v[..4].copy_from_slice(&f.to_le_bytes());
            have = true;
        }
        out.extend_from_slice(&(id as u16).to_le_bytes());
        out.extend_from_slice(&(v.len() as u16).to_le_bytes());
        out.extend_from_slice(&v);
        o += 4 + len;
    }
    if !have {
        out.extend_from_slice(&6u16.to_le_bytes());
        out.extend_from_slice(&4u16.to_le_bytes());
        out.extend_from_slice(&bits.to_le_bytes());
    }
    out.extend_from_slice(&[0, 0, 0, 0]);
    out
}

pub struct Auth {
    pub message: Vec<u8>,
    pub session_key: Option<Vec<u8>>,
    pub mic: bool,
}

pub fn authenticate(chal: &Challenge, user: &str, password: &str, domain: &str, want_mic: bool, negotiate: &[u8]) -> Auth {
    let anonymous = user.is_empty();
    let mut flags = (CLIENT_FLAGS & chal.flags) | UNICODE;
    if anonymous {
        flags |= ANONYMOUS;
    }
    let use_mic = want_mic && !anonymous && chal.timestamp.is_some();
    let target_info = if use_mic { with_av_flags(&chal.target_info, 0x2) } else { chal.target_info.clone() };

    let (lm, nt, session_key): (Vec<u8>, Vec<u8>, Option<Vec<u8>>) = if anonymous {
        (vec![0], vec![], None)
    } else {
        let nt_hash = md4_of(&utf16(password));
        let ntowf2 = hmac_md5(&nt_hash, &[&utf16(&(user.to_uppercase() + domain))]);
        let cc = random_bytes(8);
        let time: Vec<u8> = match &chal.timestamp {
            Some(t) => t.clone(),
            None => {
                let ticks = now_ms() * 10000 + 116_444_736_000_000_000u64;
                ticks.to_le_bytes().to_vec()
            }
        };
        let mut temp = vec![1, 1, 0, 0, 0, 0, 0, 0];
        temp.extend_from_slice(&time);
        temp.extend_from_slice(&cc);
        temp.extend_from_slice(&[0, 0, 0, 0]);
        temp.extend_from_slice(&target_info);
        temp.extend_from_slice(&[0, 0, 0, 0]);
        let proof = hmac_md5(&ntowf2, &[&chal.challenge, &temp]);
        let mut nt = proof.clone();
        nt.extend_from_slice(&temp);
        let lm = if chal.timestamp.is_some() {
            vec![0u8; 24]
        } else {
            let mut l = hmac_md5(&ntowf2, &[&chal.challenge, &cc]);
            l.extend_from_slice(&cc);
            l
        };
        let base = hmac_md5(&ntowf2, &[&proof]);
        (lm, nt, Some(base))
    };

    let dom = utf16(domain);
    let usr = utf16(user);
    let ws = utf16("LGTV");
    let empty: Vec<u8> = Vec::new();
    let payload: [&Vec<u8>; 6] = [&lm, &nt, &dom, &usr, &ws, &empty];
    let mut head = vec![0u8; 88];
    head[..8].copy_from_slice(SIG);
    head[8..12].copy_from_slice(&3u32.to_le_bytes());
    let mut off = 88u32;
    let at = [12usize, 20, 28, 36, 44, 52];
    for (i, p) in payload.iter().enumerate() {
        let l = (p.len() as u16).to_le_bytes();
        head[at[i]..at[i] + 2].copy_from_slice(&l);
        head[at[i] + 2..at[i] + 4].copy_from_slice(&l);
        head[at[i] + 4..at[i] + 8].copy_from_slice(&off.to_le_bytes());
        off += p.len() as u32;
    }
    head[60..64].copy_from_slice(&flags.to_le_bytes());
    head[64..72].copy_from_slice(&VERSION);
    let mut message = head;
    for p in payload.iter() {
        message.extend_from_slice(p);
    }
    let mut mic = false;
    if use_mic {
        if let Some(sk) = &session_key {
            let m = hmac_md5(sk, &[negotiate, &chal.raw, &message]);
            message[72..88].copy_from_slice(&m);
            mic = true;
        }
    }
    Auth { message, session_key, mic }
}

// ---- minimal DER for SPNEGO ----
fn der_len(n: usize) -> Vec<u8> {
    if n < 0x80 {
        vec![n as u8]
    } else if n < 0x100 {
        vec![0x81, n as u8]
    } else if n < 0x10000 {
        vec![0x82, (n >> 8) as u8, n as u8]
    } else {
        vec![0x83, (n >> 16) as u8, (n >> 8) as u8, n as u8]
    }
}

fn tlv(tag: u8, content: &[u8]) -> Vec<u8> {
    let mut v = vec![tag];
    v.extend(der_len(content.len()));
    v.extend_from_slice(content);
    v
}

const OID_SPNEGO: [u8; 8] = [0x06, 0x06, 0x2b, 0x06, 0x01, 0x05, 0x05, 0x02];
const OID_NTLM: [u8; 12] = [0x06, 0x0a, 0x2b, 0x06, 0x01, 0x04, 0x01, 0x82, 0x37, 0x02, 0x02, 0x0a];

fn mech_types() -> Vec<u8> {
    tlv(0x30, &OID_NTLM)
}

pub fn spnego_init(ntlm_token: &[u8]) -> Vec<u8> {
    let mt = tlv(0xa0, &mech_types());
    let token = tlv(0xa2, &tlv(0x04, ntlm_token));
    let mut inner = mt;
    inner.extend(token);
    let mut body = OID_SPNEGO.to_vec();
    body.extend(tlv(0xa0, &tlv(0x30, &inner)));
    tlv(0x60, &body)
}

pub fn spnego_resp(ntlm_token: &[u8], mic: Option<&[u8]>) -> Vec<u8> {
    let mut parts = tlv(0xa2, &tlv(0x04, ntlm_token));
    if let Some(m) = mic {
        parts.extend(tlv(0xa3, &tlv(0x04, m)));
    }
    tlv(0xa1, &tlv(0x30, &parts))
}

/// SPNEGO mechListMIC: NTLMSSP signature (sequence 0) over the mechTypes list.
pub fn mech_list_mic(session_key: &[u8]) -> Vec<u8> {
    let sign_key = md5_of(&[session_key, b"session key to client-to-server signing key magic constant\0"]);
    let seq = [0u8; 4];
    let checksum = hmac_md5(&sign_key, &[&seq, &mech_types()]);
    let mut sig = vec![0u8; 16];
    sig[0..4].copy_from_slice(&1u32.to_le_bytes());
    sig[4..12].copy_from_slice(&checksum[..8]);
    sig[12..16].copy_from_slice(&seq);
    sig
}

pub fn find_ntlm_token(buf: &[u8]) -> Option<Vec<u8>> {
    if buf.len() >= 8 && &buf[..8] == SIG {
        return Some(buf.to_vec());
    }
    fn walk(b: &[u8]) -> Option<Vec<u8>> {
        let mut o = 0;
        while o + 2 <= b.len() {
            let tag = b[o];
            let mut len = b[o + 1] as usize;
            let mut hdr = 2;
            if len & 0x80 != 0 {
                let n = len & 0x7f;
                len = 0;
                for i in 0..n {
                    len = len * 256 + *b.get(o + 2 + i)? as usize;
                }
                hdr = 2 + n;
            }
            let end = (o + hdr + len).min(b.len());
            let content = &b[(o + hdr).min(end)..end];
            if tag == 0x04 && content.len() >= 8 && &content[..8] == SIG {
                return Some(content.to_vec());
            }
            if tag & 0x20 != 0 {
                if let Some(f) = walk(content) {
                    return Some(f);
                }
            }
            o += hdr + len;
        }
        None
    }
    walk(buf)
}
