//! Shared helpers: error type, time conversion, hex, MIME types.
use std::fmt;
use std::io;
use std::time::{SystemTime, UNIX_EPOCH};

/// Error with one of the codes the UI understands (ENOENT, EACCES, EAUTH, ...).
#[derive(Debug, Clone)]
pub struct FsError {
    pub code: &'static str,
    pub msg: String,
}

pub type R<T> = Result<T, FsError>;

pub fn err<S: Into<String>>(code: &'static str, msg: S) -> FsError {
    FsError { code, msg: msg.into() }
}

impl fmt::Display for FsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.msg)
    }
}

impl From<io::Error> for FsError {
    fn from(e: io::Error) -> Self {
        use io::ErrorKind::*;
        let code = match e.kind() {
            NotFound => "ENOENT",
            PermissionDenied => "EACCES",
            AlreadyExists => "EEXIST",
            TimedOut | WouldBlock => "ETIMEDOUT",
            ConnectionRefused => "ECONNREFUSED",
            ConnectionReset | ConnectionAborted | BrokenPipe | UnexpectedEof => "ECONNRESET",
            _ => "EIO",
        };
        FsError { code, msg: e.to_string() }
    }
}

pub fn io_err(e: FsError) -> io::Error {
    io::Error::new(io::ErrorKind::Other, e.msg)
}

pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

pub fn hex(b: &[u8]) -> String {
    const H: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(b.len() * 2);
    for x in b {
        s.push(H[(x >> 4) as usize] as char);
        s.push(H[(x & 15) as usize] as char);
    }
    s
}

// ---- civil date <-> days since 1970-01-01 (Howard Hinnant's algorithms) ----
pub fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = (if y >= 0 { y } else { y - 399 }) / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

pub fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719468;
    let era = (if z >= 0 { z } else { z - 146096 }) / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

pub fn epoch_ms(y: i64, mo: i64, d: i64, h: i64, mi: i64, s: i64) -> u64 {
    let secs = days_from_civil(y, mo, d) * 86400 + h * 3600 + mi * 60 + s;
    if secs < 0 { 0 } else { (secs as u64) * 1000 }
}

pub fn current_year() -> i64 {
    civil_from_days((now_ms() / 86_400_000) as i64).0
}

pub fn month_index(name: &str) -> Option<i64> {
    const M: [&str; 12] = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];
    let low = name.to_ascii_lowercase();
    let key = low.get(0..3)?;
    M.iter().position(|m| *m == key).map(|i| i as i64 + 1)
}

/// "Mon, 02 Jan 2006 15:04:05 GMT" -> ms
pub fn parse_http_date(s: &str) -> u64 {
    let s = match s.find(',') { Some(i) => &s[i + 1..], None => s };
    let t: Vec<&str> = s.split_whitespace().collect();
    if t.len() < 4 { return 0; }
    let d: i64 = t[0].parse().unwrap_or(0);
    let mo = month_index(t[1]).unwrap_or(0);
    let y: i64 = t[2].parse().unwrap_or(0);
    let hms: Vec<i64> = t[3].split(':').map(|x| x.parse().unwrap_or(0)).collect();
    if d == 0 || mo == 0 || y == 0 || hms.len() < 3 { return 0; }
    epoch_ms(y, mo, d, hms[0], hms[1], hms[2])
}

/// "2024-01-02T03:04:05.000Z" -> ms
pub fn parse_iso(s: &str) -> u64 {
    let n = |a: usize, b: usize| -> Option<i64> { s.get(a..b)?.parse().ok() };
    match (n(0, 4), n(5, 7), n(8, 10), n(11, 13), n(14, 16), n(17, 19)) {
        (Some(y), Some(mo), Some(d), Some(h), Some(mi), Some(se)) => epoch_ms(y, mo, d, h, mi, se),
        _ => 0,
    }
}

/// "YYYYMMDDHHMMSS[.sss]" (UTC) -> ms
pub fn parse_ftp_time(s: &str) -> u64 {
    let n = |a: usize, b: usize| -> Option<i64> { s.get(a..b)?.parse().ok() };
    match (n(0, 4), n(4, 6), n(6, 8), n(8, 10), n(10, 12), n(12, 14)) {
        (Some(y), Some(mo), Some(d), Some(h), Some(mi), Some(se)) => epoch_ms(y, mo, d, h, mi, se),
        _ => 0,
    }
}

/// (YYYYMMDD, YYYYMMDDTHHMMSSZ) for AWS signatures
pub fn amz_dates() -> (String, String) {
    let secs = (now_ms() / 1000) as i64;
    let (y, m, d) = civil_from_days(secs / 86400);
    let rem = secs % 86400;
    let date = format!("{:04}{:02}{:02}", y, m, d);
    let full = format!("{}T{:02}{:02}{:02}Z", date, rem / 3600, (rem % 3600) / 60, rem % 60);
    (date, full)
}

pub fn ext(name: &str) -> String {
    match name.rfind('.') {
        Some(i) if i + 1 < name.len() && !name[i + 1..].contains('/') => name[i + 1..].to_ascii_lowercase(),
        _ => String::new(),
    }
}

pub fn mime_of(name: &str) -> &'static str {
    match ext(name).as_str() {
        "mp4" | "m4v" => "video/mp4",
        "mov" => "video/quicktime",
        "mkv" => "video/x-matroska",
        "webm" => "video/webm",
        "avi" => "video/x-msvideo",
        "ts" | "m2ts" | "mts" => "video/mp2t",
        "mpg" | "mpeg" | "vob" => "video/mpeg",
        "wmv" => "video/x-ms-wmv",
        "flv" => "video/x-flv",
        "3gp" => "video/3gpp",
        "mp3" => "audio/mpeg",
        "m4a" | "alac" => "audio/mp4",
        "aac" => "audio/aac",
        "flac" => "audio/flac",
        "wav" => "audio/wav",
        "ogg" | "opus" => "audio/ogg",
        "wma" => "audio/x-ms-wma",
        "ac3" => "audio/ac3",
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "heic" => "image/heic",
        "avif" => "image/avif",
        "svg" => "image/svg+xml",
        "txt" | "log" | "md" | "html" | "nfo" | "srt" | "ass" | "ssa" => "text/plain; charset=utf-8",
        "vtt" => "text/vtt",
        "json" => "application/json",
        "xml" => "text/xml",
        "pdf" => "application/pdf",
        _ => "application/octet-stream",
    }
}

pub fn join_path(dir: &str, name: &str) -> String {
    let d = dir.trim_end_matches('/');
    format!("{}/{}", d, name)
}

pub fn base_name(p: &str) -> String {
    p.trim_end_matches('/').rsplit('/').next().unwrap_or("").to_string()
}

pub fn parent_of(p: &str) -> String {
    let t = p.trim_end_matches('/');
    match t.rfind('/') {
        Some(0) | None => "/".to_string(),
        Some(i) => t[..i].to_string(),
    }
}

pub fn random_bytes(n: usize) -> Vec<u8> {
    use std::io::Read;
    let mut b = vec![0u8; n];
    if let Ok(mut f) = std::fs::File::open("/dev/urandom") {
        if f.read_exact(&mut b).is_ok() {
            return b;
        }
    }
    let t = now_ms();
    for (i, x) in b.iter_mut().enumerate() {
        *x = ((t.wrapping_mul(6364136223846793005).wrapping_add(i as u64 * 1442695040888963407)) >> 24) as u8;
    }
    b
}
