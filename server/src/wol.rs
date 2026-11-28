//! Wake-on-LAN and ARP lookup.
use crate::util::*;
use serde_json::{json, Value};
use std::net::{ToSocketAddrs, UdpSocket};

pub fn parse_mac(mac: &str) -> R<[u8; 6]> {
    let h: String = mac.to_ascii_lowercase().chars().filter(|c| c.is_ascii_hexdigit()).collect();
    if h.len() != 12 {
        return Err(err("EINVAL", "Invalid MAC address"));
    }
    let mut out = [0u8; 6];
    for i in 0..6 {
        out[i] = u8::from_str_radix(&h[i * 2..i * 2 + 2], 16).map_err(|_| err("EINVAL", "Invalid MAC address"))?;
    }
    Ok(out)
}

fn resolve(host: &str) -> Option<String> {
    if host.is_empty() {
        return None;
    }
    if host.split('.').count() == 4 && host.split('.').all(|p| p.parse::<u8>().is_ok()) {
        return Some(host.to_string());
    }
    (host, 0u16).to_socket_addrs().ok()?.find(|a| a.is_ipv4()).map(|a| a.ip().to_string())
}

pub fn wake(mac: &str, host: &str) -> R<Value> {
    let m = parse_mac(mac)?;
    let mut pkt = vec![0xffu8; 6];
    for _ in 0..16 {
        pkt.extend_from_slice(&m);
    }
    let mut targets = vec!["255.255.255.255".to_string()];
    if let Some(ip) = resolve(host) {
        let p: Vec<&str> = ip.split('.').collect();
        if p.len() == 4 {
            targets.push(format!("{}.{}.{}.255", p[0], p[1], p[2]));
        }
        targets.push(ip);
    }
    let sock = UdpSocket::bind("0.0.0.0:0")?;
    sock.set_broadcast(true)?;
    let mut sent = 0;
    for _ in 0..3 {
        for t in &targets {
            for port in [9u16, 7u16] {
                if sock.send_to(&pkt, (t.as_str(), port)).is_ok() {
                    sent += 1;
                }
            }
        }
    }
    if sent == 0 {
        return Err(err("EIO", "Could not send the wake-up packet"));
    }
    Ok(json!({ "sent": sent, "targets": targets }))
}

/// MAC of a host the TV talked to recently (from /proc/net/arp).
pub fn arp(host: &str) -> Option<String> {
    let ip = resolve(host)?;
    let text = std::fs::read_to_string("/proc/net/arp").ok()?;
    for line in text.lines().skip(1) {
        let f: Vec<&str> = line.split_whitespace().collect();
        if f.len() >= 4 && f[0] == ip && f[3].len() == 17 && f[3] != "00:00:00:00:00:00" {
            return Some(f[3].to_ascii_lowercase());
        }
    }
    None
}
