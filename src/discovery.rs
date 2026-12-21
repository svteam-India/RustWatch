//! Local network camera discovery: scans the local IPv4 subnet for open RTSP ports.

use std::net::{Ipv4Addr, SocketAddrV4, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

/// Start a background scan of the local /24 subnet for RTSP ports 554 and 8554.
pub fn start_scan() -> Receiver<Vec<String>> {
    let (tx, rx) = mpsc::channel();
    let _ = thread::Builder::new()
        .name("rustwatch-discovery".into())
        .spawn(move || {
            let _ = tx.send(scan_local_subnet());
        });
    rx
}

fn local_ipv4() -> Option<Ipv4Addr> {
    let sock = UdpSocket::bind("0.0.0.0:0").ok()?;
    // UDP connect sends no packets, but the OS picks the outgoing interface.
    sock.connect("8.8.8.8:80").ok()?;
    match sock.local_addr().ok()?.ip() {
        std::net::IpAddr::V4(ip) => Some(ip),
        _ => None,
    }
}

fn scan_local_subnet() -> Vec<String> {
    let Some(ip) = local_ipv4() else {
        return Vec::new();
    };
    let octets = ip.octets();
    let (a, b, c) = (octets[0], octets[1], octets[2]);
    let own = octets[3];
    let next = Arc::new(AtomicUsize::new(1));
    let found = Arc::new(Mutex::new(Vec::<String>::new()));
    let mut handles = Vec::new();

    for _ in 0..32 {
        let next = next.clone();
        let found = found.clone();
        handles.push(thread::spawn(move || loop {
            let host = next.fetch_add(1, Ordering::Relaxed);
            if host > 254 {
                break;
            }
            if host == own as usize {
                continue;
            }
            for port in [554u16, 8554u16] {
                let addr = SocketAddrV4::new(Ipv4Addr::new(a, b, c, host as u8), port);
                if TcpStream::connect_timeout(&addr.into(), Duration::from_millis(300)).is_ok() {
                    if let Ok(mut list) = found.lock() {
                        list.push(format!("rtsp://{a}.{b}.{c}.{host}:{port}/"));
                    }
                    break;
                }
            }
        }));
    }
    for h in handles {
        let _ = h.join();
    }
    let mut list = found.lock().map(|v| v.clone()).unwrap_or_default();
    list.sort();
    list
}
