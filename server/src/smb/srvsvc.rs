//! NetrShareEnum (srvsvc opnum 15, level 1) over DCE/RPC on the \srvsvc pipe.
use super::client::Sess;
use crate::util::*;

fn uuid(s: &str, major: u16, minor: u16) -> Vec<u8> {
    let h: String = s.chars().filter(|c| *c != '-').collect();
    let mut b = Vec::new();
    b.extend_from_slice(&u32::from_str_radix(&h[0..8], 16).unwrap_or(0).to_le_bytes());
    b.extend_from_slice(&u16::from_str_radix(&h[8..12], 16).unwrap_or(0).to_le_bytes());
    b.extend_from_slice(&u16::from_str_radix(&h[12..16], 16).unwrap_or(0).to_le_bytes());
    for i in 0..8 {
        b.push(u8::from_str_radix(&h[16 + i * 2..18 + i * 2], 16).unwrap_or(0));
    }
    b.extend_from_slice(&major.to_le_bytes());
    b.extend_from_slice(&minor.to_le_bytes());
    b
}

fn header(ty: u8, call_id: u32, body_len: usize) -> Vec<u8> {
    let mut h = vec![0u8; 16];
    h[0] = 5;
    h[2] = ty;
    h[3] = 3; // first + last fragment
    h[4] = 0x10; // little endian
    h[8..10].copy_from_slice(&((16 + body_len) as u16).to_le_bytes());
    h[12..16].copy_from_slice(&call_id.to_le_bytes());
    h
}

fn bind_pdu() -> Vec<u8> {
    let mut b = vec![0u8; 12];
    b[0..2].copy_from_slice(&4280u16.to_le_bytes());
    b[2..4].copy_from_slice(&4280u16.to_le_bytes());
    b[8] = 1; // one context
    let mut ctx = vec![0u8; 4];
    ctx[2] = 1; // one transfer syntax
    let mut body = b;
    body.extend(ctx);
    body.extend(uuid("4b324fc8-1670-01d3-1278-5a47bf6ee188", 3, 0));
    body.extend(uuid("8a885d04-1ceb-11c9-9fe8-08002b104860", 2, 0));
    let mut out = header(11, 1, body.len());
    out.extend(body);
    out
}

fn ndr_string(s: &str) -> Vec<u8> {
    let mut units: Vec<u16> = s.encode_utf16().collect();
    units.push(0);
    let n = units.len() as u32;
    let mut out = Vec::new();
    out.extend_from_slice(&n.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&n.to_le_bytes());
    for u in units {
        out.extend_from_slice(&u.to_le_bytes());
    }
    while out.len() % 4 != 0 {
        out.push(0);
    }
    out
}

fn share_enum_pdu(server: &str) -> Vec<u8> {
    let mut stub = Vec::new();
    let mut u32p = |v: u32, stub: &mut Vec<u8>| stub.extend_from_slice(&v.to_le_bytes());
    u32p(0x20000, &mut stub);
    stub.extend(ndr_string(&format!("\\\\{}", server)));
    for v in [1u32, 1, 0x20004, 0, 0, 0xffff_ffff, 0x20008, 0] {
        u32p(v, &mut stub);
    }
    let mut body = vec![0u8; 8];
    body[0..4].copy_from_slice(&(stub.len() as u32).to_le_bytes());
    body[6..8].copy_from_slice(&15u16.to_le_bytes());
    body.extend(stub);
    let mut out = header(0, 2, body.len());
    out.extend(body);
    out
}

fn u16at(b: &[u8], o: usize) -> usize {
    u16::from_le_bytes([b[o], b[o + 1]]) as usize
}

/// Reads whole PDUs (possibly fragmented). Returns (type, stub-or-pdu).
fn collect(sess: &mut Sess, tid: u32, id: &[u8; 16], first: (Vec<u8>, bool)) -> R<(u8, Vec<u8>)> {
    let (mut buf, mut more) = first;
    let mut stubs: Vec<u8> = Vec::new();
    loop {
        while buf.len() < 16 || buf.len() < u16at(&buf, 8) {
            let (d, m) = sess.pipe_read(tid, id)?;
            if d.is_empty() {
                return Err(err("EIO", "Short DCE/RPC reply"));
            }
            buf.extend(d);
            more = m;
        }
        let ty = buf[2];
        let flags = buf[3];
        let frag = u16at(&buf, 8);
        let auth = u16at(&buf, 10);
        let pdu: Vec<u8> = buf[..frag].to_vec();
        buf.drain(..frag);
        if ty == 3 {
            return Err(err("EIO", "DCE/RPC fault"));
        }
        if ty != 2 {
            return Ok((ty, pdu));
        }
        let end = frag.saturating_sub(if auth > 0 { auth + 8 } else { 0 });
        if end >= 24 {
            stubs.extend_from_slice(&pdu[24..end]);
        }
        if flags & 2 != 0 {
            return Ok((2, stubs));
        }
        if buf.is_empty() && !more {
            let (d, m) = sess.pipe_read(tid, id)?;
            buf = d;
            more = m;
        }
    }
}

fn parse_shares(stub: &[u8]) -> Vec<(String, u32)> {
    let mut o = 0usize;
    let u32r = |o: &mut usize| -> u32 {
        if *o + 4 > stub.len() {
            *o = stub.len();
            return 0;
        }
        let v = u32::from_le_bytes([stub[*o], stub[*o + 1], stub[*o + 2], stub[*o + 3]]);
        *o += 4;
        v
    };
    let string = |o: &mut usize| -> String {
        let _max = u32r(o);
        let _off = u32r(o);
        let actual = u32r(o) as usize;
        let end = (*o + actual * 2).min(stub.len());
        let units: Vec<u16> = stub[*o..end].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        *o = end;
        *o += (4 - (*o % 4)) % 4;
        String::from_utf16_lossy(&units).trim_end_matches('\0').to_string()
    };
    u32r(&mut o);
    u32r(&mut o);
    if u32r(&mut o) == 0 {
        return Vec::new();
    }
    let count = u32r(&mut o) as usize;
    if u32r(&mut o) == 0 {
        return Vec::new();
    }
    u32r(&mut o);
    let mut items = Vec::new();
    for _ in 0..count.min(4096) {
        let name_ptr = u32r(&mut o);
        let ty = u32r(&mut o);
        let remark_ptr = u32r(&mut o);
        items.push((name_ptr, ty, remark_ptr));
    }
    let mut out = Vec::new();
    for (name_ptr, ty, remark_ptr) in items {
        let name = if name_ptr != 0 { string(&mut o) } else { String::new() };
        if remark_ptr != 0 {
            let _ = string(&mut o);
        }
        out.push((name, ty));
    }
    out
}

/// Disk shares as (name, hidden)
pub fn list_shares(sess: &mut Sess, tid: u32, id: &[u8; 16]) -> R<Vec<(String, bool)>> {
    let first = sess.pipe_transceive(tid, id, &bind_pdu())?;
    let (ty, _) = collect(sess, tid, id, first)?;
    if ty != 12 {
        return Err(err("EIO", "srvsvc bind rejected"));
    }
    let host = sess_host(sess);
    let first = sess.pipe_transceive(tid, id, &share_enum_pdu(&host))?;
    let (_, stub) = collect(sess, tid, id, first)?;
    Ok(parse_shares(&stub)
        .into_iter()
        .filter(|(_, t)| t & 0xff == 0)
        .map(|(n, t)| {
            let hidden = t & 0x8000_0000 != 0 || n.ends_with('$');
            (n, hidden)
        })
        .collect())
}

fn sess_host(sess: &Sess) -> String {
    sess.host().to_string()
}
