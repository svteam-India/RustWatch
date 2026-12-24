//! Simple local web view: watch RustWatch cameras from a browser on the same
//! network. Frames are sent as PNG pictures that the page asks for again once
//! per second, so it works without any extra library.

use crate::camera::Frame;
use image::ImageEncoder;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub struct WebCam {
    pub id: i64,
    pub name: String,
    pub status: String,
    pub frame: Option<Arc<Frame>>,
}

pub struct WebView {
    stop: Arc<AtomicBool>,
    pub port: u16,
    shared: Arc<Mutex<Vec<WebCam>>>,
}

impl WebView {
    /// Start the web server on `port` for all network interfaces.
    pub fn start(port: u16) -> Result<Self, String> {
        let listener = TcpListener::bind(("0.0.0.0", port))
            .map_err(|e| format!("Could not open port {port}: {e}"))?;
        listener.set_nonblocking(true).map_err(|e| e.to_string())?;
        let stop = Arc::new(AtomicBool::new(false));
        let shared: Arc<Mutex<Vec<WebCam>>> = Arc::new(Mutex::new(Vec::new()));
        let worker_shared = shared.clone();
        let worker_stop = stop.clone();
        std::thread::Builder::new()
            .name("rustwatch-web".into())
            .spawn(move || {
                while !worker_stop.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            let shared = worker_shared.clone();
                            let _ = std::thread::Builder::new()
                                .name("rustwatch-web-client".into())
                                .spawn(move || handle_client(stream, shared));
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(120));
                        }
                        Err(_) => std::thread::sleep(Duration::from_millis(120)),
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Self {
            stop,
            port,
            shared,
        })
    }

    /// Replace the camera list and newest frames shown by the web page.
    pub fn update(&self, cams: Vec<WebCam>) {
        if let Ok(mut guard) = self.shared.lock() {
            *guard = cams;
        }
    }
}

impl Drop for WebView {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn handle_client(mut stream: TcpStream, shared: Arc<Mutex<Vec<WebCam>>>) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(3)));
    let mut buf = [0u8; 2048];
    let n = match stream.read(&mut buf) {
        Ok(n) if n > 0 => n,
        _ => return,
    };
    let req = String::from_utf8_lossy(&buf[..n]);
    let line = req.lines().next().unwrap_or("");
    let parts: Vec<&str> = line.split_whitespace().collect();
    if parts.len() < 2 {
        return;
    }
    let path = parts[1];
    if path == "/" || path.starts_with("/?") {
        let html = index_html(&shared);
        respond(
            &mut stream,
            "200 OK",
            "text/html; charset=utf-8",
            html.as_bytes(),
        );
    } else if let Some(rest) = path.strip_prefix("/frame/") {
        let id_str = rest
            .split('.')
            .next()
            .unwrap_or("")
            .split('?')
            .next()
            .unwrap_or("");
        let id: i64 = id_str.parse().unwrap_or(-1);
        let frame = shared.lock().ok().and_then(|guard| {
            guard
                .iter()
                .find(|c| c.id == id)
                .and_then(|c| c.frame.clone())
        });
        match frame {
            Some(frame) => match encode_png(&frame) {
                Ok(bytes) => respond(&mut stream, "200 OK", "image/png", &bytes),
                Err(_) => respond(
                    &mut stream,
                    "500 Internal Server Error",
                    "text/plain",
                    b"could not encode picture",
                ),
            },
            None => respond(&mut stream, "404 Not Found", "text/plain", b"no frame"),
        }
    } else {
        respond(&mut stream, "404 Not Found", "text/plain", b"not found");
    }
}

fn respond(stream: &mut TcpStream, status: &str, content_type: &str, body: &[u8]) {
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body);
}

fn encode_png(frame: &Frame) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let enc = image::codecs::png::PngEncoder::new(&mut out);
    enc.write_image(
        &frame.rgb,
        frame.width as u32,
        frame.height as u32,
        image::ExtendedColorType::Rgb8,
    )
    .map_err(|e| e.to_string())?;
    Ok(out)
}

fn index_html(shared: &Arc<Mutex<Vec<WebCam>>>) -> String {
    let cams: Vec<(i64, String, String)> = shared
        .lock()
        .map(|guard| {
            guard
                .iter()
                .map(|c| (c.id, c.name.clone(), c.status.clone()))
                .collect()
        })
        .unwrap_or_default();
    let mut html = String::from(
        "<!doctype html><html><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><title>RustWatch</title><style>body{background:#11141a;color:#e6e8ee;font-family:system-ui,sans-serif;margin:16px}h1{font-size:20px}small{color:#9aa0ad}.grid{display:grid;grid-template-columns:repeat(auto-fill,minmax(320px,1fr));gap:12px}.cam{background:#1a1d24;border:1px solid #3a3f4b;border-radius:8px;padding:8px}img{width:100%;aspect-ratio:16/9;background:#0a0b0e;border-radius:4px;display:block}</style></head><body><h1>RustWatch remote view</h1><p><small>Cameras refresh once per second. Use this page only on your local network.</small></p><div class=\"grid\">",
    );
    for (id, name, status) in &cams {
        html.push_str(&format!(
            "<div class=\"cam\"><div><b>{}</b> <small>{}</small></div><img data-src=\"/frame/{}.png\" alt=\"{}\"></div>",
            escape_html(name),
            escape_html(status),
            id,
            escape_html(name)
        ));
    }
    if cams.is_empty() {
        html.push_str("<p>No cameras configured.</p>");
    }
    html.push_str(
        "</div><script>function refresh(){document.querySelectorAll('img[data-src]').forEach(function(img){img.src=img.dataset.src+'?t='+Date.now();});}refresh();setInterval(refresh,1000);</script></body></html>",
    );
    html
}

fn escape_html(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}
