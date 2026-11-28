mod app;
mod backend;
mod backends;
mod discover;
mod embedded;
mod http;
mod httpc;
mod jobs;
mod smb;
mod subs;
mod util;
mod wol;

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::Arc;

fn random_token() -> String {
    let mut b = [0u8; 16];
    if let Ok(mut f) = std::fs::File::open("/dev/urandom") {
        let _ = f.read_exact(&mut b);
    } else {
        let t = util::now_ms();
        for (i, x) in b.iter_mut().enumerate() {
            *x = ((t >> (i % 8 * 8)) & 0xff) as u8 ^ (i as u8).wrapping_mul(37);
        }
    }
    util::hex(&b)
}

fn main() {
    let mut port: u16 = 7791;
    let mut token = String::new();
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--port" => port = args.next().and_then(|v| v.parse().ok()).unwrap_or(7791),
            "--token" => token = args.next().unwrap_or_default(),
            "--version" => {
                println!("netfiles-server {}", app::VERSION);
                return;
            }
            _ => {}
        }
    }
    if token.is_empty() {
        token = random_token();
    }
    // Fixed port first, any free port if it is taken.
    let listener = match TcpListener::bind(("127.0.0.1", port)).or_else(|_| TcpListener::bind(("127.0.0.1", 0))) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("cannot listen: {}", e);
            std::process::exit(2);
        }
    };
    let real_port = listener.local_addr().map(|a| a.port()).unwrap_or(port);

    // The launcher reads this one line.
    println!("{{\"port\":{},\"token\":\"{}\"}}", real_port, token);
    let _ = std::io::stdout().flush();

    // When the launcher goes away its pipe closes: exit with it.
    std::thread::spawn(|| {
        let mut b = [0u8; 64];
        let mut si = std::io::stdin();
        loop {
            match si.read(&mut b) {
                Ok(0) | Err(_) => std::process::exit(0),
                Ok(_) => {}
            }
        }
    });

    let application = app::App::new(token);
    let handler: Arc<http::Handler> = Arc::new(move |req: &http::Request| application.handle(req));
    http::serve(listener, handler);
}
