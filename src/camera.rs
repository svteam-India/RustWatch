//! Camera sources and the async video pipeline.
//!
//! Each camera runs in a Tokio task. Frames reach the UI through a `watch`
//! channel that always holds the newest frame, so the UI never blocks and
//! never builds a backlog. RTSP URLs and video files are decoded by an
//! `ffmpeg` child process (started with `std::process::Command`) that writes
//! raw RGB24 frames to stdout. A built-in test pattern generator needs no
//! camera and no ffmpeg.

use chrono::Local;
use std::io::{BufReader, ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::watch;

pub const FRAME_W: usize = 640;
pub const FRAME_H: usize = 360;
pub const TARGET_FPS: u64 = 15;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CameraKind {
    TestPattern,
    Rtsp,
    VideoFile,
}

impl CameraKind {
    pub fn as_str(self) -> &'static str {
        match self {
            CameraKind::TestPattern => "test_pattern",
            CameraKind::Rtsp => "rtsp",
            CameraKind::VideoFile => "video_file",
        }
    }

    pub fn from_str(s: &str) -> Option<CameraKind> {
        match s {
            "test_pattern" => Some(CameraKind::TestPattern),
            "rtsp" => Some(CameraKind::Rtsp),
            "video_file" => Some(CameraKind::VideoFile),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct CameraSource {
    pub id: i64,
    pub name: String,
    pub kind: CameraKind,
    pub source: String,
}

/// Connection state of one camera stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StreamStatus {
    Connecting,
    Connected,
    Reconnecting(String),
    Error(String),
}

impl StreamStatus {
    pub fn label(&self) -> &'static str {
        match self {
            StreamStatus::Connecting => "Connecting",
            StreamStatus::Connected => "Connected",
            StreamStatus::Reconnecting(_) => "Reconnecting",
            StreamStatus::Error(_) => "Error",
        }
    }

    pub fn detail(&self) -> &str {
        match self {
            StreamStatus::Reconnecting(msg) | StreamStatus::Error(msg) => msg,
            _ => "",
        }
    }
}

/// One decoded RGB frame.
pub struct Frame {
    pub seq: u64,
    pub width: usize,
    pub height: usize,
    pub rgb: Vec<u8>,
}

/// A running camera worker plus the channels the UI reads from.
pub struct CameraStream {
    pub source: CameraSource,
    frames: watch::Receiver<Option<Arc<Frame>>>,
    status: watch::Receiver<StreamStatus>,
    recording: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
}

impl CameraStream {
    /// Start a background worker for this source on the given Tokio runtime.
    pub fn spawn(source: CameraSource, rt: &tokio::runtime::Handle) -> Self {
        let (tx_frames, rx_frames) = watch::channel(None);
        let (tx_status, rx_status) = watch::channel(StreamStatus::Connecting);
        let recording = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));

        let worker_source = source.clone();
        let worker_recording = recording.clone();
        let worker_stop = stop.clone();
        rt.spawn(async move {
            run_camera(worker_source, tx_frames, tx_status, worker_recording, worker_stop).await;
        });

        Self {
            source,
            frames: rx_frames,
            status: rx_status,
            recording,
            stop,
        }
    }

    /// The newest frame, if one has arrived. Never blocks.
    pub fn latest_frame(&self) -> Option<Arc<Frame>> {
        self.frames.borrow().clone()
    }

    pub fn status(&self) -> StreamStatus {
        self.status.borrow().clone()
    }

    pub fn is_recording(&self) -> bool {
        self.recording.load(Ordering::Relaxed)
    }

    pub fn set_recording(&self, on: bool) {
        self.recording.store(on, Ordering::Relaxed);
    }
}

impl Drop for CameraStream {
    fn drop(&mut self) {
        // Ask the worker to stop and to kill its ffmpeg child process.
        self.stop.store(true, Ordering::Relaxed);
    }
}

// ---------------------------------------------------------------------------
// Worker
// ---------------------------------------------------------------------------

async fn run_camera(
    source: CameraSource,
    tx_frames: watch::Sender<Option<Arc<Frame>>>,
    tx_status: watch::Sender<StreamStatus>,
    recording: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
) {
    match source.kind {
        CameraKind::TestPattern => run_test_pattern(&source, tx_frames, tx_status, recording, stop).await,
        CameraKind::Rtsp | CameraKind::VideoFile => {
            run_ffmpeg_loop(&source, tx_frames, tx_status, recording, stop).await
        }
    }
}

async fn run_test_pattern(
    source: &CameraSource,
    tx_frames: watch::Sender<Option<Arc<Frame>>>,
    tx_status: watch::Sender<StreamStatus>,
    recording: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
) {
    tx_status.send_replace(StreamStatus::Connected);
    let period = Duration::from_millis(1000 / TARGET_FPS);
    let mut ticker = tokio::time::interval(period);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let start = Instant::now();
    let mut seq: u64 = 0;
    let mut recorder = Recorder::new();

    while !stop.load(Ordering::Relaxed) {
        ticker.tick().await;
        if stop.load(Ordering::Relaxed) {
            break;
        }
        let t = start.elapsed().as_secs_f32();
        let frame = Arc::new(generate_test_pattern(seq, t));
        recorder.push(recording.load(Ordering::Relaxed), &source.name, &frame);
        tx_frames.send_replace(Some(frame));
        seq += 1;
    }
}

async fn run_ffmpeg_loop(
    source: &CameraSource,
    tx_frames: watch::Sender<Option<Arc<Frame>>>,
    tx_status: watch::Sender<StreamStatus>,
    recording: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
) {
    loop {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        tx_frames.send_replace(None);
        tx_status.send_replace(StreamStatus::Connecting);

        let src = source.clone();
        let tx_f = tx_frames.clone();
        let tx_s = tx_status.clone();
        let rec = recording.clone();
        let st = stop.clone();

        // ffmpeg uses a blocking child process and blocking pipe reads.
        let result = tokio::task::spawn_blocking(move || ffmpeg_reader(&src, &tx_f, &tx_s, &rec, &st)).await;

        if stop.load(Ordering::Relaxed) {
            break;
        }

        let (status, delay_ms) = match result {
            Ok(Ok(())) => (StreamStatus::Error("stream stopped".to_string()), 5000),
            Ok(Err(msg)) if msg.starts_with("ffmpeg not found") => (StreamStatus::Error(msg), 5000),
            Ok(Err(msg)) => (StreamStatus::Reconnecting(msg), 2000),
            Err(e) => (StreamStatus::Reconnecting(format!("worker error: {e}")), 2000),
        };
        tx_frames.send_replace(None);
        tx_status.send_replace(status);

        // Wait before reconnecting, but stay responsive to stop requests.
        let mut waited = 0u64;
        while waited < delay_ms && !stop.load(Ordering::Relaxed) {
            tokio::time::sleep(Duration::from_millis(100)).await;
            waited += 100;
        }
    }
}

/// Read raw RGB frames from an ffmpeg child process. Runs on a blocking thread.
fn ffmpeg_reader(
    source: &CameraSource,
    tx_frames: &watch::Sender<Option<Arc<Frame>>>,
    tx_status: &watch::Sender<StreamStatus>,
    recording: &Arc<AtomicBool>,
    stop: &Arc<AtomicBool>,
) -> Result<(), String> {
    let mut cmd = Command::new("ffmpeg");
    cmd.arg("-hide_banner").arg("-loglevel").arg("error");
    if source.kind == CameraKind::Rtsp {
        cmd.arg("-rtsp_transport").arg("tcp");
    }
    cmd.arg("-i")
        .arg(&source.source)
        .arg("-an")
        .arg("-vf")
        .arg(format!("scale={}:{}", FRAME_W, FRAME_H))
        .arg("-r")
        .arg(TARGET_FPS.to_string())
        .arg("-f")
        .arg("rawvideo")
        .arg("-pix_fmt")
        .arg("rgb24")
        .arg("pipe:1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("ffmpeg not found on PATH ({e})"))?;

    let stdout = child.stdout.take().ok_or_else(|| "ffmpeg: no stdout pipe".to_string())?;
    let mut stdout = BufReader::new(stdout);

    let frame_size = FRAME_W * FRAME_H * 3;
    let mut buf = vec![0u8; frame_size];
    let mut seq: u64 = 0;
    let mut connected = false;
    let mut recorder = Recorder::new();

    let outcome: Result<(), String> = loop {
        if stop.load(Ordering::Relaxed) {
            break Ok(());
        }
        match stdout.read_exact(&mut buf) {
            Ok(()) => {
                if !connected {
                    tx_status.send_replace(StreamStatus::Connected);
                    connected = true;
                }
                let frame = Arc::new(Frame {
                    seq,
                    width: FRAME_W,
                    height: FRAME_H,
                    rgb: buf.clone(),
                });
                recorder.push(recording.load(Ordering::Relaxed), &source.name, &frame);
                tx_frames.send_replace(Some(frame));
                seq += 1;
            }
            Err(e) if e.kind() == ErrorKind::UnexpectedEof => {
                break Err("stream ended".to_string());
            }
            Err(e) => {
                break Err(format!("read error: {e}"));
            }
        }
    };

    // Stop ffmpeg and collect the last error line, if any.
    drop(stdout);
    let _ = child.kill();
    let mut stderr_text = String::new();
    if let Some(mut stderr) = child.stderr.take() {
        let _ = stderr.read_to_string(&mut stderr_text);
    }
    let _ = child.wait();

    outcome.map_err(|msg| {
        let last_line = stderr_text
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .last()
            .unwrap_or("");
        if last_line.is_empty() {
            msg
        } else {
            let short: String = last_line.chars().take(140).collect();
            format!("{msg}: {short}")
        }
    })
}

// ---------------------------------------------------------------------------
// Recording (PNG frame sequence, no ffmpeg needed)
// ---------------------------------------------------------------------------

struct Recorder {
    dir: Option<PathBuf>,
    index: u32,
}

impl Recorder {
    fn new() -> Self {
        Self { dir: None, index: 0 }
    }

    /// Write every second frame to `./recordings/<camera>_<timestamp>/`.
    fn push(&mut self, active: bool, camera_name: &str, frame: &Frame) {
        if !active {
            self.dir = None;
            self.index = 0;
            return;
        }
        if self.dir.is_none() {
            let safe = sanitize_name(camera_name);
            let stamp = Local::now().format("%Y%m%d_%H%M%S");
            let dir = PathBuf::from("recordings").join(format!("{safe}_{stamp}"));
            if std::fs::create_dir_all(&dir).is_err() {
                return;
            }
            self.dir = Some(dir);
            self.index = 0;
        }
        if self.index % 2 == 0 {
            if let Some(dir) = &self.dir {
                let path = dir.join(format!("frame_{:05}.png", self.index / 2));
                let _ = save_rgb_png(&path, frame);
            }
        }
        self.index += 1;
    }
}

fn sanitize_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    let trimmed = cleaned.trim_matches('_').to_string();
    if trimmed.is_empty() {
        "camera".to_string()
    } else {
        trimmed
    }
}

fn save_rgb_png(path: &Path, frame: &Frame) -> Result<(), String> {
    image::save_buffer(
        path,
        &frame.rgb,
        frame.width as u32,
        frame.height as u32,
        image::ExtendedColorType::Rgb8,
    )
    .map_err(|e| e.to_string())
}

/// Save the frame as a timestamped PNG in `./snapshots/`.
pub fn save_snapshot(camera_name: &str, frame: &Frame) -> Result<PathBuf, String> {
    std::fs::create_dir_all("snapshots").map_err(|e| format!("cannot create snapshots dir: {e}"))?;
    let stamp = Local::now().format("%Y%m%d_%H%M%S_%3f");
    let path = PathBuf::from("snapshots").join(format!("{}_{}.png", sanitize_name(camera_name), stamp));
    save_rgb_png(&path, frame)?;
    Ok(path)
}

// ---------------------------------------------------------------------------
// Motion detection helpers
// ---------------------------------------------------------------------------

/// Convert an RGB frame to a small grayscale image (samples every second pixel).
pub fn downsample_gray(rgb: &[u8], width: usize, height: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity((width / 2 + 1) * (height / 2 + 1));
    for y in (0..height).step_by(2) {
        for x in (0..width).step_by(2) {
            let i = (y * width + x) * 3;
            if i + 2 < rgb.len() {
                let r = rgb[i] as f32;
                let g = rgb[i + 1] as f32;
                let b = rgb[i + 2] as f32;
                out.push((0.299 * r + 0.587 * g + 0.114 * b) as u8);
            }
        }
    }
    out
}

/// Mean absolute grayscale difference between two frames (0.0 to 255.0).
pub fn motion_score(prev_gray: &[u8], cur_gray: &[u8]) -> f32 {
    if prev_gray.len() != cur_gray.len() || cur_gray.is_empty() {
        return 0.0;
    }
    let sum: u64 = prev_gray
        .iter()
        .zip(cur_gray.iter())
        .map(|(a, b)| (*a as i32 - *b as i32).unsigned_abs() as u64)
        .sum();
    sum as f32 / cur_gray.len() as f32
}

// ---------------------------------------------------------------------------
// Built-in test pattern generator
// ---------------------------------------------------------------------------

fn generate_test_pattern(seq: u64, t: f32) -> Frame {
    let w = FRAME_W;
    let h = FRAME_H;
    let mut rgb = vec![0u8; w * h * 3];

    // Classic 8-bar colour pattern.
    const BARS: [[u8; 3]; 8] = [
        [235, 235, 235],
        [235, 235, 16],
        [16, 235, 235],
        [16, 235, 16],
        [235, 16, 235],
        [235, 16, 16],
        [16, 16, 235],
        [24, 24, 24],
    ];
    let horizon = (h as f32 * 0.72) as usize;
    for y in 0..h {
        for x in 0..w {
            let i = (y * w + x) * 3;
            if y < horizon {
                // Slightly darker toward the bottom for a scanline look.
                let shade = 1.0 - 0.35 * (y as f32 / horizon as f32);
                let bar = ((x * 8) / w).min(7);
                let c = BARS[bar];
                rgb[i] = (c[0] as f32 * shade) as u8;
                rgb[i + 1] = (c[1] as f32 * shade) as u8;
                rgb[i + 2] = (c[2] as f32 * shade) as u8;
            } else {
                // Dark gradient floor with a moving scan line.
                let depth = (y - horizon) as f32 / (h - horizon) as f32;
                let base = 18.0 + depth * 40.0;
                let scan_y = horizon as f32 + depth_frac(t * 0.8) * (h - horizon) as f32;
                let glow = (1.0 - ((y as f32 - scan_y).abs() / 6.0)).max(0.0) * 120.0;
                rgb[i] = (base + glow * 0.4) as u8;
                rgb[i + 1] = (base + glow * 0.8) as u8;
                rgb[i + 2] = (base + glow) as u8;
            }
        }
    }

    // Faint grid lines over the colour bars.
    for y in (0..horizon).step_by(60) {
        for x in 0..w {
            let i = (y * w + x) * 3;
            rgb[i] /= 2;
            rgb[i + 1] /= 2;
            rgb[i + 2] /= 2;
        }
    }
    for x in (0..w).step_by(80) {
        for y in 0..horizon {
            let i = (y * w + x) * 3;
            rgb[i] /= 2;
            rgb[i + 1] /= 2;
            rgb[i + 2] /= 2;
        }
    }

    // Bouncing square: the moving object that triggers motion detection.
    let size = 110usize;
    let cx = ((t * 0.35).sin() * 0.5 + 0.5) * (w - size) as f32;
    let cy = ((t * 0.23).cos() * 0.5 + 0.5) * (h - size) as f32;
    let x0 = cx as usize;
    let y0 = cy as usize;
    for y in y0..(y0 + size).min(h) {
        for x in x0..(x0 + size).min(w) {
            let i = (y * w + x) * 3;
            let edge = x < x0 + 6 || y < y0 + 6 || x >= x0 + size - 6 || y >= y0 + size - 6;
            if edge {
                rgb[i] = 240;
                rgb[i + 1] = 60;
                rgb[i + 2] = 40;
            } else {
                rgb[i] = 245;
                rgb[i + 1] = 245;
                rgb[i + 2] = 245;
            }
        }
    }

    // Frame counter strip: grows from left to right, resets every 90 frames.
    let progress = (seq % 90) as f32 / 90.0;
    let strip_w = (progress * w as f32) as usize;
    for y in (h - 10)..h {
        for x in 0..strip_w {
            let i = (y * w + x) * 3;
            rgb[i] = 80;
            rgb[i + 1] = 200;
            rgb[i + 2] = 255;
        }
    }

    Frame {
        seq,
        width: w,
        height: h,
        rgb,
    }
}

/// 0.0..1.0 sawtooth wave for the moving scan line.
fn depth_frac(t: f32) -> f32 {
    let v = t - t.floor();
    if v < 0.0 {
        0.0
    } else {
        v
    }
}
