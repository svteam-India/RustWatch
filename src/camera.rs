//! Camera sources and the async video pipeline.
//!
//! Each camera runs in a Tokio task. Frames reach the UI through a `watch`
//! channel that always holds the newest frame, so the UI never blocks and
//! never builds a backlog. RTSP URLs and video files are decoded by an
//! `ffmpeg` child process (started with `std::process::Command`) that writes
//! raw RGB24 frames to stdout. A built-in test pattern generator needs no
//! camera and no ffmpeg.

use crate::paths;
use chrono::{Datelike, Local, Timelike};
use std::io::{BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};
use tokio::sync::watch;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Schedule {
    pub enabled: bool,
    pub start_hour: u32,
    pub end_hour: u32,
    /// Bit 0 = Monday, ..., bit 6 = Sunday. 0 means every day.
    pub days: u8,
}

impl Default for Schedule {
    fn default() -> Self {
        Self {
            enabled: false,
            start_hour: 8,
            end_hour: 18,
            days: 0x7F,
        }
    }
}

impl Schedule {
    pub fn is_active(&self, now: chrono::DateTime<Local>) -> bool {
        if !self.enabled {
            return true;
        }
        let day_bit = 1u8 << now.weekday().num_days_from_monday();
        if self.days != 0 && (self.days & day_bit) == 0 {
            return false;
        }
        let h = now.hour();
        if self.start_hour == self.end_hour {
            return true;
        }
        if self.start_hour < self.end_hour {
            h >= self.start_hour && h < self.end_hour
        } else {
            h >= self.start_hour || h < self.end_hour
        }
    }

    pub fn encode(self) -> String {
        format!(
            "{};{};{};{}",
            if self.enabled { 1 } else { 0 },
            self.start_hour,
            self.end_hour,
            self.days
        )
    }

    pub fn decode(s: &str) -> Option<Self> {
        let mut p = s.split(';');
        let enabled = p.next()? == "1";
        let start_hour = p.next()?.parse().ok()?;
        let end_hour = p.next()?.parse().ok()?;
        let days = p.next()?.parse().ok()?;
        Some(Self {
            enabled,
            start_hour,
            end_hour,
            days,
        })
    }
}

pub const FRAME_W: usize = 640;
pub const FRAME_H: usize = 360;
pub const TARGET_FPS: u64 = 15;

/// No decoded frame for this long after connecting: treat the stream as stalled.
const RTSP_STALL: Duration = Duration::from_secs(4);
const VIDEO_FILE_STALL: Duration = Duration::from_secs(8);
/// No first frame for this long after start: stop ffmpeg and try again.
const CONNECT_STALL: Duration = Duration::from_secs(15);

/// True when a stream with no decoded frame for `idle` must be restarted.
pub(crate) fn frame_stall(kind: CameraKind, connected: bool, idle: Duration) -> bool {
    if !connected {
        return idle >= CONNECT_STALL;
    }
    let limit = match kind {
        CameraKind::Rtsp => RTSP_STALL,
        CameraKind::VideoFile => VIDEO_FILE_STALL,
        CameraKind::TestPattern => Duration::MAX,
    };
    idle >= limit
}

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

/// Container format for recorded video files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordFormat {
    Mkv,
    Mp4,
}

impl RecordFormat {
    pub fn ext(self) -> &'static str {
        match self {
            RecordFormat::Mkv => "mkv",
            RecordFormat::Mp4 => "mp4",
        }
    }

    fn from_u8(v: u8) -> Self {
        match v {
            1 => RecordFormat::Mp4,
            _ => RecordFormat::Mkv,
        }
    }

    /// Short pros shown in the UI help.
    pub fn pros(self) -> [&'static str; 3] {
        match self {
            RecordFormat::Mkv => [
                "Stays playable after a crash or power cut.",
                "Free and open format, no license limits.",
                "One file can hold almost any video codec.",
            ],
            RecordFormat::Mp4 => [
                "Plays on almost every phone, TV and browser.",
                "Good for sharing and sending files.",
                "Same picture quality in a small file.",
            ],
        }
    }

    /// Short cons shown in the UI help.
    pub fn cons(self) -> [&'static str; 3] {
        match self {
            RecordFormat::Mkv => [
                "Some phones, TVs and editors cannot open it.",
                "Apple QuickTime does not play it.",
                "Needs a player such as VLC.",
            ],
            RecordFormat::Mp4 => [
                "A crash or power cut can leave the file unplayable.",
                "The index is written at the end of the recording.",
                "More complex patent and license rules.",
            ],
        }
    }
}

/// Connection state of one camera stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StreamStatus {
    Connecting,
    Connected,
    Reconnecting(String),
    Error(String),
    Stopped,
}

impl StreamStatus {
    pub fn label(&self) -> &'static str {
        match self {
            StreamStatus::Connecting => "Connecting",
            StreamStatus::Connected => "Connected",
            StreamStatus::Reconnecting(_) => "Reconnecting",
            StreamStatus::Error(_) => "Error",
            StreamStatus::Stopped => "Stopped",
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
    record_format: Arc<AtomicU8>,
    schedule: Arc<std::sync::Mutex<Schedule>>,
    filename_template: Arc<std::sync::Mutex<String>>,
    split_minutes: Arc<AtomicU32>,
    split_mb: Arc<AtomicU32>,
    overlay_ts: Arc<AtomicBool>,
    enabled: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
}

impl CameraStream {
    /// Start a background worker for this source on the given Tokio runtime.
    pub fn spawn(source: CameraSource, rt: &tokio::runtime::Handle) -> Self {
        let (tx_frames, rx_frames) = watch::channel(None);
        let (tx_status, rx_status) = watch::channel(StreamStatus::Connecting);
        let recording = Arc::new(AtomicBool::new(false));
        let record_format = Arc::new(AtomicU8::new(RecordFormat::Mkv as u8));
        let schedule = Arc::new(std::sync::Mutex::new(Schedule::default()));
        let filename_template = Arc::new(std::sync::Mutex::new("{camera}_{datetime}".to_string()));
        let split_minutes = Arc::new(AtomicU32::new(0));
        let split_mb = Arc::new(AtomicU32::new(0));
        let overlay_ts = Arc::new(AtomicBool::new(false));
        let enabled = Arc::new(AtomicBool::new(true));
        let stop = Arc::new(AtomicBool::new(false));

        let worker_source = source.clone();
        let worker_recording = recording.clone();
        let worker_format = record_format.clone();
        let worker_schedule = schedule.clone();
        let worker_template = filename_template.clone();
        let worker_split_min = split_minutes.clone();
        let worker_split_mb = split_mb.clone();
        let worker_overlay = overlay_ts.clone();
        let worker_enabled = enabled.clone();
        let worker_stop = stop.clone();
        rt.spawn(async move {
            run_camera(
                worker_source,
                tx_frames,
                tx_status,
                worker_recording,
                worker_format,
                worker_schedule,
                worker_template,
                worker_split_min,
                worker_split_mb,
                worker_overlay,
                worker_enabled,
                worker_stop,
            )
            .await;
        });

        Self {
            source,
            frames: rx_frames,
            status: rx_status,
            recording,
            record_format,
            schedule,
            filename_template,
            split_minutes,
            split_mb,
            overlay_ts,
            enabled,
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

    pub fn set_record_format(&self, format: RecordFormat) {
        self.record_format.store(format as u8, Ordering::Relaxed);
    }

    pub fn set_schedule(&self, schedule: Schedule) {
        if let Ok(mut guard) = self.schedule.lock() {
            *guard = schedule;
        }
    }

    pub fn set_filename_template(&self, template: &str) {
        if let Ok(mut guard) = self.filename_template.lock() {
            *guard = template.to_string();
        }
    }

    /// Auto-split recordings after this many minutes or megabytes (0 = off).
    pub fn set_split(&self, minutes: u32, megabytes: u32) {
        self.split_minutes.store(minutes, Ordering::Relaxed);
        self.split_mb.store(megabytes, Ordering::Relaxed);
    }

    /// Draw the date and time on recorded frames when true.
    pub fn set_timestamp_overlay(&self, on: bool) {
        self.overlay_ts.store(on, Ordering::Relaxed);
    }

    /// Start or stop the camera worker (off = no connection, no ffmpeg).
    pub fn set_enabled(&self, on: bool) {
        self.enabled.store(on, Ordering::Relaxed);
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    #[cfg(test)]
    pub fn record_format(&self) -> RecordFormat {
        RecordFormat::from_u8(self.record_format.load(Ordering::Relaxed))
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

fn current_template(template: &Arc<std::sync::Mutex<String>>) -> String {
    template
        .lock()
        .map(|s| s.clone())
        .unwrap_or_else(|_| "{camera}_{datetime}".to_string())
}

fn schedule_allows(schedule: &Arc<std::sync::Mutex<Schedule>>) -> bool {
    schedule
        .lock()
        .map(|s| s.is_active(Local::now()))
        .unwrap_or(true)
}

#[allow(clippy::too_many_arguments)]
async fn run_camera(
    source: CameraSource,
    tx_frames: watch::Sender<Option<Arc<Frame>>>,
    tx_status: watch::Sender<StreamStatus>,
    recording: Arc<AtomicBool>,
    record_format: Arc<AtomicU8>,
    schedule: Arc<std::sync::Mutex<Schedule>>,
    filename_template: Arc<std::sync::Mutex<String>>,
    split_minutes: Arc<AtomicU32>,
    split_mb: Arc<AtomicU32>,
    overlay_ts: Arc<AtomicBool>,
    enabled: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
) {
    match source.kind {
        CameraKind::TestPattern => {
            run_test_pattern(
                &source,
                tx_frames,
                tx_status,
                recording,
                record_format,
                schedule,
                filename_template,
                split_minutes,
                split_mb,
                overlay_ts,
                enabled,
                stop,
            )
            .await
        }
        CameraKind::Rtsp | CameraKind::VideoFile => {
            run_ffmpeg_loop(
                &source,
                tx_frames,
                tx_status,
                recording,
                record_format,
                schedule,
                filename_template,
                split_minutes,
                split_mb,
                overlay_ts,
                enabled,
                stop,
            )
            .await
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_test_pattern(
    source: &CameraSource,
    tx_frames: watch::Sender<Option<Arc<Frame>>>,
    tx_status: watch::Sender<StreamStatus>,
    recording: Arc<AtomicBool>,
    record_format: Arc<AtomicU8>,
    schedule: Arc<std::sync::Mutex<Schedule>>,
    filename_template: Arc<std::sync::Mutex<String>>,
    split_minutes: Arc<AtomicU32>,
    split_mb: Arc<AtomicU32>,
    overlay_ts: Arc<AtomicBool>,
    enabled: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
) {
    tx_status.send_replace(if enabled.load(Ordering::Relaxed) {
        StreamStatus::Connected
    } else {
        StreamStatus::Stopped
    });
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
        if !enabled.load(Ordering::Relaxed) {
            recorder.stop();
            tx_frames.send_replace(None);
            tx_status.send_replace(StreamStatus::Stopped);
            continue;
        }
        let t = start.elapsed().as_secs_f32();
        let frame = Arc::new(generate_test_pattern(seq, t));
        let format = RecordFormat::from_u8(record_format.load(Ordering::Relaxed));
        let template = current_template(&filename_template);
        recorder.push(
            recording.load(Ordering::Relaxed) && schedule_allows(&schedule),
            &source.name,
            format,
            &template,
            &frame,
            overlay_ts.load(Ordering::Relaxed),
            split_minutes.load(Ordering::Relaxed),
            split_mb.load(Ordering::Relaxed),
        );
        tx_frames.send_replace(Some(frame));
        seq += 1;
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_ffmpeg_loop(
    source: &CameraSource,
    tx_frames: watch::Sender<Option<Arc<Frame>>>,
    tx_status: watch::Sender<StreamStatus>,
    recording: Arc<AtomicBool>,
    record_format: Arc<AtomicU8>,
    schedule: Arc<std::sync::Mutex<Schedule>>,
    filename_template: Arc<std::sync::Mutex<String>>,
    split_minutes: Arc<AtomicU32>,
    split_mb: Arc<AtomicU32>,
    overlay_ts: Arc<AtomicBool>,
    enabled: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
) {
    // RTSP: start with UDP (the RTSP default). If that gives no video, the
    // next try uses TCP, and so on. A transport that delivered frames is kept
    // for reconnects.
    let mut rtsp_udp = true;
    loop {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        if !enabled.load(Ordering::Relaxed) {
            tx_frames.send_replace(None);
            tx_status.send_replace(StreamStatus::Stopped);
            while !stop.load(Ordering::Relaxed) && !enabled.load(Ordering::Relaxed) {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            continue;
        }
        tx_frames.send_replace(None);
        tx_status.send_replace(StreamStatus::Connecting);

        let src = source.clone();
        let tx_f = tx_frames.clone();
        let tx_s = tx_status.clone();
        let rec = recording.clone();
        let fmt = record_format.clone();
        let sched = schedule.clone();
        let tmpl = filename_template.clone();
        let spm = split_minutes.clone();
        let spb = split_mb.clone();
        let ovl = overlay_ts.clone();
        let ena = enabled.clone();
        let st = stop.clone();
        let udp = rtsp_udp;
        let delivered = Arc::new(AtomicBool::new(false));
        let delivered_worker = delivered.clone();

        // ffmpeg uses a blocking child process and blocking pipe reads.
        let result = tokio::task::spawn_blocking(move || {
            ffmpeg_reader(
                &src,
                &tx_f,
                &tx_s,
                &rec,
                &fmt,
                &sched,
                &tmpl,
                &spm,
                &spb,
                &ovl,
                &ena,
                &st,
                udp,
                &delivered_worker,
            )
        })
        .await;

        if stop.load(Ordering::Relaxed) {
            break;
        }
        if !enabled.load(Ordering::Relaxed) {
            tx_frames.send_replace(None);
            tx_status.send_replace(StreamStatus::Stopped);
            continue;
        }
        if source.kind == CameraKind::Rtsp && !delivered.load(Ordering::Relaxed) {
            rtsp_udp = !rtsp_udp;
        }

        let (status, delay_ms) = match (source.kind, result) {
            // A video file restarts from the top when it reaches the end.
            (CameraKind::VideoFile, Ok(Ok(()))) => (StreamStatus::Connecting, 300),
            (_, Ok(Ok(()))) => (StreamStatus::Error("stream stopped".to_string()), 1000),
            (_, Ok(Err(msg))) if msg.starts_with("ffmpeg not found") => {
                (StreamStatus::Error(msg), 5000)
            }
            // Retry at once when a stream stalls or drops.
            (_, Ok(Err(msg))) => (StreamStatus::Reconnecting(msg), 300),
            (_, Err(e)) => (
                StreamStatus::Reconnecting(format!("worker error: {e}")),
                300,
            ),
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

/// Find ffmpeg: first `ffmpeg.exe` (or `ffmpeg`) next to the program, then PATH.
pub(crate) fn ffmpeg_program() -> std::ffi::OsString {
    let dir = paths::program_dir();
    let names: &[&str] = if cfg!(windows) {
        &["ffmpeg.exe"]
    } else {
        &["ffmpeg"]
    };
    for name in names {
        let path = dir.join(name);
        if path.is_file() {
            return path.into_os_string();
        }
    }
    std::ffi::OsString::from("ffmpeg")
}

/// ffmpeg command that opens no console window on Windows.
fn ffmpeg_command() -> Command {
    let mut cmd = Command::new(ffmpeg_program());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// Read raw RGB frames from an ffmpeg child process. Runs on a blocking thread.
#[allow(clippy::too_many_arguments)]
fn ffmpeg_reader(
    source: &CameraSource,
    tx_frames: &watch::Sender<Option<Arc<Frame>>>,
    tx_status: &watch::Sender<StreamStatus>,
    recording: &Arc<AtomicBool>,
    record_format: &Arc<AtomicU8>,
    schedule: &Arc<std::sync::Mutex<Schedule>>,
    filename_template: &Arc<std::sync::Mutex<String>>,
    split_minutes: &Arc<AtomicU32>,
    split_mb: &Arc<AtomicU32>,
    overlay_ts: &Arc<AtomicBool>,
    enabled: &Arc<AtomicBool>,
    stop: &Arc<AtomicBool>,
    rtsp_udp: bool,
    delivered: &Arc<AtomicBool>,
) -> Result<(), String> {
    let mut cmd = ffmpeg_command();
    cmd.arg("-hide_banner").arg("-loglevel").arg("error");
    match source.kind {
        CameraKind::Rtsp => {
            // UDP is the RTSP default. Some cameras only send video over UDP,
            // others only over TCP; the caller tries the other one on failure.
            cmd.arg("-rtsp_transport")
                .arg(if rtsp_udp { "udp" } else { "tcp" });
            // Give up on a dead camera or a stalled connection instead of hanging.
            cmd.arg("-timeout").arg("10000000");
        }
        CameraKind::VideoFile => {
            // Play at native speed; without this ffmpeg decodes the file as fast as possible.
            cmd.arg("-re");
        }
        CameraKind::TestPattern => {}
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

    let mut child = cmd.spawn().map_err(|e| {
        format!("ffmpeg not found (missing ffmpeg.exe next to RustWatch.exe or on PATH: {e})")
    })?;

    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "ffmpeg: no stdout pipe".to_string())?;

    // Drain stderr in its own thread. If nobody reads it, the pipe fills up
    // and ffmpeg blocks on its own log output (common with RTSP errors).
    let stderr_thread = child.stderr.take().map(|mut err| {
        thread::spawn(move || {
            let mut tail: Vec<u8> = Vec::new();
            let mut chunk = [0u8; 4096];
            loop {
                match err.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(n) => {
                        tail.extend_from_slice(&chunk[..n]);
                        if tail.len() > 16384 {
                            let cut = tail.len() - 8192;
                            tail.drain(..cut);
                        }
                    }
                    Err(_) => break,
                }
            }
            String::from_utf8_lossy(&tail).into_owned()
        })
    });

    // Read stdout in a thread and pass chunks back, so this loop can check
    // the stop flag and kill ffmpeg quickly when a stream stalls.
    let (tx_chunk, rx_chunk) = mpsc::sync_channel::<Result<Vec<u8>, std::io::Error>>(8);
    let reader = thread::spawn(move || {
        let mut stdout = BufReader::new(stdout);
        let mut chunk = vec![0u8; 64 * 1024];
        loop {
            match stdout.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    if tx_chunk.send(Ok(chunk[..n].to_vec())).is_err() {
                        break;
                    }
                }
                Err(e) => {
                    let _ = tx_chunk.send(Err(e));
                    break;
                }
            }
        }
    });

    let frame_size = FRAME_W * FRAME_H * 3;
    let mut buf = vec![0u8; frame_size];
    let mut filled = 0usize;
    let mut seq: u64 = 0;
    let mut connected = false;
    let mut recorder = Recorder::new();
    let mut last_frame_at = Instant::now();

    let outcome: Result<(), String> = loop {
        if stop.load(Ordering::Relaxed) || !enabled.load(Ordering::Relaxed) {
            break Ok(());
        }
        let chunk = match rx_chunk.recv_timeout(Duration::from_millis(50)) {
            Ok(Ok(c)) => c,
            Ok(Err(e)) => break Err(format!("read error: {e}")),
            Err(RecvTimeoutError::Timeout) => {
                // ffmpeg is alive but sends no frames: the stream has stalled.
                // Stop ffmpeg and let the loop reconnect at once.
                let idle = last_frame_at.elapsed();
                if frame_stall(source.kind, connected, idle) {
                    break Err(format!(
                        "stream stalled: no video for {:.0}s",
                        idle.as_secs_f32()
                    ));
                }
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => {
                if source.kind == CameraKind::VideoFile && !stop.load(Ordering::Relaxed) {
                    // Normal end of file: the loop restarts it from the top.
                    break Ok(());
                }
                break Err("stream ended".to_string());
            }
        };

        // Copy bytes into the frame buffer and send each full frame.
        let mut pos = 0usize;
        while pos < chunk.len() {
            let take = (frame_size - filled).min(chunk.len() - pos);
            buf[filled..filled + take].copy_from_slice(&chunk[pos..pos + take]);
            filled += take;
            pos += take;
            if filled == frame_size {
                filled = 0;
                last_frame_at = Instant::now();
                if !connected {
                    tx_status.send_replace(StreamStatus::Connected);
                    connected = true;
                    delivered.store(true, Ordering::Relaxed);
                }
                let frame = Arc::new(Frame {
                    seq,
                    width: FRAME_W,
                    height: FRAME_H,
                    rgb: buf.clone(),
                });
                let format = RecordFormat::from_u8(record_format.load(Ordering::Relaxed));
                let template = current_template(filename_template);
                recorder.push(
                    recording.load(Ordering::Relaxed) && schedule_allows(schedule),
                    &source.name,
                    format,
                    &template,
                    &frame,
                    overlay_ts.load(Ordering::Relaxed),
                    split_minutes.load(Ordering::Relaxed),
                    split_mb.load(Ordering::Relaxed),
                );
                tx_frames.send_replace(Some(frame));
                seq += 1;
            }
        }
    };

    // Stop ffmpeg, then collect what it wrote to stderr.
    drop(rx_chunk);
    let _ = child.kill();
    let _ = child.wait();
    let _ = reader.join();
    let stderr_text = stderr_thread
        .and_then(|h| h.join().ok())
        .unwrap_or_default();

    outcome.map_err(|msg| {
        if msg.starts_with("stream stalled") {
            return msg;
        }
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
// Recording (one video file per recording, encoded by ffmpeg)
// ---------------------------------------------------------------------------

struct Recorder {
    child: Option<Child>,
    failed: bool,
    path: Option<PathBuf>,
    started: Option<Instant>,
}

impl Recorder {
    fn new() -> Self {
        Self {
            child: None,
            failed: false,
            path: None,
            started: None,
        }
    }

    /// True when the open file reached the split time or size limit.
    fn split_due(&self, split_minutes: u32, split_mb: u32) -> bool {
        if split_minutes > 0 {
            if let Some(t) = self.started {
                if t.elapsed() >= Duration::from_secs(split_minutes as u64 * 60) {
                    return true;
                }
            }
        }
        if split_mb > 0 {
            if let Some(p) = &self.path {
                if std::fs::metadata(p)
                    .map(|m| m.len() >= split_mb as u64 * 1024 * 1024)
                    .unwrap_or(false)
                {
                    return true;
                }
            }
        }
        false
    }

    /// Send frames to ffmpeg and write `./recordings/<camera>_<timestamp>.<ext>`.
    /// The file starts when recording is switched on and is closed when it is
    /// switched off, or when the split limit is reached.
    #[allow(clippy::too_many_arguments)]
    fn push(
        &mut self,
        active: bool,
        camera_name: &str,
        format: RecordFormat,
        template: &str,
        frame: &Frame,
        overlay: bool,
        split_minutes: u32,
        split_mb: u32,
    ) {
        if !active {
            self.finish();
            self.failed = false;
            return;
        }
        if self.child.is_some() && self.split_due(split_minutes, split_mb) {
            self.finish();
        }
        if self.child.is_none() {
            if self.failed {
                return;
            }
            if let Err(e) = self.start(camera_name, format, template) {
                eprintln!("recording could not start: {e}");
                self.failed = true;
                return;
            }
        }
        let wrote = if overlay {
            let stamp = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
            let mut marked = frame.rgb.clone();
            draw_timestamp(&mut marked, frame.width, frame.height, &stamp);
            match self.child.as_mut().and_then(|c| c.stdin.as_mut()) {
                Some(stdin) => stdin.write_all(&marked).is_ok(),
                None => false,
            }
        } else {
            match self.child.as_mut().and_then(|c| c.stdin.as_mut()) {
                Some(stdin) => stdin.write_all(&frame.rgb).is_ok(),
                None => false,
            }
        };
        if !wrote {
            // ffmpeg stopped (for example the disk is full). Close the file
            // and wait until recording is toggled off and on again.
            self.finish();
            self.failed = true;
        }
    }

    fn start(&mut self, camera_name: &str, format: RecordFormat, template: &str) -> Result<(), String> {
        let dir = paths::recordings_dir();
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        cleanup_old_recordings(&dir);
        let now = Local::now();
        let clean_camera = sanitize_name(camera_name);
        let date = now.format("%Y%m%d").to_string();
        let time = now.format("%H%M%S_%3f").to_string();
        let datetime = now.format("%Y%m%d_%H%M%S_%3f").to_string();
        let base = template
            .replace("{camera}", &clean_camera)
            .replace("{date}", &date)
            .replace("{time}", &time)
            .replace("{datetime}", &datetime);
        let stem = sanitize_name(&base);
        let path = dir.join(format!("{stem}.{}", format.ext()));

        let mut cmd = ffmpeg_command();
        cmd.arg("-hide_banner")
            .arg("-loglevel")
            .arg("error")
            .arg("-y")
            .arg("-f")
            .arg("rawvideo")
            .arg("-pix_fmt")
            .arg("rgb24")
            .arg("-s")
            .arg(format!("{}x{}", FRAME_W, FRAME_H))
            .arg("-r")
            .arg(TARGET_FPS.to_string())
            .arg("-i")
            .arg("pipe:0")
            .arg("-an")
            .arg("-c:v")
            .arg("libx264")
            .arg("-preset")
            .arg("ultrafast")
            .arg("-pix_fmt")
            .arg("yuv420p")
            .arg("-r")
            .arg(TARGET_FPS.to_string());
        if format == RecordFormat::Mp4 {
            // Put the MP4 index at the start of the finished file.
            cmd.arg("-movflags").arg("+faststart");
        }
        cmd.arg(&path)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null());

        let child = cmd.spawn().map_err(|e| {
            format!("ffmpeg not found (missing ffmpeg.exe next to RustWatch.exe or on PATH: {e})")
        })?;
        self.child = Some(child);
        self.path = Some(path);
        self.started = Some(Instant::now());
        Ok(())
    }

    /// Stop recording because the camera was stopped by the user.
    fn stop(&mut self) {
        self.finish();
        self.failed = false;
    }

    /// Close the input pipe so ffmpeg writes the file index and exits.
    fn finish(&mut self) {
        if let Some(mut child) = self.child.take() {
            drop(child.stdin.take());
            let _ = child.wait();
        }
        self.path = None;
        self.started = None;
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.finish();
    }
}

/// Delete the oldest recordings when free disk space is low.
fn cleanup_old_recordings(dir: &Path) {
    const MIN_FREE: u64 = 1024 * 1024 * 1024;
    const TARGET_FREE: u64 = 1536 * 1024 * 1024;
    let is_low = fs2::available_space(dir).map(|free| free < MIN_FREE).unwrap_or(false);
    if !is_low {
        return;
    }
    let mut files: Vec<(std::time::SystemTime, PathBuf)> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.is_file())
                .filter_map(|p| {
                    let modified = std::fs::metadata(&p).and_then(|m| m.modified()).ok()?;
                    Some((modified, p))
                })
                .collect()
        })
        .unwrap_or_default();
    files.sort_by_key(|(t, _)| *t);
    for (_, path) in files {
        if fs2::available_space(dir).map(|f| f >= TARGET_FREE).unwrap_or(true) {
            break;
        }
        let _ = std::fs::remove_file(path);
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

/// Check that a camera source can be opened. Runs on a background thread.
pub fn start_connection_test(
    kind: CameraKind,
    source: String,
) -> mpsc::Receiver<Result<String, String>> {
    let (tx, rx) = mpsc::channel();
    let _ = thread::Builder::new()
        .name("rustwatch-test".into())
        .spawn(move || {
            let result = test_source(kind, &source);
            let _ = tx.send(result);
        });
    rx
}

fn test_source(kind: CameraKind, source: &str) -> Result<String, String> {
    match kind {
        CameraKind::TestPattern => Ok("Built-in test pattern is ready.".to_string()),
        CameraKind::VideoFile => {
            if Path::new(source).is_file() {
                Ok("Video file found.".to_string())
            } else {
                Err("Video file not found. Check the path.".to_string())
            }
        }
        CameraKind::Rtsp => {
            let mut cmd = ffmpeg_command();
            cmd.arg("-hide_banner")
                .arg("-loglevel")
                .arg("error")
                .arg("-rtsp_transport")
                .arg("tcp")
                .arg("-timeout")
                .arg("8000000")
                .arg("-i")
                .arg(source)
                .arg("-frames:v")
                .arg("1")
                .arg("-f")
                .arg("null")
                .arg("-")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            let mut child = cmd.spawn().map_err(|e| {
                format!("ffmpeg not found (missing ffmpeg.exe next to RustWatch.exe or on PATH: {e})")
            })?;
            let started = Instant::now();
            loop {
                match child.try_wait() {
                    Ok(Some(status)) => {
                        if status.success() {
                            return Ok("Connected and received a video frame.".to_string());
                        }
                        let code = status.code().unwrap_or(-1);
                        return Err(format!(
                            "Could not connect (ffmpeg exit code {code}). Check the URL and network."
                        ));
                    }
                    Ok(None) => {
                        if started.elapsed() > Duration::from_secs(10) {
                            let _ = child.kill();
                            let _ = child.wait();
                            return Err("Connection timed out after 10 seconds.".to_string());
                        }
                        thread::sleep(Duration::from_millis(100));
                    }
                    Err(e) => return Err(format!("Connection test failed: {e}")),
                }
            }
        }
    }
}

/// Cut a short clip from a recording file. Runs on a background thread.
pub fn start_clip_export(
    src: PathBuf,
    start_secs: f64,
    duration_secs: f64,
) -> mpsc::Receiver<Result<PathBuf, String>> {
    let (tx, rx) = mpsc::channel();
    let _ = thread::Builder::new()
        .name("rustwatch-clip".into())
        .spawn(move || {
            let _ = tx.send(export_clip(&src, start_secs, duration_secs));
        });
    rx
}

fn export_clip(src: &Path, start_secs: f64, duration_secs: f64) -> Result<PathBuf, String> {
    if !src.is_file() {
        return Err("Recording file not found.".to_string());
    }
    let dir = paths::recordings_dir().join("clips");
    std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create clips dir: {e}"))?;
    let stem = src.file_stem().and_then(|s| s.to_str()).unwrap_or("recording");
    let name = sanitize_name(&format!(
        "{stem}_clip_{}s_{}s",
        start_secs.round() as u64,
        duration_secs.round() as u64
    ));
    let out = dir.join(format!("{name}.mp4"));
    let run = |reencode: bool| -> Result<std::process::Output, String> {
        let mut cmd = ffmpeg_command();
        cmd.arg("-hide_banner")
            .arg("-loglevel")
            .arg("error")
            .arg("-y")
            .arg("-ss")
            .arg(format!("{start_secs:.3}"))
            .arg("-t")
            .arg(format!("{duration_secs:.3}"))
            .arg("-i")
            .arg(src);
        if reencode {
            cmd.arg("-c:v")
                .arg("libx264")
                .arg("-preset")
                .arg("ultrafast")
                .arg("-pix_fmt")
                .arg("yuv420p");
        } else {
            cmd.arg("-c").arg("copy");
        }
        cmd.arg("-an")
            .arg("-movflags")
            .arg("+faststart")
            .arg(&out)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        cmd.output().map_err(|e| {
            format!("ffmpeg not found (missing ffmpeg.exe next to RustWatch.exe or on PATH: {e})")
        })
    };
    let mut output = run(false)?;
    if !output.status.success() {
        // Some formats cannot be copied into MP4: encode the clip again.
        output = run(true)?;
    }
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr);
        let line = err
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .last()
            .unwrap_or("ffmpeg failed");
        let _ = std::fs::remove_file(&out);
        return Err(line.chars().take(160).collect());
    }
    Ok(out)
}

/// Save the frame as a timestamped PNG in the `snapshots/` folder of the data directory.
pub fn save_snapshot(camera_name: &str, frame: &Frame, overlay: bool) -> Result<PathBuf, String> {
    let dir = paths::snapshots_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create snapshots dir: {e}"))?;
    let now = Local::now();
    let stamp = now.format("%Y%m%d_%H%M%S_%3f");
    let path = dir.join(format!("{}_{}.png", sanitize_name(camera_name), stamp));
    if overlay {
        let mut rgb = frame.rgb.clone();
        draw_timestamp(
            &mut rgb,
            frame.width,
            frame.height,
            &now.format("%Y-%m-%d %H:%M:%S").to_string(),
        );
        image::save_buffer(
            &path,
            &rgb,
            frame.width as u32,
            frame.height as u32,
            image::ExtendedColorType::Rgb8,
        )
        .map_err(|e| e.to_string())?;
    } else {
        save_rgb_png(&path, frame)?;
    }
    Ok(path)
}

/// Draw text such as `2026-12-24 13:45:00` on a raw RGB image (top left).
/// Uses a small built-in 5x7 pixel font: digits, `-`, `:`, `.` and space.
pub fn draw_timestamp(rgb: &mut [u8], w: usize, h: usize, text: &str) {
    fn glyph(c: char) -> [u8; 7] {
        match c {
            '0' => [0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110],
            '1' => [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
            '2' => [0b01110, 0b10001, 0b00001, 0b00010, 0b00100, 0b01000, 0b11111],
            '3' => [0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110],
            '4' => [0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010],
            '5' => [0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110],
            '6' => [0b00110, 0b01000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110],
            '7' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000],
            '8' => [0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110],
            '9' => [0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100],
            '-' => [0, 0, 0, 0b11111, 0, 0, 0],
            ':' => [0, 0b00100, 0b00100, 0, 0b00100, 0b00100, 0],
            '.' => [0, 0, 0, 0, 0, 0b00110, 0b00110],
            _ => [0; 7],
        }
    }
    let scale = 2usize;
    let step_x = 6 * scale;
    let ox = 8usize;
    let oy = 8usize;
    let paint = |rgb: &mut [u8], dx: usize, dy: usize, color: [u8; 3]| {
        for (i, ch) in text.chars().enumerate() {
            let rows = glyph(ch);
            for (row, bits) in rows.iter().enumerate() {
                for col in 0..5usize {
                    if bits & (1 << (4 - col)) == 0 {
                        continue;
                    }
                    for sy in 0..scale {
                        for sx in 0..scale {
                            let x = ox + dx + i * step_x + col * scale + sx;
                            let y = oy + dy + row * scale + sy;
                            if x < w && y < h {
                                let idx = (y * w + x) * 3;
                                if idx + 2 < rgb.len() {
                                    rgb[idx] = color[0];
                                    rgb[idx + 1] = color[1];
                                    rgb[idx + 2] = color[2];
                                }
                            }
                        }
                    }
                }
            }
        }
    };
    paint(rgb, 2, 2, [0, 0, 0]);
    paint(rgb, 0, 0, [255, 255, 255]);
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

/// Mean absolute grayscale difference inside a rectangle given as fractions
/// `[left, top, right, bottom]` of the image (0.0 to 1.0).
pub fn motion_score_zone(
    prev_gray: &[u8],
    cur_gray: &[u8],
    gw: usize,
    gh: usize,
    zone: [f32; 4],
) -> f32 {
    if prev_gray.len() != cur_gray.len() || cur_gray.is_empty() || gw == 0 || gh == 0 {
        return 0.0;
    }
    if gw * gh > cur_gray.len() {
        return motion_score(prev_gray, cur_gray);
    }
    let l = zone[0].clamp(0.0, 1.0);
    let t = zone[1].clamp(0.0, 1.0);
    let r = zone[2].clamp(0.0, 1.0);
    let b = zone[3].clamp(0.0, 1.0);
    let x0 = ((l * gw as f32).floor() as usize).min(gw - 1);
    let y0 = ((t * gh as f32).floor() as usize).min(gh - 1);
    let x1 = ((r * gw as f32).ceil() as usize).clamp(x0 + 1, gw);
    let y1 = ((b * gh as f32).ceil() as usize).clamp(y0 + 1, gh);
    let mut sum: u64 = 0;
    let mut count: usize = 0;
    for y in y0..y1 {
        for x in x0..x1 {
            let i = y * gw + x;
            if i < cur_gray.len() && i < prev_gray.len() {
                sum += (prev_gray[i] as i32 - cur_gray[i] as i32).unsigned_abs() as u64;
                count += 1;
            }
        }
    }
    if count == 0 {
        0.0
    } else {
        sum as f32 / count as f32
    }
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
