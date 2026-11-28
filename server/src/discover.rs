//! Finds SMB servers on the TV's /24 by probing TCP port 445.
use serde_json::{json, Value};
use std::net::{SocketAddr, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::thread;
use std::time::Duration;

fn local_ip() -> Option<String> {
    let s = UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("8.8.8.8:80").ok()?; // no packet is sent; only picks the route
    Some(s.local_addr().ok()?.ip().to_string())
}

pub fn discover() -> Vec<Value> {
    let local = match local_ip() {
        Some(l) if !l.starts_with("127.") && !l.starts_with("0.") => l,
        _ => return Vec::new(),
    };
    let p: Vec<&str> = local.split('.').collect();
    if p.len() != 4 {
        return Vec::new();
    }
    let base = format!("{}.{}.{}", p[0], p[1], p[2]);
    let next = AtomicUsize::new(0);
    let found: Mutex<Vec<u32>> = Mutex::new(Vec::new());
    thread::scope(|sc| {
        for _ in 0..32 {
            sc.spawn(|| loop {
                let i = next.fetch_add(1, Ordering::SeqCst) + 1;
                if i > 254 {
                    break;
                }
                let host = format!("{}.{}", base, i);
                if host == local {
                    continue;
                }
                if let Ok(addr) = format!("{}:445", host).parse::<SocketAddr>() {
                    if TcpStream::connect_timeout(&addr, Duration::from_millis(500)).is_ok() {
                        found.lock().unwrap().push(i as u32);
                    }
                }
            });
        }
    });
    let mut v = found.into_inner().unwrap_or_default();
    v.sort();
    v.into_iter().map(|i| json!({ "host": format!("{}.{}", base, i), "name": Value::Null })).collect()
}
