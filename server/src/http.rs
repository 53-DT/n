//! Minimal threaded HTTP/1.1 server. Written by hand (instead of tiny_http)
//! because TV streams can exceed 4 GB and the TV is a 32-bit ARM, where a
//! usize Content-Length would overflow.
use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

pub struct Request {
    pub method: String,
    pub path: String, // still percent-encoded
    pub query: HashMap<String, String>,
    pub headers: HashMap<String, String>, // lower-case names
    pub body: Vec<u8>,
}

pub enum Body {
    Empty,
    Bytes(Vec<u8>),
    /// Content length of a HEAD response (no body is sent)
    HeadOnly(u64),
    /// Some(len) = exact Content-Length, None = chunked
    Stream(Box<dyn Read + Send>, Option<u64>),
}

pub struct Response {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Body,
}

pub type Handler = dyn Fn(&Request) -> Response + Send + Sync;

pub fn serve(listener: TcpListener, handler: Arc<Handler>) {
    for conn in listener.incoming() {
        let s = match conn {
            Ok(s) => s,
            Err(_) => continue,
        };
        let h = handler.clone();
        let _ = thread::Builder::new().stack_size(512 * 1024).spawn(move || handle_conn(s, h));
    }
}

fn reason(code: u16) -> &'static str {
    match code {
        200 => "OK",
        204 => "No Content",
        206 => "Partial Content",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        409 => "Conflict",
        413 => "Payload Too Large",
        416 => "Range Not Satisfiable",
        423 => "Locked",
        501 => "Not Implemented",
        _ => "Error",
    }
}

fn handle_conn(stream: TcpStream, handler: Arc<Handler>) {
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(120)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(300)));
    let mut writer = match stream.try_clone() {
        Ok(w) => w,
        Err(_) => return,
    };
    let mut reader = BufReader::new(stream);
    loop {
        let req = match read_request(&mut reader) {
            Some(r) => r,
            None => return,
        };
        let close = req.headers.get("connection").map(|v| v.eq_ignore_ascii_case("close")).unwrap_or(false);
        let head = req.method == "HEAD";
        let resp = match catch_unwind(AssertUnwindSafe(|| handler(&req))) {
            Ok(r) => r,
            Err(_) => Response {
                status: 500,
                headers: vec![("Content-Type".into(), "application/json".into())],
                body: Body::Bytes(b"{\"error\":\"EIO\",\"message\":\"internal error\"}".to_vec()),
            },
        };
        if write_response(&mut writer, resp, head, close).is_err() {
            return;
        }
        if close {
            return;
        }
    }
}

fn read_request(r: &mut BufReader<TcpStream>) -> Option<Request> {
    let mut line = String::new();
    loop {
        line.clear();
        let n = r.read_line(&mut line).ok()?;
        if n == 0 {
            return None;
        }
        if !line.trim().is_empty() {
            break;
        }
    }
    let mut parts = line.trim_end().split(' ');
    let method = parts.next()?.to_string();
    let target = parts.next()?.to_string();
    let mut headers = HashMap::new();
    loop {
        let mut h = String::new();
        let n = r.read_line(&mut h).ok()?;
        if n == 0 {
            return None;
        }
        let h = h.trim_end();
        if h.is_empty() {
            break;
        }
        if let Some(i) = h.find(':') {
            headers.insert(h[..i].trim().to_ascii_lowercase(), h[i + 1..].trim().to_string());
        }
        if headers.len() > 100 {
            return None;
        }
    }
    let len: usize = headers.get("content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
    if len > 1_048_576 {
        return None;
    }
    let mut body = vec![0u8; len];
    if len > 0 {
        r.read_exact(&mut body).ok()?;
    }
    let (path, qs) = match target.find('?') {
        Some(i) => (target[..i].to_string(), target[i + 1..].to_string()),
        None => (target.clone(), String::new()),
    };
    let mut query = HashMap::new();
    for pair in qs.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = match pair.find('=') {
            Some(i) => (&pair[..i], &pair[i + 1..]),
            None => (pair, ""),
        };
        query.insert(decode(k), decode(v));
    }
    Some(Request { method, path, query, headers, body })
}

pub fn decode(s: &str) -> String {
    percent_encoding::percent_decode_str(s).decode_utf8_lossy().into_owned()
}

fn write_response(w: &mut TcpStream, resp: Response, head: bool, close: bool) -> io::Result<()> {
    let mut out = format!("HTTP/1.1 {} {}\r\n", resp.status, reason(resp.status));
    for (k, v) in &resp.headers {
        out.push_str(k);
        out.push_str(": ");
        out.push_str(v);
        out.push_str("\r\n");
    }
    match &resp.body {
        Body::Empty => out.push_str("Content-Length: 0\r\n"),
        Body::Bytes(b) => out.push_str(&format!("Content-Length: {}\r\n", b.len())),
        Body::HeadOnly(n) => out.push_str(&format!("Content-Length: {}\r\n", n)),
        Body::Stream(_, Some(n)) => out.push_str(&format!("Content-Length: {}\r\n", n)),
        Body::Stream(_, None) => out.push_str("Transfer-Encoding: chunked\r\n"),
    }
    if close {
        out.push_str("Connection: close\r\n");
    }
    out.push_str("\r\n");
    w.write_all(out.as_bytes())?;
    if head {
        return Ok(());
    }
    match resp.body {
        Body::Bytes(b) => w.write_all(&b)?,
        Body::Stream(mut r, Some(n)) => copy_exact(&mut r, w, n)?,
        Body::Stream(mut r, None) => {
            let mut buf = vec![0u8; 32 * 1024];
            loop {
                let n = r.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                w.write_all(format!("{:x}\r\n", n).as_bytes())?;
                w.write_all(&buf[..n])?;
                w.write_all(b"\r\n")?;
                w.flush()?;
            }
            w.write_all(b"0\r\n\r\n")?;
        }
        _ => {}
    }
    w.flush()
}

fn copy_exact(r: &mut Box<dyn Read + Send>, w: &mut TcpStream, mut left: u64) -> io::Result<()> {
    let mut buf = vec![0u8; 128 * 1024];
    while left > 0 {
        let want = if left < buf.len() as u64 { left as usize } else { buf.len() };
        let n = r.read(&mut buf[..want])?;
        if n == 0 {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "source ended early"));
        }
        w.write_all(&buf[..n])?;
        left -= n as u64;
    }
    Ok(())
}
