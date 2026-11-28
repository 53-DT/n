//! Thin helpers around ureq (blocking HTTP client with rustls).
use crate::util::*;
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC};
use std::io::Read;
use std::time::Duration;

/// Encode everything except unreserved characters and '/'
pub const PATH_SET: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'_').remove(b'.').remove(b'~').remove(b'/');
/// Strict RFC 3986 encoding (query values, AWS signatures)
pub const STRICT_SET: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'_').remove(b'.').remove(b'~');

pub fn enc_path(s: &str) -> String {
    percent_encoding::utf8_percent_encode(s, PATH_SET).to_string()
}

pub fn enc_strict(s: &str) -> String {
    percent_encoding::utf8_percent_encode(s, STRICT_SET).to_string()
}

pub fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(15))
        .timeout_read(Duration::from_secs(60))
        .timeout_write(Duration::from_secs(60))
        .redirects(5)
        .user_agent("Netfiles-RS")
        .build()
}

pub enum Payload {
    None,
    Bytes(Vec<u8>),
    Stream(Box<dyn Read + Send>),
}

fn transport_err(t: &ureq::Transport) -> FsError {
    let msg = t.to_string();
    let low = msg.to_lowercase();
    let timed = low.contains("timed out") || low.contains("timeout");
    let code = match t.kind() {
        ureq::ErrorKind::Dns => "ENOTFOUND",
        ureq::ErrorKind::ConnectionFailed => {
            if low.contains("refused") {
                "ECONNREFUSED"
            } else if timed {
                "ETIMEDOUT"
            } else {
                "EHOSTUNREACH"
            }
        }
        _ => {
            if timed {
                "ETIMEDOUT"
            } else if low.contains("certificate") || low.contains("invalid peer") {
                "EAUTH"
            } else {
                "EIO"
            }
        }
    };
    err(code, msg)
}

/// Sends the request. HTTP error statuses are returned as normal responses.
pub fn send(req: ureq::Request, body: Payload) -> R<ureq::Response> {
    let r = match body {
        Payload::None => req.call(),
        Payload::Bytes(b) => req.send_bytes(&b),
        Payload::Stream(rd) => req.send(rd),
    };
    match r {
        Ok(resp) => Ok(resp),
        Err(ureq::Error::Status(_, resp)) => Ok(resp),
        Err(ureq::Error::Transport(t)) => Err(transport_err(&t)),
    }
}

pub fn body_text(resp: ureq::Response, max: u64) -> R<String> {
    let mut s = Vec::new();
    resp.into_reader().take(max).read_to_end(&mut s)?;
    Ok(String::from_utf8_lossy(&s).to_string())
}
