//! Runs the real screens in a browser, without Tauri. For development only.
//!
//!   cargo run -p erp-net --example dev_server <folder> [port]
//!
//! The folder keeps the data; a new one starts with set-up. This page is on 127.0.0.1 only.
//! Two folders on two ports act like two PCs.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};

use erp_net::Desk;

fn main() {
    let folder = std::env::args().nth(1).expect("name a folder for the data");
    let addr = format!("127.0.0.1:{}", std::env::args().nth(2).unwrap_or("4780".into()));
    let desk = Desk::new(folder.into());
    let listener = TcpListener::bind(&addr).expect("bind");
    println!("Mini ERP dev server: http://{addr}");

    // One thread per connection: browsers open idle spare ones that would block the rest.
    std::thread::scope(|scope| {
        for stream in listener.incoming().flatten() {
            let (desk, addr) = (&desk, &addr);
            scope.spawn(move || serve(stream, desk, addr));
        }
    });
}

fn serve(stream: TcpStream, desk: &Desk, addr: &str) {
    let ui = concat!(env!("CARGO_MANIFEST_DIR"), "/../ui/");
    let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(5)));
    let mut rd = BufReader::new(&stream);
    let mut first = String::new();
    if rd.read_line(&mut first).is_err() || first.is_empty() {
        return;
    }
    let (mut len, mut local, mut is_json) = (0usize, false, false);
    loop {
        let mut h = String::new();
        if rd.read_line(&mut h).is_err() || h.trim().is_empty() {
            break;
        }
        let h = h.trim().to_ascii_lowercase();
        if let Some(v) = h.strip_prefix("content-length:") {
            len = v.trim().parse().unwrap_or(0);
        }
        local |= h == format!("host: {addr}");
        is_json |= h.starts_with("content-type: application/json");
    }
    let path = first.split(' ').nth(1).unwrap_or("/");
    let (code, kind, body) = if let Some(cmd) = path.strip_prefix("/api/") {
        // Host + JSON checks stop other web pages from calling this server.
        let mut buf = vec![0; len.min(1 << 20)];
        if !local || !is_json || rd.read_exact(&mut buf).is_err() {
            ("400 Bad Request", "text/plain", b"Bad request".to_vec())
        } else {
            let args = serde_json::from_slice(&buf).unwrap_or_default();
            let (code, body) = match desk.call(cmd, &args) {
                Ok(reply) => ("200 OK", serde_json::to_vec(&reply)),
                Err(fault) => ("422 Unprocessable", serde_json::to_vec(&fault)),
            };
            (code, "application/json", body.expect("plain data"))
        }
    } else {
        // Plain file names only, so a request can never leave the ui folder.
        let name = if path == "/" { "index.html" } else { &path[1..] };
        let plain = name.bytes().all(|b| b.is_ascii_lowercase() || b == b'.' || b == b'_');
        let kind = match name.rsplit('.').next() {
            Some("html") => Some("text/html; charset=utf-8"),
            Some("js") => Some("text/javascript; charset=utf-8"),
            Some("css") => Some("text/css; charset=utf-8"),
            _ => None,
        };
        let file = kind.filter(|_| plain).map(|k| (name, k));
        match file.and_then(|(f, k)| Some((k, std::fs::read(format!("{ui}{f}")).ok()?))) {
            Some((k, b)) => ("200 OK", k, b),
            None => ("404 Not Found", "text/plain", b"Not found".to_vec()),
        }
    };
    let mut out = &stream;
    let _ = write!(out, "HTTP/1.1 {code}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n", body.len());
    let _ = out.write_all(&body);
}
