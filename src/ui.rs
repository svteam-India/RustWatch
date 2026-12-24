//! egui dashboard: first-time setup, login, camera grid, and controls.

use std::io::{Read, Write};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, FontId, Layout, RichText, Sense, Stroke,
    TextureHandle, TextureOptions, Vec2,
};

use crate::auth;
use crate::camera::{
    self, CameraKind, CameraSource, CameraStream, RecordFormat, Schedule, StreamStatus,
};
use crate::db::{Database, Role, User};
use crate::discovery;
use crate::integrity::{self, FileCheck, IntegrityReport};
use crate::paths;

const ACCENT: Color32 = Color32::from_rgb(76, 175, 255);
const CARD_BG: Color32 = Color32::from_rgb(26, 29, 36);
const CARD_BORDER: Color32 = Color32::from_rgb(58, 63, 75);
const MOTION_RED: Color32 = Color32::from_rgb(239, 68, 68);
const OK_GREEN: Color32 = Color32::from_rgb(74, 222, 128);
const WARN_AMBER: Color32 = Color32::from_rgb(251, 191, 36);

#[derive(Clone, Copy, PartialEq, Eq)]
enum GridLayout {
    One,
    Two,
    Three,
}

impl GridLayout {
    fn cols(self) -> usize {
        match self {
            GridLayout::One => 1,
            GridLayout::Two => 2,
            GridLayout::Three => 3,
        }
    }

    fn label(self) -> &'static str {
        match self {
            GridLayout::One => "1x1",
            GridLayout::Two => "2x2",
            GridLayout::Three => "3x3",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Screen {
    Setup,
    Login,
    Dashboard,
}

/// Main pages shown from the left navigation sidebar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Page {
    Cameras,
    Recordings,
    Snapshots,
    Health,
    Users,
    Audit,
    Settings,
}

impl Page {
    fn title(self) -> &'static str {
        match self {
            Page::Cameras => "Cameras",
            Page::Recordings => "Recordings",
            Page::Snapshots => "Snapshots",
            Page::Health => "Health",
            Page::Users => "Users",
            Page::Audit => "Audit",
            Page::Settings => "Settings",
        }
    }
}

#[derive(Clone, Copy)]
enum WinGlyph {
    Minimize,
    Maximize,
    Close,
}

struct Session {
    user: User,
    last_activity: Instant,
}

/// Optional services that receive a message when motion is seen.
#[derive(Clone, Default)]
struct AlertConfig {
    discord: String,
    tg_token: String,
    tg_chat: String,
    smtp_url: String,
    smtp_user: String,
    smtp_pass: String,
    email_to: String,
}

impl AlertConfig {
    fn any(&self) -> bool {
        !self.discord.trim().is_empty()
            || (!self.tg_token.trim().is_empty() && !self.tg_chat.trim().is_empty())
            || (!self.smtp_url.trim().is_empty() && !self.email_to.trim().is_empty())
    }
}

/// One camera tile: stream handle, GPU texture, FPS counter, motion state.
struct CameraView {
    stream: CameraStream,
    texture: Option<TextureHandle>,
    last_seq: Option<u64>,
    fps_frames: u32,
    fps_window: Instant,
    fps: f32,
    motion_enabled: bool,
    auto_record: bool,
    auto_recording: bool,
    snapshot_on_motion: bool,
    timestamp_overlay: bool,
    start_on_launch: bool,
    threshold: f32,
    zone: [f32; 4],
    show_zone: bool,
    ptz_url: String,
    group: String,
    show_ptz: bool,
    schedule: Schedule,
    show_schedule: bool,
    prev_gray: Option<Vec<u8>>,
    diff: f32,
    last_motion: Option<Instant>,
    last_alert: Option<Instant>,
    started_at: Instant,
    prev_status: StreamStatus,
    history_status: StreamStatus,
    reconnects: u32,
    last_error: Option<String>,
}

impl CameraView {
    fn new(stream: CameraStream) -> Self {
        let prev_status = stream.status();
        Self {
            stream,
            texture: None,
            last_seq: None,
            fps_frames: 0,
            fps_window: Instant::now(),
            fps: 0.0,
            motion_enabled: false,
            auto_record: false,
            auto_recording: false,
            snapshot_on_motion: false,
            timestamp_overlay: false,
            start_on_launch: true,
            threshold: 2.0,
            zone: [0.0, 0.0, 1.0, 1.0],
            show_zone: false,
            ptz_url: String::new(),
            group: "Ungrouped".to_string(),
            show_ptz: false,
            schedule: Schedule::default(),
            show_schedule: false,
            prev_gray: None,
            diff: 0.0,
            last_motion: None,
            last_alert: None,
            started_at: Instant::now(),
            prev_status: prev_status.clone(),
            history_status: prev_status,
            reconnects: 0,
            last_error: None,
        }
    }

    fn observe_status(&mut self, status: &StreamStatus) {
        let was_up = matches!(self.prev_status, StreamStatus::Connected);
        let now_down = matches!(
            status,
            StreamStatus::Connecting | StreamStatus::Reconnecting(_) | StreamStatus::Error(_)
        ) && !matches!(status, StreamStatus::Stopped);
        if was_up && now_down {
            self.reconnects += 1;
        }
        if !status.detail().is_empty() {
            self.last_error = Some(status.detail().to_string());
        }
        self.prev_status = status.clone();
    }

    fn motion_active(&self) -> bool {
        self.motion_enabled
            && self
                .last_motion
                .map(|t| t.elapsed().as_secs_f32() < 1.0)
                .unwrap_or(false)
    }
}

pub struct RustWatchApp {
    db: Database,
    rt: Option<tokio::runtime::Runtime>,
    screen: Screen,
    session: Option<Session>,
    layout: GridLayout,
    cameras: Vec<CameraView>,
    notice: Option<(String, Instant)>,
    logo_texture: Option<TextureHandle>,
    dark_theme: bool,
    filename_template: String,
    split_minutes: u32,
    split_mb: u32,
    alerts: AlertConfig,
    web_enabled: bool,
    web_port: u16,
    web_view: Option<crate::webview::WebView>,
    web_error: Option<String>,
    web_last_update: Instant,

    // Setup / login form
    form_user: String,
    form_pass: String,
    form_pass2: String,
    form_error: Option<String>,
    info_msg: Option<String>,

    // Add / edit camera dialog
    show_add: bool,
    editing_camera: Option<i64>,
    // Camera id that waits for the Delete confirmation
    confirm_delete: Option<i64>,

    // Recording file type + format help window
    record_format: RecordFormat,
    show_format_help: bool,
    add_name: String,
    add_group: String,
    add_kind: CameraKind,
    add_source: String,
    add_ptz_url: String,
    add_error: Option<String>,
    test_rx: Option<Receiver<Result<String, String>>>,
    test_result: Option<Result<String, String>>,
    discover_rx: Option<Receiver<Vec<String>>>,
    discovered: Vec<String>,

    // Ask the window manager once, after start-up, to fill the screen.
    maximize_pending: bool,

    // Current page in the sidebar + window maximized state
    page: Page,
    maximized: bool,
    group_filter: String,
    recording_files: Vec<std::path::PathBuf>,
    recordings_error: Option<String>,
    timeline_selected: Option<std::path::PathBuf>,
    clip_start: f64,
    clip_duration: f64,
    clip_rx: Option<Receiver<Result<std::path::PathBuf, String>>>,
    clip_running: bool,
    gallery_files: Vec<std::path::PathBuf>,
    gallery_selected: Option<std::path::PathBuf>,
    gallery_texture: Option<TextureHandle>,
    gallery_error: Option<String>,
    new_user_name: String,
    new_user_pass: String,
    new_user_role: Role,
    new_user_error: Option<String>,

    // Update check in the background
    update_rx: Option<Receiver<Option<String>>>,
    update_msg: Option<String>,

    // SHA-256 tamper check of the program files
    integrity_rx: Option<Receiver<IntegrityReport>>,
    integrity_report: Option<IntegrityReport>,
    // Time when the OK button on the warning window becomes enabled
    integrity_ok_at: Option<Instant>,
    integrity_dismissed: bool,
}

impl RustWatchApp {
    pub fn new(cc: &eframe::CreationContext<'_>, rt: tokio::runtime::Runtime) -> Self {
        let db = Database::open(paths::db_path()).expect("could not open rustwatch.db");
        let dark_theme = db
            .setting("theme")
            .ok()
            .flatten()
            .map(|v| v != "light")
            .unwrap_or(true);
        let filename_template = db
            .setting("filename_template")
            .ok()
            .flatten()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "{camera}_{datetime}".to_string());
        let split_minutes = db
            .setting("split_minutes")
            .ok()
            .flatten()
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        let split_mb = db
            .setting("split_mb")
            .ok()
            .flatten()
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        let setting_str = |key: &str| -> String {
            db.setting(key).ok().flatten().unwrap_or_default()
        };
        let alerts = AlertConfig {
            discord: setting_str("alert_discord"),
            tg_token: setting_str("alert_tg_token"),
            tg_chat: setting_str("alert_tg_chat"),
            smtp_url: setting_str("alert_smtp_url"),
            smtp_user: setting_str("alert_smtp_user"),
            smtp_pass: setting_str("alert_smtp_pass"),
            email_to: setting_str("alert_email_to"),
        };
        let web_enabled = db
            .setting("web_enabled")
            .ok()
            .flatten()
            .map(|v| v == "1")
            .unwrap_or(false);
        let web_port = db
            .setting("web_port")
            .ok()
            .flatten()
            .and_then(|s| s.parse::<u16>().ok())
            .filter(|p| *p >= 1024)
            .unwrap_or(8088);
        cc.egui_ctx
            .set_visuals(if dark_theme { egui::Visuals::dark() } else { egui::Visuals::light() });
        let screen = match db.user_count() {
            Ok(0) => Screen::Setup,
            _ => Screen::Login,
        };

        // Hash the program files in the background; check the result in update().
        let integrity_rx = Some(integrity::start_check(paths::program_dir()));
        let update_rx = Some(start_update_check());

        // Load the logo texture for the UI screens.
        let logo_bytes = include_bytes!("../assets/RustWatch.png");
        let logo_image = image::load_from_memory(logo_bytes)
            .expect("could not decode logo")
            .to_rgba8();
        let (logo_w, logo_h) = logo_image.dimensions();
        let logo_color = egui::ColorImage::from_rgba_unmultiplied(
            [logo_w as usize, logo_h as usize],
            logo_image.as_raw(),
        );
        let logo_texture = Some(cc.egui_ctx.load_texture(
            "rustwatch_logo",
            logo_color,
            TextureOptions::LINEAR,
        ));

        let mut app = Self {
            db,
            rt: Some(rt),
            screen,
            session: None,
            layout: GridLayout::Two,
            cameras: Vec::new(),
            notice: None,
            form_user: String::new(),
            form_pass: String::new(),
            form_pass2: String::new(),
            form_error: None,
            info_msg: None,
            show_add: false,
            editing_camera: None,
            confirm_delete: None,
            record_format: RecordFormat::Mkv,
            show_format_help: false,
            add_name: String::new(),
            add_group: String::new(),
            add_kind: CameraKind::TestPattern,
            add_source: String::new(),
            add_ptz_url: String::new(),
            add_error: None,
            test_rx: None,
            test_result: None,
            discover_rx: None,
            discovered: Vec::new(),
            maximize_pending: true,
            logo_texture,
            dark_theme,
            filename_template,
            split_minutes,
            split_mb,
            alerts,
            web_enabled,
            web_port,
            web_view: None,
            web_error: None,
            web_last_update: Instant::now(),
            page: Page::Cameras,
            maximized: true,
            group_filter: "All".to_string(),
            recording_files: Vec::new(),
            recordings_error: None,
            timeline_selected: None,
            clip_start: 0.0,
            clip_duration: 10.0,
            clip_rx: None,
            clip_running: false,
            gallery_files: Vec::new(),
            gallery_selected: None,
            gallery_texture: None,
            gallery_error: None,
            new_user_name: String::new(),
            new_user_pass: String::new(),
            new_user_role: Role::Viewer,
            new_user_error: None,
            update_rx,
            update_msg: None,
            integrity_rx,
            integrity_report: None,
            integrity_ok_at: None,
            integrity_dismissed: false,
        };
        app.apply_web_view();
        app
    }

    fn apply_web_view(&mut self) {
        self.web_view = None;
        self.web_error = None;
        if !self.web_enabled {
            return;
        }
        match crate::webview::WebView::start(self.web_port) {
            Ok(view) => {
                self.web_view = Some(view);
                self.set_notice(format!("Web view is on, port {}.", self.web_port));
            }
            Err(e) => {
                self.web_error = Some(e);
                self.web_enabled = false;
                let _ = self.db.set_setting("web_enabled", "0");
            }
        }
    }

    fn rt_handle(&self) -> &tokio::runtime::Handle {
        self.rt
            .as_ref()
            .expect("Tokio runtime is available")
            .handle()
    }

    fn set_notice(&mut self, msg: impl Into<String>) {
        self.notice = Some((msg.into(), Instant::now()));
    }

    // -----------------------------------------------------------------------
    // SHA-256 tamper check
    // -----------------------------------------------------------------------

    fn poll_update(&mut self, ctx: &egui::Context) {
        let Some(rx) = self.update_rx.take() else {
            return;
        };
        match rx.try_recv() {
            Ok(Some(msg)) => self.update_msg = Some(msg),
            Ok(None) => {}
            Err(TryRecvError::Empty) => {
                self.update_rx = Some(rx);
                ctx.request_repaint_after(Duration::from_millis(500));
            }
            Err(TryRecvError::Disconnected) => {}
        }
    }

    fn poll_integrity(&mut self, ctx: &egui::Context) {
        let Some(rx) = self.integrity_rx.take() else {
            return;
        };
        match rx.try_recv() {
            Ok(report) => {
                if report.is_tampered() {
                    self.integrity_ok_at =
                        Some(Instant::now() + Duration::from_secs(integrity::WARN_WAIT_SECS));
                }
                self.integrity_report = Some(report);
            }
            Err(TryRecvError::Empty) => {
                self.integrity_rx = Some(rx);
                ctx.request_repaint_after(Duration::from_millis(100));
            }
            Err(TryRecvError::Disconnected) => {}
        }
    }

    /// Warning window when a program file does not match its SHA-256 hash.
    /// OK stays disabled for 10 seconds. EXIT closes the app.
    fn integrity_popup(&mut self, ctx: &egui::Context) {
        if self.integrity_dismissed {
            return;
        }
        let checks: Vec<FileCheck> = match &self.integrity_report {
            Some(IntegrityReport::Tampered(checks)) => checks.clone(),
            _ => return,
        };
        let wait_left = self
            .integrity_ok_at
            .map(|t| t.saturating_duration_since(Instant::now()))
            .unwrap_or(Duration::ZERO);
        let can_ok = wait_left.is_zero();
        let mut ok = false;
        let mut exit = false;

        egui::Modal::new(egui::Id::new("integrity_warning")).show(ctx, |ui| {
            ui.set_width(560.0);
            ui.label(
                RichText::new("File tampering detected")
                    .strong()
                    .size(20.0)
                    .color(MOTION_RED),
            );
            ui.add_space(6.0);
            ui.label(
                "RustWatch hashed its program files with SHA-256 and compared the result with SHA256SUMS.txt. A listed file was changed or is missing.",
            );
            ui.add_space(8.0);
            for c in &checks {
                if c.ok() {
                    ui.label(RichText::new(format!("{}: OK", c.name)).strong().color(OK_GREEN));
                } else {
                    ui.label(
                        RichText::new(format!("{}: CHANGED OR MISSING", c.name))
                            .strong()
                            .color(MOTION_RED),
                    );
                    ui.label(RichText::new(format!("expected: {}", c.expected)).monospace().small());
                    ui.label(
                        RichText::new(format!(
                            "actual:   {}",
                            c.actual.as_deref().unwrap_or("file missing or unreadable")
                        ))
                        .monospace()
                        .small(),
                    );
                }
            }
            ui.add_space(10.0);
            ui.label(
                RichText::new("If you did not change these files, close the app and download it again from the official release page. Click EXIT to close the app now. OK is enabled 10 seconds after this window opens.")
                    .small()
                    .color(Color32::from_gray(175)),
            );
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                let ok_text = if can_ok {
                    "OK".to_string()
                } else {
                    format!("OK ({} s)", wait_left.as_secs_f64().ceil() as u64)
                };
                if ui
                    .add_enabled(
                        can_ok,
                        egui::Button::new(ok_text).min_size(Vec2::new(90.0, 28.0)),
                    )
                    .clicked()
                {
                    ok = true;
                }
                let exit_btn = egui::Button::new(
                    RichText::new("EXIT").color(Color32::WHITE).strong(),
                )
                .fill(Color32::from_rgb(170, 48, 48))
                .min_size(Vec2::new(90.0, 28.0));
                if ui.add(exit_btn).clicked() {
                    exit = true;
                }
            });
        });

        if !can_ok {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        if ok {
            self.integrity_dismissed = true;
        }
        if exit {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    // -----------------------------------------------------------------------
    // Session handling
    // -----------------------------------------------------------------------

    fn enter_dashboard(&mut self, user: User) {
        self.session = Some(Session {
            user,
            last_activity: Instant::now(),
        });
        self.cameras.clear();
        self.form_user.clear();
        self.form_pass.clear();
        self.form_pass2.clear();
        self.form_error = None;
        self.info_msg = None;
        self.show_add = false;
        self.editing_camera = None;
        self.confirm_delete = None;
        self.show_format_help = false;
        self.page = Page::Cameras;
        self.new_user_name.clear();
        self.new_user_pass.clear();
        self.new_user_error = None;

        match self.db.cameras() {
            Ok(list) => {
                for rec in list {
                    let stream = CameraStream::spawn(
                        CameraSource {
                            id: rec.id,
                            name: rec.name,
                            kind: rec.kind,
                            source: rec.source,
                        },
                        self.rt_handle(),
                    );
                    stream.set_record_format(self.record_format);
                    stream.set_filename_template(&self.filename_template);
                    stream.set_split(self.split_minutes, self.split_mb);
                    let start_on = self
                        .db
                        .setting(&format!("start_on_launch_{}", rec.id))
                        .ok()
                        .flatten()
                        .map(|v| v != "0")
                        .unwrap_or(true);
                    stream.set_enabled(start_on);
                    let mut view = CameraView::new(stream);
                    view.start_on_launch = start_on;
                    view.ptz_url = rec.ptz_url;
                    view.auto_record = self
                        .db
                        .setting(&format!("auto_record_{}", rec.id))
                        .ok()
                        .flatten()
                        .map(|v| v == "1")
                        .unwrap_or(false);
                    view.timestamp_overlay = self
                        .db
                        .setting(&format!("timestamp_overlay_{}", rec.id))
                        .ok()
                        .flatten()
                        .map(|v| v == "1")
                        .unwrap_or(false);
                    view.snapshot_on_motion = self
                        .db
                        .setting(&format!("snapshot_on_motion_{}", rec.id))
                        .ok()
                        .flatten()
                        .map(|v| v == "1")
                        .unwrap_or(false);
                    view.stream.set_timestamp_overlay(view.timestamp_overlay);
                    view.group = self
                        .db
                        .setting(&format!("group_{}", rec.id))
                        .ok()
                        .flatten()
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or_else(|| "Ungrouped".to_string());
                    view.schedule = self
                        .db
                        .setting(&format!("schedule_{}", rec.id))
                        .ok()
                        .flatten()
                        .and_then(|s| Schedule::decode(&s))
                        .unwrap_or_default();
                    view.stream.set_schedule(view.schedule);
                    self.cameras.push(view);
                }
            }
            Err(e) => self.set_notice(format!("Could not load cameras: {e}")),
        }
        self.screen = Screen::Dashboard;
    }

    fn lock_session(&mut self, msg: Option<String>) {
        if let Some(s) = &self.session {
            let _ = self.db.log_action(&s.user.username, "lock", "Session locked");
        }
        // Dropping the views stops all camera workers.
        self.cameras.clear();
        self.session = None;
        self.screen = Screen::Login;
        self.form_user.clear();
        self.form_pass.clear();
        self.form_pass2.clear();
        self.form_error = None;
        self.info_msg = msg;
        self.show_add = false;
        self.editing_camera = None;
        self.confirm_delete = None;
        self.show_format_help = false;
        self.page = Page::Cameras;
        self.new_user_name.clear();
        self.new_user_pass.clear();
        self.new_user_error = None;
    }

    fn apply_theme(&mut self, dark: bool, ctx: &egui::Context) {
        self.dark_theme = dark;
        ctx.set_visuals(if dark { egui::Visuals::dark() } else { egui::Visuals::light() });
        let _ = self
            .db
            .set_setting("theme", if dark { "dark" } else { "light" });
    }

    fn check_auto_lock(&mut self, ctx: &egui::Context) {
        let had_event = ctx.input(|i| !i.events.is_empty());
        let expired = match &mut self.session {
            Some(s) => {
                if had_event {
                    s.last_activity = Instant::now();
                }
                s.last_activity.elapsed().as_secs() >= auth::AUTO_LOCK_SECS
            }
            None => false,
        };
        if expired {
            self.lock_session(Some(
                "Session locked after 5 minutes of inactivity.".to_string(),
            ));
        }
    }

    // -----------------------------------------------------------------------
    // First-time setup
    // -----------------------------------------------------------------------

    fn ui_setup(&mut self, ctx: &egui::Context) {
        self.title_bar(ctx, "Setup");
        let mut submit = false;
        // A centered card that is only as tall as its content.
        egui::Area::new(egui::Id::new("setup_card"))
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(CARD_BG)
                    .stroke(Stroke::new(1.0_f32, CARD_BORDER))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(24)
                    .show(ui, |ui| {
                        ui.set_width(360.0);
                        ui.vertical(|ui| {
                            if let Some(tex) = &self.logo_texture {
                            ui.add(egui::Image::new(tex).max_size(Vec2::new(72.0, 72.0)));
                            ui.add_space(6.0);
                        }
                        ui.label(RichText::new("RustWatch").size(28.0).strong());
                            ui.label(
                                RichText::new("First-Time Admin Setup")
                                    .size(16.0)
                                    .color(ACCENT),
                            );
                            ui.add_space(8.0);
                            ui.label("No users exist yet. Create the administrator account.");
                            ui.add_space(10.0);

                            form_field(ui, "Username", &mut self.form_user, false);
                            ui.add_space(6.0);
                            form_field(ui, "Password", &mut self.form_pass, true);
                            ui.add_space(6.0);
                            form_field(ui, "Confirm password", &mut self.form_pass2, true);

                            if let Some(err) = &self.form_error {
                                ui.add_space(8.0);
                                ui.colored_label(MOTION_RED, err);
                            }

                            ui.add_space(14.0);
                            let button =
                                egui::Button::new(RichText::new("Create Admin Account").strong())
                                    .fill(Color32::from_rgb(38, 96, 160));
                            if ui.add_sized([ui.available_width(), 34.0], button).clicked() {
                                submit = true;
                            }
                            if ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                                submit = true;
                            }
                        });
                    });
            });

        if submit {
            self.submit_setup();
        }
    }

    fn submit_setup(&mut self) {
        let username = self.form_user.trim().to_string();
        if let Err(e) = auth::validate_username(&username) {
            self.form_error = Some(e);
            return;
        }
        if let Err(e) = auth::validate_password(&self.form_pass) {
            self.form_error = Some(e);
            return;
        }
        if self.form_pass != self.form_pass2 {
            self.form_error = Some("Passwords do not match.".to_string());
            return;
        }
        let hash = match auth::hash_password(&self.form_pass) {
            Ok(h) => h,
            Err(e) => {
                self.form_error = Some(e);
                return;
            }
        };
        match self.db.create_user(&username, &hash, Role::Admin) {
            Ok(user) => {
                let _ = self.db.log_action(&user.username, "setup", "Created admin account");
                self.set_notice(format!(
                    "Welcome, {}. You are logged in as Admin.",
                    user.username
                ));
                self.enter_dashboard(user);
            }
            Err(e) => self.form_error = Some(format!("Could not create user: {e}")),
        }
    }

    // -----------------------------------------------------------------------
    // Login
    // -----------------------------------------------------------------------

    fn ui_login(&mut self, ctx: &egui::Context) {
        self.title_bar(ctx, "Login");
        let mut submit = false;
        // A centered card that is only as tall as its content.
        egui::Area::new(egui::Id::new("login_card"))
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(CARD_BG)
                    .stroke(Stroke::new(1.0_f32, CARD_BORDER))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(24)
                    .show(ui, |ui| {
                        ui.set_width(360.0);
                        ui.vertical(|ui| {
                            if let Some(tex) = &self.logo_texture {
                            ui.add(egui::Image::new(tex).max_size(Vec2::new(72.0, 72.0)));
                            ui.add_space(6.0);
                        }
                        ui.label(RichText::new("RustWatch").size(28.0).strong());
                            ui.label(
                                RichText::new("Sign in to unlock the dashboard").color(ACCENT),
                            );
                            ui.add_space(8.0);

                            if let Some(msg) = &self.info_msg {
                                ui.colored_label(WARN_AMBER, msg);
                                ui.add_space(6.0);
                            }

                            form_field(ui, "Username", &mut self.form_user, false);
                            ui.add_space(6.0);
                            form_field(ui, "Password", &mut self.form_pass, true);

                            if let Some(err) = &self.form_error {
                                ui.add_space(8.0);
                                ui.colored_label(MOTION_RED, err);
                            }

                            ui.add_space(14.0);
                            let button = egui::Button::new(RichText::new("Unlock").strong())
                                .fill(Color32::from_rgb(38, 96, 160));
                            if ui.add_sized([ui.available_width(), 34.0], button).clicked() {
                                submit = true;
                            }
                            if ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                                submit = true;
                            }
                            ui.add_space(8.0);
                            ui.label(
                                RichText::new(
                                    "Sessions lock automatically after 5 minutes of inactivity.",
                                )
                                .small()
                                .color(Color32::from_gray(140)),
                            );
                        });
                    });
            });

        if submit {
            self.submit_login();
        }
    }

    fn submit_login(&mut self) {
        let username = self.form_user.trim().to_string();
        let password = self.form_pass.clone();
        if username.is_empty() || password.is_empty() {
            self.form_error = Some("Enter your username and password.".to_string());
            return;
        }
        match self.db.find_user(&username) {
            Ok(Some((user, hash))) => {
                if auth::verify_password(&password, &hash) {
                    let _ = self.db.log_action(&user.username, "login", "Signed in");
                    self.set_notice(format!("Signed in as {} ({})", user.username, user.role));
                    self.enter_dashboard(user);
                } else {
                    let _ = self.db.log_action(&username, "login_failed", "Wrong password");
                    self.form_pass.clear();
                    self.form_error = Some("Invalid username or password.".to_string());
                }
            }
            Ok(None) => {
                let _ = self.db.log_action(&username, "login_failed", "Unknown username");
                self.form_pass.clear();
                self.form_error = Some("Invalid username or password.".to_string());
            }
            Err(e) => self.form_error = Some(format!("Database error: {e}")),
        }
    }

    // -----------------------------------------------------------------------
    // Dashboard
    // -----------------------------------------------------------------------

    fn ui_dashboard(&mut self, ctx: &egui::Context) {
        let (role, username) = match &self.session {
            Some(s) => (s.user.role, s.user.username.clone()),
            None => return,
        };

        let mut lock = ctx.input(|i| i.modifiers.ctrl && i.key_pressed(egui::Key::L));
        let mut dismiss_update = false;
        let mut open_release = false;
        let title = self.active_title();
        self.title_bar(ctx, &title);
        self.nav_sidebar(ctx, role, username, &mut lock);

        // Expire old notices.
        if let Some((_, t)) = &self.notice {
            if t.elapsed().as_secs_f32() > 4.0 {
                self.notice = None;
            }
        }
        if let Some((msg, _)) = self.notice.clone() {
            egui::TopBottomPanel::bottom("notice_bar").show(ctx, |ui| {
                ui.add_space(3.0);
                ui.label(RichText::new(msg).color(OK_GREEN));
                ui.add_space(3.0);
            });
        }
        if let Some(msg) = self.update_msg.clone() {
            egui::TopBottomPanel::bottom("update_bar").show(ctx, |ui| {
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new(msg).color(WARN_AMBER).strong());
                    if ui.button("Open Release Page").clicked() {
                        open_release = true;
                    }
                    if ui.button("Dismiss").clicked() {
                        dismiss_update = true;
                    }
                });
                ui.add_space(4.0);
            });
        }
        if open_release {
            let _ = open_with_default(std::path::Path::new(
                "https://github.com/svteam-India/RustWatch/releases/latest",
            ));
        }
        if dismiss_update {
            self.update_msg = None;
        }

        self.track_camera_events();
        if let Some(web) = &self.web_view {
            if self.web_last_update.elapsed().as_millis() >= 250 {
                let cams: Vec<crate::webview::WebCam> = self
                    .cameras
                    .iter()
                    .map(|v| crate::webview::WebCam {
                        id: v.stream.source.id,
                        name: v.stream.source.name.clone(),
                        status: v.stream.status().label().to_string(),
                        frame: v.stream.latest_frame(),
                    })
                    .collect();
                web.update(cams);
                self.web_last_update = Instant::now();
            }
        }

        egui::CentralPanel::default().show(ctx, |ui| {
            match self.page {
                Page::Cameras => self.cameras_page(ui, role),
                Page::Recordings => self.recordings_page(ui),
                Page::Snapshots => self.gallery_page(ui),
                Page::Health => self.health_page(ui),
                Page::Users => self.users_page(ui, role),
                Page::Audit => self.audit_page(ui, role),
                Page::Settings => self.settings_page(ui, role),
            }
        });

        self.add_camera_window(ctx);
        self.delete_confirm_window(ctx, role);
        self.format_help_window(ctx);
        self.motion_zone_window(ctx);
        self.ptz_window(ctx);
        self.schedule_window(ctx);

        // Keep frames, FPS counters, motion and the auto-lock timer moving.
        ctx.request_repaint_after(Duration::from_millis(16));

        if lock {
            self.lock_session(Some("Screen locked.".to_string()));
        } else if self.screen == Screen::Dashboard {
            self.check_auto_lock(ctx);
        }
    }

    // -----------------------------------------------------------------------
    // Title bar, sidebar and pages
    // -----------------------------------------------------------------------

    /// Save connect and disconnect events to the camera status history.
    fn track_camera_events(&mut self) {
        for view in &mut self.cameras {
            let now = view.stream.status();
            let prev = view.history_status.clone();
            let was_up = matches!(prev, StreamStatus::Connected);
            let is_up = matches!(now, StreamStatus::Connected);
            let event = if is_up && !was_up {
                Some("Connected".to_string())
            } else if !is_up && was_up {
                let reason = if now.detail().is_empty() {
                    now.label().to_string()
                } else {
                    format!("{}: {}", now.label(), now.detail())
                };
                Some(format!("Disconnected ({reason})"))
            } else if matches!(now, StreamStatus::Stopped)
                && !matches!(prev, StreamStatus::Stopped)
            {
                Some("Stopped".to_string())
            } else if matches!(prev, StreamStatus::Stopped)
                && matches!(now, StreamStatus::Connecting)
            {
                Some("Started".to_string())
            } else {
                None
            };
            if let Some(event) = event {
                let _ = self.db.log_camera_event(
                    view.stream.source.id,
                    &view.stream.source.name,
                    &event,
                );
            }
            view.history_status = now;
        }
    }

    /// Title text for the top pill: the open popup, or the current page name.
    fn active_title(&self) -> String {
        if self.screen == Screen::Setup {
            return "Setup".to_string();
        }
        if self.screen == Screen::Login {
            return "Login".to_string();
        }
        if self.show_add {
            return if self.editing_camera.is_some() {
                "Edit Camera"
            } else {
                "Add Camera"
            }
            .to_string();
        }
        if self.confirm_delete.is_some() {
            return "Delete Camera".to_string();
        }
        if self.show_format_help {
            return "Recording Format".to_string();
        }
        if let Some(v) = self.cameras.iter().find(|v| v.show_zone) {
            return format!("Motion Zone - {}", v.stream.source.name);
        }
        if let Some(v) = self.cameras.iter().find(|v| v.show_ptz) {
            return format!("PTZ - {}", v.stream.source.name);
        }
        if let Some(v) = self.cameras.iter().find(|v| v.show_schedule) {
            return format!("Schedule - {}", v.stream.source.name);
        }
        self.page.title().to_string()
    }

    /// Custom title bar: logo + current page/popup pill, then the window buttons.
    fn title_bar(&mut self, ctx: &egui::Context, title: &str) {
        let logo = self.logo_texture.clone();
        let dark = self.dark_theme;
        let maxed = self.maximized;
        let bar_bg = if dark {
            Color32::from_rgb(20, 22, 27)
        } else {
            Color32::from_rgb(226, 229, 235)
        };
        let pill_bg = if dark {
            Color32::from_rgb(45, 48, 58)
        } else {
            Color32::from_rgb(204, 209, 219)
        };
        let mut toggle_max = false;
        let mut minimize = false;
        let mut close = false;
        egui::TopBottomPanel::top("title_bar")
            .exact_height(36.0)
            .frame(
                egui::Frame::new()
                    .fill(bar_bg)
                    .inner_margin(egui::Margin::symmetric(10, 4)),
            )
            .show(ctx, |ui| {
                let bar = ui.max_rect();
                let drag_rect = egui::Rect::from_min_max(
                    bar.min,
                    egui::pos2((bar.max.x - 130.0).max(bar.min.x), bar.max.y),
                );
                let drag = ui.interact(
                    drag_rect,
                    egui::Id::new("title_bar_drag"),
                    Sense::click_and_drag(),
                );
                if drag.drag_started() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
                }
                if drag.double_clicked() {
                    toggle_max = true;
                }
                ui.horizontal_centered(|ui| {
                    if let Some(tex) = &logo {
                        ui.add(egui::Image::new(tex).max_size(Vec2::new(24.0, 24.0)));
                    }
                    egui::Frame::new()
                        .fill(pill_bg)
                        .corner_radius(CornerRadius::same(6))
                        .inner_margin(egui::Margin::symmetric(10, 3))
                        .show(ui, |ui| {
                            ui.label(RichText::new(title).strong().size(14.0));
                        });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 2.0;
                        if window_button(ui, WinGlyph::Close, "Close") {
                            close = true;
                        }
                        let max_tip = if maxed { "Restore" } else { "Maximize" };
                        if window_button(ui, WinGlyph::Maximize, max_tip) {
                            toggle_max = true;
                        }
                        if window_button(ui, WinGlyph::Minimize, "Minimize") {
                            minimize = true;
                        }
                    });
                });
            });
        if minimize {
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
        }
        if close {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        if toggle_max {
            self.maximized = !self.maximized;
            ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(self.maximized));
        }
        if !self.maximized {
            window_resize_edges(ctx);
        }
    }

    fn nav_sidebar(&mut self, ctx: &egui::Context, role: Role, username: String, lock: &mut bool) {
        egui::SidePanel::left("nav_sidebar")
            .exact_width(176.0)
            .resizable(false)
            .show(ctx, |ui| {
                ui.add_space(8.0);
                let old_page = self.page;
                nav_item(ui, &mut self.page, Page::Cameras);
                nav_item(ui, &mut self.page, Page::Recordings);
                nav_item(ui, &mut self.page, Page::Snapshots);
                nav_item(ui, &mut self.page, Page::Health);
                if role.can_manage_cameras() {
                    nav_item(ui, &mut self.page, Page::Users);
                    nav_item(ui, &mut self.page, Page::Audit);
                }
                nav_item(ui, &mut self.page, Page::Settings);
                if self.page != old_page {
                    match self.page {
                        Page::Recordings => self.refresh_recordings(),
                        Page::Snapshots => self.refresh_gallery(),
                        _ => {}
                    }
                }
                ui.with_layout(Layout::bottom_up(Align::LEFT), |ui| {
                    ui.add_space(8.0);
                    if ui
                        .add(
                            egui::Button::new("Lock Screen")
                                .min_size(Vec2::new(ui.available_width(), 28.0)),
                        )
                        .on_hover_text("Shortcut: Ctrl+L")
                        .clicked()
                    {
                        *lock = true;
                    }
                    let theme_label = if self.dark_theme { "Light Theme" } else { "Dark Theme" };
                    if ui
                        .add(
                            egui::Button::new(theme_label)
                                .min_size(Vec2::new(ui.available_width(), 28.0)),
                        )
                        .clicked()
                    {
                        self.apply_theme(!self.dark_theme, ctx);
                    }
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(format!("{}  [{}]", username, role))
                            .strong()
                            .color(ACCENT),
                    );
                    ui.separator();
                });
            });
    }

    fn cameras_page(&mut self, ui: &mut egui::Ui, role: Role) {
        let mut layout = self.layout;
        let mut open_add = false;
        let mut snapshot_all = false;
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Layout:").color(Color32::from_gray(170)));
            for l in [GridLayout::One, GridLayout::Two, GridLayout::Three] {
                ui.selectable_value(&mut layout, l, l.label());
            }
            if role.can_operate() {
                ui.separator();
                ui.label(RichText::new("Record:").color(Color32::from_gray(170)));
                ui.selectable_value(&mut self.record_format, RecordFormat::Mkv, "MKV")
                    .on_hover_text(format!(
                        "MKV pros: {} Cons: {}",
                        RecordFormat::Mkv.pros().join(" "),
                        RecordFormat::Mkv.cons().join(" ")
                    ));
                ui.selectable_value(&mut self.record_format, RecordFormat::Mp4, "MP4")
                    .on_hover_text(format!(
                        "MP4 pros: {} Cons: {}",
                        RecordFormat::Mp4.pros().join(" "),
                        RecordFormat::Mp4.cons().join(" ")
                    ));
                if ui
                    .button("?")
                    .on_hover_text("Compare MKV and MP4")
                    .clicked()
                {
                    self.show_format_help = true;
                }
                ui.separator();
                if ui
                    .button("Snapshot All")
                    .on_hover_text("Save one snapshot from every connected camera.")
                    .clicked()
                {
                    snapshot_all = true;
                }
            }
            if role.can_manage_cameras() {
                ui.separator();
                if ui.button("+ Add Camera").clicked() {
                    open_add = true;
                }
            }
        });
        self.layout = layout;
        for view in &mut self.cameras {
            view.stream.set_record_format(self.record_format);
        }
        if open_add {
            self.show_add = true;
            self.editing_camera = None;
            self.add_name.clear();
            self.add_group.clear();
            self.add_source.clear();
            self.add_ptz_url.clear();
            self.add_error = None;
            self.test_result = None;
            self.test_rx = None;
            self.discovered.clear();
            self.discover_rx = None;
        }
        if snapshot_all {
            let actor = self
                .session
                .as_ref()
                .map(|s| s.user.username.clone())
                .unwrap_or_else(|| "system".to_string());
            let list: Vec<(String, bool, Option<std::sync::Arc<camera::Frame>>)> = self
                .cameras
                .iter()
                .map(|v| {
                    (
                        v.stream.source.name.clone(),
                        v.timestamp_overlay,
                        v.stream.latest_frame(),
                    )
                })
                .collect();
            let mut saved = 0usize;
            let mut failed = 0usize;
            for (name, overlay, frame) in list {
                match frame {
                    Some(frame) => match camera::save_snapshot(&name, &frame, overlay) {
                        Ok(_) => {
                            saved += 1;
                            let _ = self.db.log_action(
                                &actor,
                                "snapshot",
                                &format!("Snapshot saved for '{name}' (Snapshot All)"),
                            );
                        }
                        Err(_) => failed += 1,
                    },
                    None => failed += 1,
                }
            }
            if failed == 0 {
                self.set_notice(format!("Saved snapshots from {saved} camera(s)."));
            } else {
                self.set_notice(format!(
                    "Saved snapshots from {saved} camera(s). {failed} camera(s) had no frame."
                ));
            }
        }

        // Group filter: All, or one chip for each camera group.
        let mut groups: Vec<String> = self.cameras.iter().map(|v| v.group.clone()).collect();
        groups.sort();
        groups.dedup();
        if groups.iter().any(|g| g != "Ungrouped") || groups.len() > 1 {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Group:").color(Color32::from_gray(170)));
                if ui
                    .selectable_label(self.group_filter == "All", "All")
                    .clicked()
                {
                    self.group_filter = "All".to_string();
                }
                for g in &groups {
                    if ui
                        .selectable_label(self.group_filter == *g, g)
                        .clicked()
                    {
                        self.group_filter = g.clone();
                    }
                }
            });
        }
        if self.group_filter != "All" && !groups.contains(&self.group_filter) {
            self.group_filter = "All".to_string();
        }

        ui.add_space(6.0);
        if self.cameras.is_empty() {
            ui.vertical_centered(|ui| {
                ui.add_space(70.0);
                ui.label(RichText::new("No cameras configured").size(22.0).strong());
                ui.add_space(6.0);
                if role.can_manage_cameras() {
                    ui.label("Click '+ Add Camera' above to add a Test Pattern, RTSP URL, or video file.");
                } else {
                    ui.label("Ask an Admin to add camera sources.");
                }
            });
            return;
        }
        let visible: Vec<usize> = self
            .cameras
            .iter()
            .enumerate()
            .filter(|(_, v)| self.group_filter == "All" || v.group == self.group_filter)
            .map(|(i, _)| i)
            .collect();
        let n = visible.len();
        if n == 0 {
            ui.label(
                RichText::new("No cameras in this group.")
                    .color(Color32::from_gray(160)),
            );
            return;
        }

        let cols = self.layout.cols();
        let spacing = 8.0;
        let avail = ui.available_size();
        let cell_w = ((avail.x - spacing * (cols as f32 - 1.0)) / cols as f32).max(220.0);
        let cell_h = ((avail.y - spacing * (cols as f32 - 1.0)) / cols as f32).max(300.0);

        egui::ScrollArea::vertical().show(ui, |ui| {
            let mut idx = 0;
            while idx < n {
                ui.horizontal(|ui| {
                    for _ in 0..cols {
                        if idx < n {
                            let i = visible[idx];
                            self.camera_tile(ui, i, Vec2::new(cell_w, cell_h));
                            idx += 1;
                        }
                    }
                });
                ui.add_space(spacing);
            }
        });
    }

    fn settings_page(&mut self, ui: &mut egui::Ui, role: Role) {
        let mut template_changed = false;
        let mut split_changed = false;
        let mut alerts_changed = false;
        let mut web_enabled_local = self.web_enabled;
        let mut web_port_local = self.web_port;
        let mut export_cams = false;
        let mut import_cams = false;
        let mut new_theme: Option<bool> = None;
        let ctx = ui.ctx().clone();
        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.set_max_width(720.0);
            ui.label(RichText::new("Appearance").strong().size(16.0));
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label("Theme:");
                if ui.selectable_label(self.dark_theme, "Dark").clicked() && !self.dark_theme {
                    new_theme = Some(true);
                }
                if ui.selectable_label(!self.dark_theme, "Light").clicked() && self.dark_theme {
                    new_theme = Some(false);
                }
            });
            ui.add_space(12.0);
            ui.separator();
            ui.add_space(8.0);
            if role.can_manage_cameras() {
                ui.label(RichText::new("Recording file name template").strong());
                if ui
                    .add(
                        egui::TextEdit::singleline(&mut self.filename_template)
                            .desired_width(f32::INFINITY),
                    )
                    .changed()
                {
                    template_changed = true;
                }
                ui.label(
                    RichText::new("Tokens: {camera}, {date}, {time}, {datetime}")
                        .small()
                        .color(Color32::from_gray(150)),
                );
                ui.add_space(12.0);
                ui.separator();
                ui.add_space(8.0);
                ui.label(RichText::new("Auto-split recordings").strong());
                ui.label(
                    RichText::new("Start a new file when a recording reaches the limit. 0 = off.")
                        .small()
                        .color(Color32::from_gray(150)),
                );
                if ui
                    .add(egui::Slider::new(&mut self.split_minutes, 0..=240).text("minutes"))
                    .changed()
                {
                    split_changed = true;
                }
                if ui
                    .add(egui::Slider::new(&mut self.split_mb, 0..=4096).text("MB"))
                    .changed()
                {
                    split_changed = true;
                }
                ui.add_space(12.0);
                ui.separator();
                ui.add_space(8.0);
                ui.label(RichText::new("Motion alerts to other apps").strong());
                ui.label(
                    RichText::new("Optional. RustWatch sends a short message when motion is seen. Leave a field empty to turn that service off.")
                        .small()
                        .color(Color32::from_gray(150)),
                );
                ui.label("Discord webhook URL");
                if ui
                    .add(
                        egui::TextEdit::singleline(&mut self.alerts.discord)
                            .desired_width(f32::INFINITY)
                            .hint_text("https://discord.com/api/webhooks/..."),
                    )
                    .changed()
                {
                    alerts_changed = true;
                }
                ui.add_space(6.0);
                ui.label("Telegram bot token");
                if ui
                    .add(
                        egui::TextEdit::singleline(&mut self.alerts.tg_token)
                            .desired_width(f32::INFINITY)
                            .hint_text("123456:ABC-DEF..."),
                    )
                    .changed()
                {
                    alerts_changed = true;
                }
                ui.label("Telegram chat ID");
                if ui
                    .add(
                        egui::TextEdit::singleline(&mut self.alerts.tg_chat)
                            .desired_width(f32::INFINITY)
                            .hint_text("123456789"),
                    )
                    .changed()
                {
                    alerts_changed = true;
                }
                ui.add_space(6.0);
                ui.label("Email SMTP server URL");
                if ui
                    .add(
                        egui::TextEdit::singleline(&mut self.alerts.smtp_url)
                            .desired_width(f32::INFINITY)
                            .hint_text("smtps://smtp.example.com:465"),
                    )
                    .changed()
                {
                    alerts_changed = true;
                }
                ui.label("SMTP username");
                if ui
                    .add(
                        egui::TextEdit::singleline(&mut self.alerts.smtp_user)
                            .desired_width(f32::INFINITY)
                            .hint_text("user@example.com"),
                    )
                    .changed()
                {
                    alerts_changed = true;
                }
                ui.label("SMTP password");
                if ui
                    .add(
                        egui::TextEdit::singleline(&mut self.alerts.smtp_pass)
                            .password(true)
                            .desired_width(f32::INFINITY),
                    )
                    .changed()
                {
                    alerts_changed = true;
                }
                ui.label("Send email to");
                if ui
                    .add(
                        egui::TextEdit::singleline(&mut self.alerts.email_to)
                            .desired_width(f32::INFINITY)
                            .hint_text("you@example.com"),
                    )
                    .changed()
                {
                    alerts_changed = true;
                }
                ui.add_space(12.0);
                ui.separator();
                ui.add_space(8.0);
                ui.label(RichText::new("Remote web view").strong());
                ui.label(
                    RichText::new("Watch cameras from a browser on your local network. The page has no login, so turn it off when you do not need it.")
                        .small()
                        .color(Color32::from_gray(150)),
                );
                ui.checkbox(&mut web_enabled_local, "Enable web view on the local network");
                ui.horizontal(|ui| {
                    ui.label("Port:");
                    ui.add(
                        egui::DragValue::new(&mut web_port_local)
                            .range(1024..=65535)
                            .speed(1.0),
                    );
                });
                if self.web_enabled {
                    let url = match local_ip() {
                        Some(ip) => format!("http://{ip}:{}/", self.web_port),
                        None => format!("http://127.0.0.1:{}/", self.web_port),
                    };
                    ui.label(
                        RichText::new(format!("Open in a browser on this network: {url}"))
                            .strong()
                            .color(OK_GREEN),
                    );
                }
                if let Some(err) = &self.web_error {
                    ui.colored_label(MOTION_RED, err);
                }
                ui.add_space(12.0);
                ui.separator();
                ui.add_space(8.0);
                ui.label(RichText::new("Backup cameras").strong());
                ui.label(
                    RichText::new("Export or import the camera list as a text file in the data folder.")
                        .small()
                        .color(Color32::from_gray(150)),
                );
                ui.horizontal(|ui| {
                    if ui.button("Export Cameras").clicked() {
                        export_cams = true;
                    }
                    if ui.button("Import Cameras").clicked() {
                        import_cams = true;
                    }
                });
            } else {
                ui.label(
                    RichText::new("Only an Admin can change recording settings.")
                        .small()
                        .color(Color32::from_gray(150)),
                );
            }
        });
        if let Some(dark) = new_theme {
            self.apply_theme(dark, &ctx);
        }
        if template_changed {
            self.apply_filename_template();
        }
        if split_changed {
            let _ = self
                .db
                .set_setting("split_minutes", &self.split_minutes.to_string());
            let _ = self
                .db
                .set_setting("split_mb", &self.split_mb.to_string());
            for view in &mut self.cameras {
                view.stream.set_split(self.split_minutes, self.split_mb);
            }
        }
        if alerts_changed {
            let _ = self.db.set_setting("alert_discord", self.alerts.discord.trim());
            let _ = self.db.set_setting("alert_tg_token", self.alerts.tg_token.trim());
            let _ = self.db.set_setting("alert_tg_chat", self.alerts.tg_chat.trim());
            let _ = self.db.set_setting("alert_smtp_url", self.alerts.smtp_url.trim());
            let _ = self.db.set_setting("alert_smtp_user", self.alerts.smtp_user.trim());
            let _ = self.db.set_setting("alert_smtp_pass", self.alerts.smtp_pass.trim());
            let _ = self.db.set_setting("alert_email_to", self.alerts.email_to.trim());
        }
        if web_port_local != self.web_port {
            self.web_port = web_port_local.max(1024);
            let _ = self
                .db
                .set_setting("web_port", &self.web_port.to_string());
            if web_enabled_local == self.web_enabled {
                self.apply_web_view();
            }
        }
        if web_enabled_local != self.web_enabled {
            self.web_enabled = web_enabled_local;
            let _ = self.db.set_setting(
                "web_enabled",
                if self.web_enabled { "1" } else { "0" },
            );
            self.apply_web_view();
        }
        if export_cams {
            self.export_cameras();
        }
        if import_cams {
            self.import_cameras();
        }
    }

    fn camera_tile(&mut self, ui: &mut egui::Ui, idx: usize, size: Vec2) {
        let role = match &self.session {
            Some(s) => s.user.role,
            None => return,
        };
        let actor = self
            .session
            .as_ref()
            .map(|s| s.user.username.clone())
            .unwrap_or_default();
        let mut take_snapshot = false;
        let mut toggle_rec = false;
        let mut ask_delete = false;
        let mut edit = false;
        let alert_cfg = self.alerts.clone();
        let mut auto_record_changed: Option<bool> = None;
        let mut snapshot_motion_changed: Option<bool> = None;
        let mut toggle_camera = false;
        let mut start_on_changed: Option<bool> = None;
        let mut timestamp_changed: Option<bool> = None;
        let mut auto_event: Option<bool> = None;
        let mut motion_snap: Option<(String, Result<std::path::PathBuf, String>)> = None;

        // 1. Pull the newest frame from the channel and update FPS + motion.
        {
            let view = &mut self.cameras[idx];
            let latest = view.stream.latest_frame();
            if latest.is_none() {
                // The stream is down: drop the last image so the tile does not
                // show a frozen picture while it reconnects.
                view.texture = None;
                view.last_seq = None;
                view.prev_gray = None;
                view.diff = 0.0;
            }
            let new_frame = match latest {
                Some(f) if view.last_seq != Some(f.seq) => Some(f),
                _ => None,
            };
            if let Some(frame) = new_frame {
                view.last_seq = Some(frame.seq);
                view.fps_frames += 1;

                if view.motion_enabled {
                    let gray = camera::downsample_gray(&frame.rgb, frame.width, frame.height);
                    if let Some(prev) = &view.prev_gray {
                        let score = camera::motion_score_zone(
                            prev,
                            &gray,
                            frame.width / 2,
                            frame.height / 2,
                            view.zone,
                        );
                        view.diff = score;
                        if score > view.threshold {
                            view.last_motion = Some(Instant::now());
                            if view.auto_record && !view.stream.is_recording() {
                                view.stream.set_recording(true);
                                view.auto_recording = true;
                                auto_event = Some(true);
                            }
                            let alert_due = view
                                .last_alert
                                .map(|t| t.elapsed().as_secs() >= 10)
                                .unwrap_or(true);
                            if alert_due {
                                view.last_alert = Some(Instant::now());
                                let name = view.stream.source.name.clone();
                                send_motion_alert(&name);
                                send_remote_alerts(alert_cfg.clone(), &name);
                                if view.snapshot_on_motion {
                                    let res = camera::save_snapshot(
                                        &name,
                                        &frame,
                                        view.timestamp_overlay,
                                    );
                                    motion_snap = Some((name, res));
                                }
                            }
                        }
                    } else {
                        view.diff = 0.0;
                    }
                    view.prev_gray = Some(gray);
                } else {
                    view.prev_gray = None;
                    view.diff = 0.0;
                }

                let image = egui::ColorImage::from_rgb([frame.width, frame.height], &frame.rgb);
                match &mut view.texture {
                    Some(tex) => tex.set(image, TextureOptions::LINEAR),
                    None => {
                        view.texture = Some(ui.ctx().load_texture(
                            format!("cam_{}", view.stream.source.id),
                            image,
                            TextureOptions::LINEAR,
                        ));
                    }
                }
            }

            // Auto-recording stops itself 10 seconds after motion ends.
            if view.auto_recording && !view.stream.is_recording() {
                view.auto_recording = false;
            }
            if view.auto_recording {
                let quiet = view
                    .last_motion
                    .map(|t| t.elapsed().as_secs_f32() > 10.0)
                    .unwrap_or(true);
                if quiet {
                    view.stream.set_recording(false);
                    view.auto_recording = false;
                    auto_event = Some(false);
                }
            }

            let elapsed = view.fps_window.elapsed().as_secs_f32();
            if elapsed >= 1.0 {
                view.fps = view.fps_frames as f32 / elapsed;
                view.fps_frames = 0;
                view.fps_window = Instant::now();
            }
        }
        if let Some((name, res)) = motion_snap {
            match res {
                Ok(path) => {
                    let _ = self.db.log_action(
                        &actor,
                        "snapshot",
                        &format!("Motion snapshot saved for '{name}'"),
                    );
                    self.set_notice(format!(
                        "Motion snapshot saved for '{name}': {}",
                        path.display()
                    ));
                }
                Err(e) => self.set_notice(format!("Motion snapshot failed for '{name}': {e}")),
            }
        }
        if let Some(on) = auto_event {
            let name = self.cameras[idx].stream.source.name.clone();
            let _ = self.db.log_action(
                &actor,
                if on { "recording_start" } else { "recording_stop" },
                &format!(
                    "Auto-recording {} for '{name}' (motion)",
                    if on { "started" } else { "stopped" }
                ),
            );
            if on {
                self.set_notice(format!(
                    "Auto-recording started for '{name}' (motion detected)."
                ));
            } else {
                self.set_notice(format!(
                    "Auto-recording stopped for '{name}' (motion ended)."
                ));
            }
        }

        let motion_active = self.cameras[idx].motion_active();
        let border = if motion_active {
            Stroke::new(3.0_f32, MOTION_RED)
        } else {
            Stroke::new(1.0_f32, CARD_BORDER)
        };

        egui::Frame::new()
            .fill(CARD_BG)
            .stroke(border)
            .corner_radius(CornerRadius::same(8))
            .inner_margin(8)
            .show(ui, |ui| {
                // The grid row is a horizontal Ui, so force a vertical stack here.
                // Without this, all tile content is placed on one line.
                ui.vertical(|ui| {
                    ui.set_width(size.x - 20.0);
                    ui.set_min_height(size.y - 20.0);

                    // --- Header: name, status dot, FPS ---
                    let name = self.cameras[idx].stream.source.name.clone();
                    let raw_source = self.cameras[idx].stream.source.source.clone();
                    let status = self.cameras[idx].stream.status();
                    self.cameras[idx].observe_status(&status);
                    let fps = self.cameras[idx].fps;

                    ui.horizontal(|ui| {
                        let name_label = ui.label(RichText::new(name).strong().size(15.0));
                        if role.can_manage_cameras() {
                            name_label.on_hover_text(format!("Source: {raw_source}"));
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let color = match &status {
                                StreamStatus::Connected => OK_GREEN,
                                StreamStatus::Connecting | StreamStatus::Reconnecting(_) => {
                                    WARN_AMBER
                                }
                                StreamStatus::Error(_) => MOTION_RED,
                                StreamStatus::Stopped => Color32::from_gray(140),
                            };
                            let (dot_rect, _) =
                                ui.allocate_exact_size(Vec2::new(12.0, 12.0), Sense::hover());
                            ui.painter().circle_filled(dot_rect.center(), 4.5, color);
                            let status_label =
                                ui.label(RichText::new(status.label()).color(color).small());
                            if !status.detail().is_empty() {
                                status_label.on_hover_text(status.detail());
                            }
                            ui.label(
                                RichText::new(format!("{fps:.1} FPS"))
                                    .monospace()
                                    .small()
                                    .color(Color32::from_gray(170)),
                            );
                        });
                    });
                    if role.can_manage_cameras() {
                        ui.label(
                            RichText::new(raw_source.clone())
                                .small()
                                .color(Color32::from_gray(130)),
                        );
                    }

                    // --- Video area ---
                    ui.add_space(4.0);
                    let img_h = (size.y - 150.0).max(70.0);
                    let avail_w = ui.available_width();
                    let (area_rect, _) =
                        ui.allocate_exact_size(Vec2::new(avail_w, img_h), Sense::hover());
                    ui.painter().rect_filled(
                        area_rect,
                        CornerRadius::ZERO,
                        Color32::from_rgb(10, 11, 14),
                    );
                    let img_rect = fit_rect(area_rect, 16.0 / 9.0);

                    let view = &self.cameras[idx];
                    match &view.texture {
                        Some(tex) => {
                            ui.painter().image(
                                tex.id(),
                                img_rect,
                                egui::Rect::from_min_max(
                                    egui::pos2(0.0, 0.0),
                                    egui::pos2(1.0, 1.0),
                                ),
                                Color32::WHITE,
                            );
                        }
                        None => {
                            let msg = match view.stream.status() {
                                StreamStatus::Error(e) => format!("Stream unavailable: {e}"),
                                StreamStatus::Reconnecting(e) if !e.is_empty() => {
                                    format!("Reconnecting... ({e})")
                                }
                                StreamStatus::Stopped => "Camera stopped.".to_string(),
                                _ => "Waiting for video...".to_string(),
                            };
                            ui.painter().text(
                                area_rect.center(),
                                Align2::CENTER_CENTER,
                                msg,
                                FontId::proportional(13.0),
                                Color32::from_gray(165),
                            );
                        }
                    }

                    let zone = self.cameras[idx].zone;
                    if zone != [0.0, 0.0, 1.0, 1.0] {
                        let x0 = img_rect.min.x + img_rect.width() * zone[0].clamp(0.0, 1.0);
                        let y0 = img_rect.min.y + img_rect.height() * zone[1].clamp(0.0, 1.0);
                        let x1 = img_rect.min.x + img_rect.width() * zone[2].clamp(0.0, 1.0);
                        let y1 = img_rect.min.y + img_rect.height() * zone[3].clamp(0.0, 1.0);
                        let stroke = Stroke::new(1.5_f32, WARN_AMBER);
                        ui.painter().line_segment([egui::pos2(x0, y0), egui::pos2(x1, y0)], stroke);
                        ui.painter().line_segment([egui::pos2(x1, y0), egui::pos2(x1, y1)], stroke);
                        ui.painter().line_segment([egui::pos2(x1, y1), egui::pos2(x0, y1)], stroke);
                        ui.painter().line_segment([egui::pos2(x0, y1), egui::pos2(x0, y0)], stroke);
                    }

                    if motion_active {
                        let badge = egui::Rect::from_min_size(
                            egui::pos2(img_rect.max.x - 70.0, img_rect.min.y + 8.0),
                            Vec2::new(62.0, 22.0),
                        );
                        ui.painter()
                            .rect_filled(badge, CornerRadius::same(4), MOTION_RED);
                        ui.painter().text(
                            badge.center(),
                            Align2::CENTER_CENTER,
                            "MOTION",
                            FontId::proportional(13.0),
                            Color32::WHITE,
                        );
                    }

                    // --- Controls: Snapshot / Record on the left, Edit / Delete on the right ---
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if role.can_operate() {
                            if ui
                                .add_sized([92.0, 26.0], egui::Button::new("Snapshot"))
                                .clicked()
                            {
                                take_snapshot = true;
                            }
                            let rec_on = self.cameras[idx].stream.is_recording();
                            let label = if rec_on {
                                RichText::new("Stop Recording").color(Color32::WHITE)
                            } else {
                                RichText::new("Record")
                            };
                            let fill = if rec_on {
                                Color32::from_rgb(150, 40, 40)
                            } else {
                                Color32::from_rgb(44, 49, 60)
                            };
                            if ui
                                .add_sized([118.0, 26.0], egui::Button::new(label).fill(fill))
                                .clicked()
                            {
                                toggle_rec = true;
                            }
                        } else {
                            ui.label(
                                RichText::new("View only")
                                    .small()
                                    .color(Color32::from_gray(145)),
                            );
                        }
                        if role.can_manage_cameras() {
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                if ui
                                    .add_sized(
                                        [78.0, 26.0],
                                        egui::Button::new(
                                            RichText::new("Delete").color(MOTION_RED),
                                        ),
                                    )
                                    .clicked()
                                {
                                    ask_delete = true;
                                }
                                if ui
                                    .add_sized([78.0, 26.0], egui::Button::new("Edit"))
                                    .clicked()
                                {
                                    edit = true;
                                }
                            });
                        }
                    });

                    // --- Motion toggle + threshold slider ---
                    ui.horizontal(|ui| {
                        let view = &mut self.cameras[idx];
                        ui.checkbox(&mut view.motion_enabled, "Motion");
                        if ui.button("Zone").clicked() {
                            view.show_zone = true;
                        }
                        if !view.ptz_url.is_empty() && ui.button("PTZ").clicked() {
                            view.show_ptz = true;
                        }
                        if ui.button("Schedule").clicked() {
                            view.show_schedule = true;
                        }
                        if view.motion_enabled {
                            ui.spacing_mut().slider_width = 90.0;
                            ui.add(
                                egui::Slider::new(&mut view.threshold, 1.0..=40.0)
                                    .show_value(false)
                                    .clamping(egui::SliderClamping::Always),
                            )
                            .on_hover_text(format!(
                                "Motion threshold: {:.1}. Lower = more sensitive.",
                                view.threshold
                            ));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.label(
                                    RichText::new(format!(
                                        "diff {:.1} / thr {:.1}",
                                        view.diff, view.threshold
                                    ))
                                    .small()
                                    .color(Color32::from_gray(160)),
                                );
                            });
                        }
                    });
                    ui.horizontal_wrapped(|ui| {
                        let view = &mut self.cameras[idx];
                        let running = view.stream.is_enabled();
                        let cam_btn = if running {
                            egui::Button::new("Stop").min_size(Vec2::new(56.0, 24.0))
                        } else {
                            egui::Button::new(RichText::new("Start").strong())
                                .fill(Color32::from_rgb(38, 96, 160))
                                .min_size(Vec2::new(56.0, 24.0))
                        };
                        if role.can_operate()
                            && ui
                                .add(cam_btn)
                                .on_hover_text(if running {
                                    "Stop this camera stream."
                                } else {
                                    "Start this camera stream."
                                })
                                .clicked()
                        {
                            toggle_camera = true;
                        }
                        if ui
                            .checkbox(&mut view.start_on_launch, "Start on launch")
                            .on_hover_text(
                                "Start this camera by itself when the app opens and you sign in.",
                            )
                            .changed()
                        {
                            start_on_changed = Some(view.start_on_launch);
                        }
                        if view.motion_enabled
                            && ui
                                .checkbox(&mut view.auto_record, "Auto-record on motion")
                                .on_hover_text(
                                    "Start recording when motion is seen. Stop 10 seconds after motion ends.",
                                )
                                .changed()
                        {
                            auto_record_changed = Some(view.auto_record);
                        }
                        if view.motion_enabled
                            && ui
                                .checkbox(&mut view.snapshot_on_motion, "Snapshot on motion")
                                .on_hover_text(
                                    "Save a snapshot and show a desktop alert when motion is seen.",
                                )
                                .changed()
                        {
                            snapshot_motion_changed = Some(view.snapshot_on_motion);
                        }
                        if ui
                            .checkbox(&mut view.timestamp_overlay, "Timestamp")
                            .on_hover_text("Draw date and time on snapshots and recordings.")
                            .changed()
                        {
                            timestamp_changed = Some(view.timestamp_overlay);
                        }
                    });
                });
            });

        // 2. Handle actions after the tile closure ends.
        if take_snapshot {
            let name = self.cameras[idx].stream.source.name.clone();
            match self.cameras[idx].stream.latest_frame() {
                Some(frame) => match camera::save_snapshot(
                    &name,
                    &frame,
                    self.cameras[idx].timestamp_overlay,
                ) {
                    Ok(path) => {
                        let _ = self.db.log_action(&actor, "snapshot", &format!("Saved snapshot for '{name}'"));
                        self.set_notice(format!("Snapshot saved: {}", path.display()));
                    }
                    Err(e) => self.set_notice(format!("Snapshot failed: {e}")),
                },
                None => self.set_notice("No frame available for snapshot."),
            }
        }
        if let Some(on) = auto_record_changed {
            let id = self.cameras[idx].stream.source.id;
            let _ = self.db.set_setting(
                &format!("auto_record_{id}"),
                if on { "1" } else { "0" },
            );
        }
        if toggle_camera {
            let name = self.cameras[idx].stream.source.name.clone();
            let on = !self.cameras[idx].stream.is_enabled();
            self.cameras[idx].stream.set_enabled(on);
            let _ = self.db.log_action(
                &actor,
                if on { "camera_start" } else { "camera_stop" },
                &format!("Camera '{name}' {}", if on { "started" } else { "stopped" }),
            );
            self.set_notice(format!(
                "Camera '{name}' {}.",
                if on { "started" } else { "stopped" }
            ));
        }
        if let Some(on) = start_on_changed {
            let id = self.cameras[idx].stream.source.id;
            let _ = self.db.set_setting(
                &format!("start_on_launch_{id}"),
                if on { "1" } else { "0" },
            );
        }
        if let Some(on) = snapshot_motion_changed {
            let id = self.cameras[idx].stream.source.id;
            let _ = self.db.set_setting(
                &format!("snapshot_on_motion_{id}"),
                if on { "1" } else { "0" },
            );
        }
        if let Some(on) = timestamp_changed {
            let id = self.cameras[idx].stream.source.id;
            let _ = self.db.set_setting(
                &format!("timestamp_overlay_{id}"),
                if on { "1" } else { "0" },
            );
            self.cameras[idx].stream.set_timestamp_overlay(on);
        }
        if toggle_rec {
            let name = self.cameras[idx].stream.source.name.clone();
            let on = !self.cameras[idx].stream.is_recording();
            self.cameras[idx].auto_recording = false;
            self.cameras[idx].stream.set_recording(on);
            let _ = self.db.log_action(
                &actor,
                if on { "recording_start" } else { "recording_stop" },
                &format!("Recording {} for '{name}'", if on { "started" } else { "stopped" }),
            );
            if on {
                self.set_notice(format!(
                    "Recording started for '{name}' (.{}). Video goes to {}.",
                    self.record_format.ext(),
                    paths::recordings_dir().display()
                ));
            } else {
                self.set_notice(format!("Recording stopped for '{name}'."));
            }
        }
        if edit {
            let (id, kind, name, source) = {
                let src = &self.cameras[idx].stream.source;
                (src.id, src.kind, src.name.clone(), src.source.clone())
            };
            self.editing_camera = Some(id);
            self.add_name = name;
            self.add_kind = kind;
            self.add_source = if kind == CameraKind::TestPattern {
                String::new()
            } else {
                source
            };
            self.add_ptz_url = self.cameras[idx].ptz_url.clone();
            self.add_group = self.cameras[idx].group.clone();
            self.add_error = None;
            self.test_result = None;
            self.discovered.clear();
            self.show_add = true;
        }
        if ask_delete {
            // Never delete on one click: open the confirmation dialog first.
            let id = self.cameras[idx].stream.source.id;
            self.confirm_delete = Some(id);
        }
    }

    /// Delete a camera for real. Called only after the user confirms.
    fn delete_camera(&mut self, id: i64) {
        if let Some(pos) = self.cameras.iter().position(|v| v.stream.source.id == id) {
            let cam = self.cameras.remove(pos);
            let name = cam.stream.source.name.clone();
            drop(cam);
            let actor = self
                .session
                .as_ref()
                .map(|s| s.user.username.clone())
                .unwrap_or_else(|| "system".to_string());
            let _ = self
                .db
                .log_action(&actor, "camera_delete", &format!("Deleted camera '{name}'"));
            if let Err(e) = self.db.remove_camera(id) {
                self.set_notice(format!("Could not delete camera from database: {e}"));
            } else {
                self.set_notice(format!("Deleted camera '{name}'."));
            }
        }
    }

    /// Ask before a camera is deleted.
    fn delete_confirm_window(&mut self, ctx: &egui::Context, role: Role) {
        if !role.can_manage_cameras() {
            self.confirm_delete = None;
            return;
        }
        let Some(id) = self.confirm_delete else {
            return;
        };
        let name = match self.cameras.iter().find(|v| v.stream.source.id == id) {
            Some(v) => v.stream.source.name.clone(),
            None => {
                self.confirm_delete = None;
                return;
            }
        };

        let mut open = true;
        let mut confirm = false;
        let mut cancel = false;

        egui::Window::new("Delete Camera")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.set_width(380.0);
                ui.label(RichText::new(format!("Delete camera '{name}'?")).strong());
                ui.add_space(4.0);
                ui.label(
                    "This removes the camera from the dashboard and from the local database. Its video stream stops.",
                );
                ui.add_space(14.0);
                ui.horizontal(|ui| {
                    let del = egui::Button::new(
                        RichText::new("Confirm Delete").color(Color32::WHITE).strong(),
                    )
                    .fill(Color32::from_rgb(170, 48, 48));
                    if ui.add_sized([140.0, 28.0], del).clicked() {
                        confirm = true;
                    }
                    if ui.add_sized([90.0, 28.0], egui::Button::new("Cancel")).clicked() {
                        cancel = true;
                    }
                });
            });

        if !open || cancel {
            self.confirm_delete = None;
        }
        if confirm {
            self.confirm_delete = None;
            self.delete_camera(id);
        }
    }

    /// Pros and cons of the two recording formats.
    fn format_help_window(&mut self, ctx: &egui::Context) {
        if !self.show_format_help {
            return;
        }
        let mut open = true;
        let mut pick: Option<RecordFormat> = None;
        let mut close = false;

        egui::Window::new("Recording Format: MKV vs MP4")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.set_width(580.0);
                ui.label(
                    RichText::new("Pick the file type for new recordings. The change applies to the next recording.")
                        .small()
                        .color(Color32::from_gray(165)),
                );
                ui.add_space(8.0);
                ui.columns(2, |cols| {
                    for (i, fmt) in [RecordFormat::Mkv, RecordFormat::Mp4].into_iter().enumerate() {
                        let col = &mut cols[i];
                        let title = if fmt == RecordFormat::Mkv { "MKV (default)" } else { "MP4" };
                        col.label(RichText::new(title).strong().size(16.0));
                        col.label(RichText::new("Pros").strong().color(OK_GREEN));
                        for p in fmt.pros() {
                            col.label(format!("+ {p}"));
                        }
                        col.add_space(6.0);
                        col.label(RichText::new("Cons").strong().color(MOTION_RED));
                        for c in fmt.cons() {
                            col.label(format!("- {c}"));
                        }
                    }
                });
                ui.add_space(10.0);
                ui.separator();
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.add_sized([110.0, 28.0], egui::Button::new("Use MKV")).clicked() {
                        pick = Some(RecordFormat::Mkv);
                    }
                    if ui.add_sized([110.0, 28.0], egui::Button::new("Use MP4")).clicked() {
                        pick = Some(RecordFormat::Mp4);
                    }
                    if ui.add_sized([90.0, 28.0], egui::Button::new("Close")).clicked() {
                        close = true;
                    }
                });
            });

        if close {
            open = false;
        }
        if let Some(f) = pick {
            self.record_format = f;
            open = false;
        }
        if !open {
            self.show_format_help = false;
        }
    }

    // -----------------------------------------------------------------------
    // Users panel (Admin only)
    // -----------------------------------------------------------------------

    fn users_page(&mut self, ui: &mut egui::Ui, role: Role) {
        if self.page != Page::Users || !role.can_manage_cameras() {
            return;
        }
        let mut submit = false;
        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.set_max_width(480.0);
            ui.label(RichText::new("Accounts").strong().size(16.0));
            ui.add_space(4.0);
            match self.db.users() {
                Ok(users) => {
                    for u in &users {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(&u.username).strong());
                            ui.label(RichText::new(format!("[{}]", u.role)).color(ACCENT));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.label(
                                    RichText::new(format!("created {}", u.created_at))
                                        .small()
                                        .color(Color32::from_gray(140)),
                                );
                            });
                        });
                    }
                }
                Err(e) => {
                    ui.colored_label(MOTION_RED, format!("Could not load users: {e}"));
                }
            }
            ui.add_space(12.0);
            ui.separator();
            ui.add_space(8.0);
            ui.label(RichText::new("Add Operator or Viewer account").strong());
            ui.add_space(4.0);
            form_field(ui, "Username", &mut self.new_user_name, false);
            ui.add_space(6.0);
            form_field(ui, "Password", &mut self.new_user_pass, true);
            ui.add_space(8.0);
            ui.label("Role");
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.new_user_role, Role::Operator, "Operator");
                ui.selectable_value(&mut self.new_user_role, Role::Viewer, "Viewer");
            });
            let role_note = match self.new_user_role {
                Role::Operator => "Can view, take snapshots and toggle recording.",
                Role::Viewer => "Can view the camera grid only.",
                Role::Admin => "",
            };
            ui.label(RichText::new(role_note).small().color(Color32::from_gray(150)));
            if let Some(err) = &self.new_user_error {
                ui.add_space(8.0);
                ui.colored_label(MOTION_RED, err);
            }
            ui.add_space(12.0);
            let label = format!("Create {} Account", self.new_user_role);
            let button = egui::Button::new(RichText::new(label).strong())
                .fill(Color32::from_rgb(38, 96, 160));
            if ui.add(button).clicked() {
                submit = true;
            }
            if ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                submit = true;
            }
        });
        if submit {
            self.try_add_user();
        }
    }

    fn apply_filename_template(&mut self) {
        let t = self.filename_template.trim().to_string();
        let t = if t.is_empty() {
            "{camera}_{datetime}".to_string()
        } else {
            t
        };
        self.filename_template = t.clone();
        let _ = self.db.set_setting("filename_template", &t);
        for view in &mut self.cameras {
            view.stream.set_filename_template(&t);
        }
    }

    fn export_cameras(&mut self) {
        let path = paths::data_dir().join("rustwatch_cameras.txt");
        match self.db.cameras() {
            Ok(list) => {
                let mut text = String::from("# RustWatch cameras v1\n");
                for c in &list {
                    let clean = |s: &str| s.replace(['\t', '\r', '\n'], " ");
                    text.push_str(&format!(
                        "{}\t{}\t{}\n",
                        clean(&c.name),
                        c.kind.as_str(),
                        clean(&c.source)
                    ));
                }
                match std::fs::write(&path, text) {
                    Ok(()) => self.set_notice(format!("Cameras exported to {}", path.display())),
                    Err(e) => self.set_notice(format!("Export failed: {e}")),
                }
            }
            Err(e) => self.set_notice(format!("Could not read cameras: {e}")),
        }
    }

    fn import_cameras(&mut self) {
        let path = paths::data_dir().join("rustwatch_cameras.txt");
        let text = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) => {
                self.set_notice(format!("Import failed: could not read {} ({e})", path.display()));
                return;
            }
        };
        let mut added = 0usize;
        for line in text.lines() {
            let line = line.trim_end();
            if line.trim().is_empty() || line.starts_with('#') {
                continue;
            }
            let mut parts = line.splitn(3, '\t');
            let (Some(name), Some(kind), Some(source)) = (parts.next(), parts.next(), parts.next())
            else {
                continue;
            };
            let Some(kind) = CameraKind::from_str(kind) else {
                continue;
            };
            let source = if kind == CameraKind::TestPattern && source.is_empty() {
                format!("test-pattern://{name}")
            } else {
                source.to_string()
            };
            match self.db.add_camera(name, kind, &source, "") {
                Ok(rec) => {
                    let stream = CameraStream::spawn(
                        CameraSource {
                            id: rec.id,
                            name: rec.name.clone(),
                            kind: rec.kind,
                            source: rec.source,
                        },
                        self.rt_handle(),
                    );
                    stream.set_record_format(self.record_format);
                    stream.set_filename_template(&self.filename_template);
                    stream.set_split(self.split_minutes, self.split_mb);
                    let start_on = self
                        .db
                        .setting(&format!("start_on_launch_{}", rec.id))
                        .ok()
                        .flatten()
                        .map(|v| v != "0")
                        .unwrap_or(true);
                    stream.set_enabled(start_on);
                    let mut view = CameraView::new(stream);
                    view.start_on_launch = start_on;
                    view.ptz_url = rec.ptz_url;
                    view.auto_record = self
                        .db
                        .setting(&format!("auto_record_{}", rec.id))
                        .ok()
                        .flatten()
                        .map(|v| v == "1")
                        .unwrap_or(false);
                    view.timestamp_overlay = self
                        .db
                        .setting(&format!("timestamp_overlay_{}", rec.id))
                        .ok()
                        .flatten()
                        .map(|v| v == "1")
                        .unwrap_or(false);
                    view.snapshot_on_motion = self
                        .db
                        .setting(&format!("snapshot_on_motion_{}", rec.id))
                        .ok()
                        .flatten()
                        .map(|v| v == "1")
                        .unwrap_or(false);
                    view.stream.set_timestamp_overlay(view.timestamp_overlay);
                    view.group = self
                        .db
                        .setting(&format!("group_{}", rec.id))
                        .ok()
                        .flatten()
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or_else(|| "Ungrouped".to_string());
                    self.cameras.push(view);
                    added += 1;
                }
                Err(e) => {
                    self.set_notice(format!("Import failed for '{name}': {e}"));
                    return;
                }
            }
        }
        self.set_notice(format!("Imported {added} camera(s) from {}", path.display()));
    }

    fn refresh_gallery(&mut self) {
        self.gallery_error = None;
        let dir = paths::snapshots_dir();
        let mut files: Vec<std::path::PathBuf> = std::fs::read_dir(&dir)
            .map(|rd| {
                rd.filter_map(|e| e.ok().map(|e| e.path()))
                    .filter(|p| {
                        p.extension()
                            .and_then(|e| e.to_str())
                            .map(|e| e.eq_ignore_ascii_case("png"))
                            .unwrap_or(false)
                    })
                    .collect()
            })
            .unwrap_or_default();
        files.sort_by_key(|p| {
            std::fs::metadata(p)
                .and_then(|m| m.modified())
                .ok()
        });
        files.reverse();
        self.gallery_files = files;
    }

    fn load_gallery_image(&mut self, ctx: &egui::Context, path: &std::path::Path) {
        match image::open(path) {
            Ok(img) => {
                let rgba = img.to_rgba8();
                let (w, h) = rgba.dimensions();
                let color = egui::ColorImage::from_rgba_unmultiplied(
                    [w as usize, h as usize],
                    rgba.as_raw(),
                );
                self.gallery_texture = Some(ctx.load_texture(
                    format!("snapshot_{}", path.display()),
                    color,
                    TextureOptions::LINEAR,
                ));
                self.gallery_selected = Some(path.to_path_buf());
                self.gallery_error = None;
            }
            Err(e) => {
                self.gallery_error = Some(format!("Could not open image: {e}"));
            }
        }
    }

    fn gallery_page(&mut self, ui: &mut egui::Ui) {
        if self.page != Page::Snapshots {
            return;
        }
        let ctx = ui.ctx().clone();
        let mut choose: Option<std::path::PathBuf> = None;
        let mut refresh = false;
        ui.set_max_width(980.0);
        ui.horizontal(|ui| {
            if ui.button("Refresh").clicked() {
                refresh = true;
            }
            ui.label(
                RichText::new(format!("{} snapshot(s)", self.gallery_files.len()))
                    .small()
                    .color(Color32::from_gray(150)),
            );
        });
        ui.add_space(6.0);
        ui.separator();
        ui.add_space(6.0);
        if let Some(err) = &self.gallery_error {
            ui.colored_label(MOTION_RED, err);
        }
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.set_width(260.0);
                egui::ScrollArea::vertical()
                    .id_salt("gallery_list")
                    .max_height(420.0)
                    .show(ui, |ui| {
                        if self.gallery_files.is_empty() {
                            ui.label("No snapshots saved yet.");
                        }
                        for path in &self.gallery_files {
                            let name = path
                                .file_name()
                                .and_then(|n| n.to_str())
                                .unwrap_or("snapshot.png");
                            let selected =
                                self.gallery_selected.as_deref() == Some(path.as_path());
                            if ui.selectable_label(selected, name).clicked() {
                                choose = Some(path.clone());
                            }
                        }
                    });
            });
            ui.separator();
            ui.vertical(|ui| {
                ui.set_min_width(560.0);
                if let Some(tex) = &self.gallery_texture {
                    ui.add(egui::Image::new(tex).max_size(Vec2::new(560.0, 440.0)));
                } else {
                    ui.label("Pick a snapshot to view it.");
                }
            });
        });
        if refresh {
            self.refresh_gallery();
        }
        if let Some(path) = choose {
            self.load_gallery_image(&ctx, &path);
        }
    }

    fn refresh_recordings(&mut self) {
        self.recordings_error = None;
        let dir = paths::recordings_dir();
        let mut files: Vec<std::path::PathBuf> = std::fs::read_dir(&dir)
            .map(|rd| {
                rd.filter_map(|e| e.ok().map(|e| e.path()))
                    .filter(|p| p.is_file())
                    .collect()
            })
            .unwrap_or_default();
        files.sort_by_key(|p| {
            std::fs::metadata(p)
                .and_then(|m| m.modified())
                .ok()
        });
        files.reverse();
        self.recording_files = files;
    }

    fn recordings_page(&mut self, ui: &mut egui::Ui) {
        if self.page != Page::Recordings {
            return;
        }
        let mut refresh = false;
        let mut play: Option<std::path::PathBuf> = None;
        let mut open_folder = false;
        let mut clip_result: Option<Result<std::path::PathBuf, String>> = None;
        let mut clip_done = false;
        if let Some(rx) = &self.clip_rx {
            match rx.try_recv() {
                Ok(res) => {
                    clip_result = Some(res);
                    clip_done = true;
                }
                Err(TryRecvError::Empty) => {
                    ui.ctx().request_repaint_after(Duration::from_millis(150));
                }
                Err(TryRecvError::Disconnected) => clip_done = true,
            }
        }
        if clip_done {
            self.clip_rx = None;
            self.clip_running = false;
        }
        if let Some(res) = clip_result {
            match res {
                Ok(path) => self.set_notice(format!("Clip saved: {}", path.display())),
                Err(e) => self.recordings_error = Some(format!("Clip export failed: {e}")),
            }
        }
        ui.set_max_width(900.0);
        ui.horizontal(|ui| {
            if ui.button("Refresh").clicked() {
                refresh = true;
            }
            if ui.button("Open Folder").clicked() {
                open_folder = true;
            }
            ui.label(
                RichText::new(format!("{} file(s)", self.recording_files.len()))
                    .small()
                    .color(Color32::from_gray(150)),
            );
        });
        ui.add_space(6.0);
        ui.separator();
        ui.add_space(6.0);
        if let Some(err) = &self.recordings_error {
            ui.colored_label(MOTION_RED, err);
        }
        // Timeline: one block per recording, placed on a time bar.
        ui.label(RichText::new("Timeline").strong());
        let times: Vec<(std::path::PathBuf, chrono::DateTime<chrono::Local>)> = self
            .recording_files
            .iter()
            .filter_map(|p| {
                let modified = std::fs::metadata(p).ok()?.modified().ok()?;
                Some((p.clone(), chrono::DateTime::<chrono::Local>::from(modified)))
            })
            .collect();
        if times.is_empty() {
            ui.label(
                RichText::new("No recordings to show yet.")
                    .small()
                    .color(Color32::from_gray(150)),
            );
        } else {
            let now = chrono::Local::now();
            let earliest = times.iter().map(|(_, t)| *t).min().unwrap_or(now);
            let start = earliest - chrono::Duration::minutes(10);
            let end = now + chrono::Duration::minutes(5);
            let span = (end - start).num_seconds().max(60) as f32;
            let width = ui.available_width().min(900.0);
            let track_bg = ui.visuals().extreme_bg_color;
            let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 54.0), Sense::click());
            let block_x = |when: chrono::DateTime<chrono::Local>| {
                let frac = (((when - start).num_seconds() as f32) / span).clamp(0.0, 1.0);
                rect.min.x + 8.0 + (rect.width() - 16.0) * frac
            };
            {
                let painter = ui.painter();
                painter.rect_filled(rect, CornerRadius::same(6), track_bg);
                for i in 0..=4 {
                    let frac = i as f32 / 4.0;
                    let x = rect.min.x + 8.0 + (rect.width() - 16.0) * frac;
                    painter.line_segment(
                        [
                            egui::pos2(x, rect.min.y + 20.0),
                            egui::pos2(x, rect.max.y - 6.0),
                        ],
                        Stroke::new(1.0_f32, CARD_BORDER),
                    );
                    let t = start + chrono::Duration::seconds((span * frac) as i64);
                    painter.text(
                        egui::pos2(x, rect.min.y + 10.0),
                        Align2::CENTER_CENTER,
                        t.format("%d %b %H:%M").to_string(),
                        FontId::proportional(10.0),
                        Color32::from_gray(150),
                    );
                }
                for (path, when) in &times {
                    let x = block_x(*when);
                    let selected = self.timeline_selected.as_deref() == Some(path.as_path());
                    let block = egui::Rect::from_min_max(
                        egui::pos2(x - 5.0, rect.min.y + 24.0),
                        egui::pos2(x + 5.0, rect.max.y - 8.0),
                    );
                    painter.rect_filled(
                        block,
                        CornerRadius::same(2),
                        if selected { WARN_AMBER } else { ACCENT },
                    );
                }
            }
            if resp.clicked() {
                if let Some(pos) = resp.interact_pointer_pos() {
                    let mut best: Option<(f32, std::path::PathBuf)> = None;
                    for (path, when) in &times {
                        let d = (pos.x - block_x(*when)).abs();
                        if d <= 12.0 && best.as_ref().map(|(bd, _)| d < *bd).unwrap_or(true) {
                            best = Some((d, path.clone()));
                        }
                    }
                    if let Some((_, path)) = best {
                        self.timeline_selected = Some(path);
                    }
                }
            }
            ui.label(
                RichText::new("Click a block to pick a recording at that time.")
                    .small()
                    .color(Color32::from_gray(150)),
            );
        }
        if let Some(sel) = self.timeline_selected.clone() {
            if self.recording_files.iter().any(|p| p == &sel) {
                let name = sel
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("recording");
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("Selected: {name}")).strong());
                    if ui.button("Play Selected").clicked() {
                        play = Some(sel.clone());
                    }
                });
                ui.horizontal(|ui| {
                    ui.label("Clip start (s):");
                    ui.add(
                        egui::DragValue::new(&mut self.clip_start)
                            .range(0.0..=86400.0)
                            .speed(1.0),
                    );
                    ui.label("Length (s):");
                    ui.add(
                        egui::DragValue::new(&mut self.clip_duration)
                            .range(1.0..=3600.0)
                            .speed(1.0),
                    );
                    let label = if self.clip_running {
                        "Exporting..."
                    } else {
                        "Export Clip"
                    };
                    if ui
                        .add_enabled(!self.clip_running, egui::Button::new(label))
                        .on_hover_text("Save this part of the recording as a short MP4 clip.")
                        .clicked()
                        && self.clip_rx.is_none()
                    {
                        let start = self.clip_start.max(0.0);
                        let dur = self.clip_duration.max(1.0);
                        self.clip_rx = Some(camera::start_clip_export(sel.clone(), start, dur));
                        self.clip_running = true;
                        self.recordings_error = None;
                    }
                });
            }
        }
        ui.add_space(6.0);
        ui.separator();
        ui.add_space(6.0);
        egui::ScrollArea::vertical()
            .id_salt("recordings_list")
            .max_height(450.0)
            .show(ui, |ui| {
                if self.recording_files.is_empty() {
                    ui.label("No recordings found yet.");
                }
                for path in &self.recording_files {
                    let name = path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("recording");
                    let size = std::fs::metadata(path)
                        .map(|m| format!("{:.1} MB", m.len() as f64 / (1024.0 * 1024.0)))
                        .unwrap_or_default();
                    let selected = self.timeline_selected.as_deref() == Some(path.as_path());
                    ui.horizontal(|ui| {
                        if selected {
                            ui.label(RichText::new(name).strong().color(WARN_AMBER));
                        } else {
                            ui.label(name);
                        }
                        ui.label(
                            RichText::new(size)
                                .small()
                                .color(Color32::from_gray(150)),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.button("Play").clicked() {
                                play = Some(path.clone());
                            }
                        });
                    });
                    ui.separator();
                }
            });
        if refresh {
            self.refresh_recordings();
        }
        if open_folder {
            if let Err(e) = open_with_default(&paths::recordings_dir()) {
                self.recordings_error = Some(e);
            }
        }
        if let Some(path) = play {
            if let Err(e) = open_with_default(&path) {
                self.recordings_error = Some(e);
            }
        }
    }

    fn health_page(&mut self, ui: &mut egui::Ui) {
        if self.page != Page::Health {
            return;
        }
        let rows: Vec<(String, String, u64, u32, String, Vec<crate::db::CameraEvent>)> = self
            .cameras
            .iter()
            .map(|v| {
                let st = v.stream.status();
                let events = self
                    .db
                    .camera_events(Some(v.stream.source.id), 8)
                    .unwrap_or_default();
                (
                    v.stream.source.name.clone(),
                    format!(
                        "{}{}",
                        st.label(),
                        if st.detail().is_empty() {
                            String::new()
                        } else {
                            format!(": {}", st.detail())
                        }
                    ),
                    v.started_at.elapsed().as_secs(),
                    v.reconnects,
                    v.last_error.clone().unwrap_or_else(|| "none".to_string()),
                    events,
                )
            })
            .collect();
        ui.set_max_width(820.0);
        if rows.is_empty() {
            ui.label("No cameras configured.");
        }
        egui::ScrollArea::vertical()
            .id_salt("health_list")
            .max_height(480.0)
            .show(ui, |ui| {
                for (name, status, uptime, reconnects, last_error, events) in &rows {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(name).strong());
                        ui.label(status);
                    });
                    ui.label(
                        RichText::new(format!(
                            "Uptime: {}s   Reconnects: {}   Last error: {}",
                            uptime, reconnects, last_error
                        ))
                        .small()
                        .color(Color32::from_gray(160)),
                    );
                    if events.is_empty() {
                        ui.label(
                            RichText::new("Status history: no events yet")
                                .small()
                                .color(Color32::from_gray(130)),
                        );
                    } else {
                        ui.label(
                            RichText::new("Status history")
                                .small()
                                .strong()
                                .color(Color32::from_gray(170)),
                        );
                        for e in events {
                            ui.label(
                                RichText::new(format!("  {}  {}", e.created_at, e.event))
                                    .small()
                                    .color(Color32::from_gray(140)),
                            );
                        }
                    }
                    ui.add_space(4.0);
                    ui.separator();
                }
            });
    }

    fn schedule_window(&mut self, ctx: &egui::Context) {
        let Some(idx) = self.cameras.iter().position(|v| v.show_schedule) else {
            return;
        };
        let name = self.cameras[idx].stream.source.name.clone();
        let id = self.cameras[idx].stream.source.id;
        let mut open = true;
        let mut close = false;
        let mut changed = false;
        egui::Window::new(format!("Recording Schedule - {name}"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.set_width(360.0);
                let sch = &mut self.cameras[idx].schedule;
                if ui.checkbox(&mut sch.enabled, "Record only during this schedule").changed() {
                    changed = true;
                }
                ui.add_space(8.0);
                ui.add_enabled_ui(sch.enabled, |ui| {
                    if ui.add(egui::Slider::new(&mut sch.start_hour, 0..=23).text("Start hour")).changed() {
                        changed = true;
                    }
                    if ui.add(egui::Slider::new(&mut sch.end_hour, 0..=23).text("End hour")).changed() {
                        changed = true;
                    }
                    ui.label("Days");
                    ui.horizontal(|ui| {
                        let names = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
                        for (d, label) in names.iter().enumerate() {
                            let on = sch.days & (1 << d) != 0;
                            if ui.selectable_label(on, *label).clicked() {
                                sch.days ^= 1 << d;
                                changed = true;
                            }
                        }
                    });
                    ui.label(
                        RichText::new("If start is later than end, the window crosses midnight.")
                            .small()
                            .color(Color32::from_gray(150)),
                    );
                });
                ui.add_space(8.0);
                if ui.button("Close").clicked() {
                    close = true;
                }
            });
        if changed {
            let sch = self.cameras[idx].schedule;
            self.cameras[idx].stream.set_schedule(sch);
            let _ = self.db.set_setting(&format!("schedule_{id}"), &sch.encode());
        }
        if !open || close {
            self.cameras[idx].show_schedule = false;
        }
    }

    fn ptz_window(&mut self, ctx: &egui::Context) {
        let Some(idx) = self.cameras.iter().position(|v| v.show_ptz) else {
            return;
        };
        let name = self.cameras[idx].stream.source.name.clone();
        let ptz_url = self.cameras[idx].ptz_url.clone();
        let mut open = true;
        let mut close = false;
        let mut action: Option<&'static str> = None;
        egui::Window::new(format!("PTZ - {name}"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.set_width(240.0);
                ui.label("Move the camera:");
                ui.add_space(8.0);
                ui.vertical_centered(|ui| {
                    if ui.add_sized([70.0, 30.0], egui::Button::new("Up")).clicked() {
                        action = Some("up");
                    }
                    ui.horizontal(|ui| {
                        if ui.add_sized([70.0, 30.0], egui::Button::new("Left")).clicked() {
                            action = Some("left");
                        }
                        if ui.add_sized([70.0, 30.0], egui::Button::new("Right")).clicked() {
                            action = Some("right");
                        }
                    });
                    if ui.add_sized([70.0, 30.0], egui::Button::new("Down")).clicked() {
                        action = Some("down");
                    }
                });
                ui.add_space(8.0);
                if ui.button("Close").clicked() {
                    close = true;
                }
            });
        if let Some(act) = action {
            match send_ptz(&ptz_url, act) {
                Ok(()) => self.set_notice(format!("PTZ command '{act}' sent to '{name}'.")),
                Err(e) => self.set_notice(format!("PTZ command failed: {e}")),
            }
            if let Some(s) = &self.session {
                let _ = self.db.log_action(
                    &s.user.username,
                    "ptz",
                    &format!("Sent PTZ '{act}' to '{name}'"),
                );
            }
        }
        if !open || close {
            self.cameras[idx].show_ptz = false;
        }
    }

    fn motion_zone_window(&mut self, ctx: &egui::Context) {
        let Some(idx) = self.cameras.iter().position(|v| v.show_zone) else {
            return;
        };
        let name = self.cameras[idx].stream.source.name.clone();
        let mut open = true;
        let mut close = false;
        let mut reset = false;
        egui::Window::new(format!("Motion Zone - {name}"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.set_width(360.0);
                ui.label("Select the part of the image used for motion detection.");
                ui.add_space(8.0);
                let z = &mut self.cameras[idx].zone;
                ui.add(egui::Slider::new(&mut z[0], 0.0..=0.95).text("Left"));
                ui.add(egui::Slider::new(&mut z[1], 0.0..=0.95).text("Top"));
                ui.add(egui::Slider::new(&mut z[2], 0.05..=1.0).text("Right"));
                ui.add(egui::Slider::new(&mut z[3], 0.05..=1.0).text("Bottom"));
                if z[2] <= z[0] {
                    z[2] = (z[0] + 0.05).min(1.0);
                }
                if z[3] <= z[1] {
                    z[3] = (z[1] + 0.05).min(1.0);
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button("Full Frame").clicked() {
                        reset = true;
                    }
                    if ui.button("Close").clicked() {
                        close = true;
                    }
                });
            });
        if reset {
            self.cameras[idx].zone = [0.0, 0.0, 1.0, 1.0];
        }
        if !open || close {
            self.cameras[idx].show_zone = false;
        }
    }

    fn try_add_user(&mut self) {
        let username = self.new_user_name.trim().to_string();
        if let Err(e) = auth::validate_username(&username) {
            self.new_user_error = Some(e);
            return;
        }
        if let Err(e) = auth::validate_password(&self.new_user_pass) {
            self.new_user_error = Some(e);
            return;
        }
        let role = match self.new_user_role {
            Role::Admin => {
                self.new_user_error =
                    Some("Only Operator and Viewer accounts can be created here.".to_string());
                return;
            }
            r => r,
        };
        match self.db.find_user(&username) {
            Ok(Some(_)) => {
                self.new_user_error = Some(format!("Username '{username}' already exists."));
                return;
            }
            Err(e) => {
                self.new_user_error = Some(format!("Database error: {e}"));
                return;
            }
            Ok(None) => {}
        }
        let hash = match auth::hash_password(&self.new_user_pass) {
            Ok(h) => h,
            Err(e) => {
                self.new_user_error = Some(e);
                return;
            }
        };
        match self.db.create_user(&username, &hash, role) {
            Ok(user) => {
                let actor = self
                    .session
                    .as_ref()
                    .map(|s| s.user.username.clone())
                    .unwrap_or_else(|| "system".to_string());
                let _ = self.db.log_action(
                    &actor,
                    "user_create",
                    &format!("Created {} account '{}'", user.role, user.username),
                );
                self.new_user_name.clear();
                self.new_user_pass.clear();
                self.new_user_error = None;
                self.set_notice(format!(
                    "Created {} account '{}'.",
                    user.role, user.username
                ));
            }
            Err(e) => self.new_user_error = Some(format!("Could not create user: {e}")),
        }
    }

    // -----------------------------------------------------------------------
    // Add camera dialog (Admin only)
    // -----------------------------------------------------------------------

    fn add_camera_window(&mut self, ctx: &egui::Context) {
        if !self.show_add {
            return;
        }
        if let Some(rx) = &self.discover_rx {
            match rx.try_recv() {
                Ok(list) => {
                    self.discovered = list;
                    self.discover_rx = None;
                }
                Err(TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(150));
                }
                Err(TryRecvError::Disconnected) => {
                    self.discover_rx = None;
                }
            }
        }
        if let Some(rx) = &self.test_rx {
            match rx.try_recv() {
                Ok(res) => {
                    self.test_result = Some(res);
                    self.test_rx = None;
                }
                Err(TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(100));
                }
                Err(TryRecvError::Disconnected) => {
                    self.test_rx = None;
                }
            }
        }
        let mut open = true;
        let mut submit = false;
        let mut cancel = false;
        let mut start_test = false;
        let mut start_discover = false;
        let mut use_url: Option<String> = None;
        let editing = self.editing_camera.is_some();

        egui::Window::new(if editing { "Edit Camera" } else { "Add Camera" })
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.set_width(400.0);

                ui.label("Name");
                ui.add(
                    egui::TextEdit::singleline(&mut self.add_name)
                        .desired_width(f32::INFINITY)
                        .hint_text("Front Door"),
                );

                ui.add_space(8.0);
                ui.label("Group (optional)");
                ui.add(
                    egui::TextEdit::singleline(&mut self.add_group)
                        .desired_width(f32::INFINITY)
                        .hint_text("Ungrouped"),
                );

                ui.add_space(8.0);
                ui.label("Source type");
                ui.horizontal(|ui| {
                    ui.selectable_value(
                        &mut self.add_kind,
                        CameraKind::TestPattern,
                        "Test Pattern",
                    );
                    ui.selectable_value(&mut self.add_kind, CameraKind::Rtsp, "RTSP URL");
                    ui.selectable_value(&mut self.add_kind, CameraKind::VideoFile, "Video File");
                });

                ui.add_space(8.0);
                match self.add_kind {
                    CameraKind::TestPattern => {
                        ui.label(
                            RichText::new(
                                "Built-in simulated feed. No camera and no ffmpeg needed.",
                            )
                            .small()
                            .color(Color32::from_gray(150)),
                        );
                    }
                    CameraKind::Rtsp => {
                        ui.label("RTSP URL");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.add_source)
                                .desired_width(f32::INFINITY)
                                .hint_text("rtsp://user:pass@192.168.1.50:554/stream1"),
                        );
                        ui.label(
                            RichText::new(
                                "Decoded with ffmpeg. The URL is stored in the local database.",
                            )
                            .small()
                            .color(Color32::from_gray(150)),
                        );
                        ui.add_space(6.0);
                        if ui.button("Discover Cameras").clicked() {
                            start_discover = true;
                        }
                        if self.discover_rx.is_some() {
                            ui.label(RichText::new("Scanning local network...").color(WARN_AMBER));
                        }
                        for url in &self.discovered {
                            ui.horizontal(|ui| {
                                ui.label(url);
                                if ui.button("Use").clicked() {
                                    use_url = Some(url.clone());
                                }
                            });
                        }
                    }
                    CameraKind::VideoFile => {
                        ui.label("Video file path");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.add_source)
                                .desired_width(f32::INFINITY)
                                .hint_text("C:/videos/sample.mp4"),
                        );
                        ui.label(
                            RichText::new(
                                "Decoded with ffmpeg. The file should exist on this computer.",
                            )
                            .small()
                            .color(Color32::from_gray(150)),
                        );
                    }
                }

                ui.add_space(8.0);
                ui.label("PTZ command URL (optional)");
                ui.add(
                    egui::TextEdit::singleline(&mut self.add_ptz_url)
                        .desired_width(f32::INFINITY)
                        .hint_text("http://192.168.1.50/ptz?action={action}"),
                );
                ui.label(
                    RichText::new("Use {action} as the place for left, right, up or down.")
                        .small()
                        .color(Color32::from_gray(150)),
                );
                if self.add_kind != CameraKind::TestPattern {
                    ui.add_space(8.0);
                    if ui.button("Test Connection").clicked() {
                        start_test = true;
                    }
                }
                if self.test_rx.is_some() {
                    ui.label(RichText::new("Testing connection...").color(WARN_AMBER));
                }
                if let Some(res) = &self.test_result {
                    match res {
                        Ok(msg) => ui.colored_label(OK_GREEN, msg),
                        Err(msg) => ui.colored_label(MOTION_RED, msg),
                    };
                }

                if let Some(err) = &self.add_error {
                    ui.add_space(8.0);
                    ui.colored_label(MOTION_RED, err);
                }

                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    let label = if editing {
                        "Save Changes"
                    } else {
                        "Add Camera"
                    };
                    let primary = egui::Button::new(RichText::new(label).strong())
                        .fill(Color32::from_rgb(38, 96, 160));
                    if ui.add_sized([130.0, 28.0], primary).clicked() {
                        submit = true;
                    }
                    if ui
                        .add_sized([90.0, 28.0], egui::Button::new("Cancel"))
                        .clicked()
                    {
                        cancel = true;
                    }
                });
            });

        if start_discover {
            self.discovered.clear();
            self.discover_rx = Some(discovery::start_scan());
        }
        if let Some(url) = use_url {
            self.add_source = url;
        }
        if start_test {
            let source = self.add_source.trim().to_string();
            if self.add_kind != CameraKind::TestPattern && source.is_empty() {
                self.test_result = Some(Err("Enter a source URL or file path first.".to_string()));
            } else {
                self.test_result = None;
                self.test_rx = Some(camera::start_connection_test(self.add_kind, source));
            }
        }
        if cancel {
            open = false;
        }
        if submit {
            self.try_add_camera(&mut open);
        }
        if !open {
            self.show_add = false;
            self.add_error = None;
            self.editing_camera = None;
        }
    }

    fn try_add_camera(&mut self, open: &mut bool) {
        let typed_name = self.add_name.trim().to_string();
        let name = if typed_name.is_empty() {
            if self.add_kind == CameraKind::TestPattern {
                format!("Test Pattern {}", self.cameras.len() + 1)
            } else {
                format!("Camera {}", self.cameras.len() + 1)
            }
        } else {
            typed_name
        };
        let source = self.add_source.trim().to_string();

        if self.add_kind != CameraKind::TestPattern {
            if source.is_empty() {
                self.add_error = Some("Enter a source URL or file path.".to_string());
                return;
            }
        }
        if self.add_kind == CameraKind::Rtsp
            && !(source.starts_with("rtsp://") || source.starts_with("rtsps://"))
        {
            self.add_error = Some("RTSP sources must start with rtsp:// or rtsps://".to_string());
            return;
        }
        if self.editing_camera.is_none() && self.cameras.len() >= 16 {
            self.add_error = Some("At most 16 cameras can be shown at once.".to_string());
            return;
        }

        let stored = match self.add_kind {
            CameraKind::TestPattern => format!("test-pattern://{}", name),
            CameraKind::Rtsp | CameraKind::VideoFile => source,
        };
        let ptz_url = self.add_ptz_url.trim().to_string();
        let group = normalize_group(&self.add_group);

        // Edit an existing camera: save it and restart its stream.
        if let Some(id) = self.editing_camera {
            match self.db.update_camera(id, &name, self.add_kind, &stored, &ptz_url) {
                Ok(()) => {
                    if let Some(pos) = self.cameras.iter().position(|v| v.stream.source.id == id) {
                        let stream = CameraStream::spawn(
                            CameraSource {
                                id,
                                name: name.clone(),
                                kind: self.add_kind,
                                source: stored.clone(),
                            },
                            self.rt_handle(),
                        );
                        stream.set_record_format(self.record_format);
                        stream.set_filename_template(&self.filename_template);
                        stream.set_split(self.split_minutes, self.split_mb);
                        let start_on = self
                            .db
                            .setting(&format!("start_on_launch_{id}"))
                            .ok()
                            .flatten()
                            .map(|v| v != "0")
                            .unwrap_or(true);
                        stream.set_enabled(start_on);
                        let mut view = CameraView::new(stream);
                        view.start_on_launch = start_on;
                        view.ptz_url = ptz_url.clone();
                        view.group = group.clone();
                        self.cameras[pos] = view;
                        let _ = self.db.set_setting(&format!("group_{id}"), &group);
                    }
                    let actor = self
                        .session
                        .as_ref()
                        .map(|s| s.user.username.clone())
                        .unwrap_or_else(|| "system".to_string());
                    let _ = self
                        .db
                        .log_action(&actor, "camera_edit", &format!("Saved camera '{name}'"));
                    self.add_name.clear();
                    self.add_group.clear();
                    self.add_source.clear();
                    self.add_ptz_url.clear();
                    self.add_error = None;
                    self.editing_camera = None;
                    *open = false;
                    self.set_notice(format!("Saved camera '{name}'."));
                }
                Err(e) => self.add_error = Some(format!("Database error: {e}")),
            }
            return;
        }

        match self.db.add_camera(&name, self.add_kind, &stored, &ptz_url) {
            Ok(rec) => {
                let stream = CameraStream::spawn(
                    CameraSource {
                        id: rec.id,
                        name: rec.name.clone(),
                        kind: rec.kind,
                        source: rec.source,
                    },
                    self.rt_handle(),
                );
                stream.set_record_format(self.record_format);
                stream.set_filename_template(&self.filename_template);
                stream.set_split(self.split_minutes, self.split_mb);
                let mut view = CameraView::new(stream);
                view.ptz_url = rec.ptz_url.clone();
                view.group = group.clone();
                self.cameras.push(view);
                let _ = self.db.set_setting(&format!("group_{}", rec.id), &group);
                let actor = self
                    .session
                    .as_ref()
                    .map(|s| s.user.username.clone())
                    .unwrap_or_else(|| "system".to_string());
                let _ = self
                    .db
                    .log_action(&actor, "camera_add", &format!("Added camera '{}'", rec.name));
                self.add_name.clear();
                self.add_group.clear();
                self.add_source.clear();
                self.add_ptz_url.clear();
                self.add_error = None;
                *open = false;
                self.set_notice(format!("Added camera '{}'.", rec.name));
            }
            Err(e) => self.add_error = Some(format!("Database error: {e}")),
        }
    }

    fn audit_page(&mut self, ui: &mut egui::Ui, role: Role) {
        if self.page != Page::Audit || !role.can_manage_cameras() {
            return;
        }
        ui.set_max_width(980.0);
        ui.label(
            RichText::new("Latest 200 actions")
                .small()
                .color(Color32::from_gray(150)),
        );
        ui.add_space(6.0);
        match self.db.audit_entries(200) {
            Ok(entries) => {
                egui::ScrollArea::vertical()
                    .max_height(450.0)
                    .show(ui, |ui| {
                        for e in entries {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(&e.created_at).monospace().small());
                                ui.label(RichText::new(&e.username).strong());
                                ui.label(RichText::new(&e.action).color(ACCENT));
                                ui.label(&e.detail);
                            });
                        }
                    });
            }
            Err(e) => {
                ui.colored_label(MOTION_RED, format!("Could not load audit log: {e}"));
            }
        }
    }

}

impl Drop for RustWatchApp {
    fn drop(&mut self) {
        // Stop camera workers before the Tokio runtime drops, so the window
        // can close at once even when streams or ffmpeg children are active.
        self.web_view = None;
        self.cameras.clear();
        if let Some(rt) = self.rt.take() {
            rt.shutdown_timeout(Duration::from_secs(2));
        }
    }
}

impl eframe::App for RustWatchApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if self.maximize_pending {
            self.maximize_pending = false;
            ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(true));
        }
        self.poll_update(ctx);
        self.poll_integrity(ctx);
        match self.screen {
            Screen::Setup => self.ui_setup(ctx),
            Screen::Login => self.ui_login(ctx),
            Screen::Dashboard => self.ui_dashboard(ctx),
        }
        self.integrity_popup(ctx);
    }
}

// ---------------------------------------------------------------------------
// Small helpers
// ---------------------------------------------------------------------------

/// Best guess of this computer's local network address.
fn local_ip() -> Option<std::net::IpAddr> {
    let sock = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    sock.connect("8.8.8.8:80").ok()?;
    sock.local_addr().ok().map(|a| a.ip())
}

fn normalize_group(s: &str) -> String {
    let t = s.trim();
    if t.is_empty() {
        "Ungrouped".to_string()
    } else {
        t.chars().take(32).collect()
    }
}

fn nav_item(ui: &mut egui::Ui, page: &mut Page, target: Page) {
    let selected = *page == target;
    let mut text = RichText::new(target.title()).size(15.0);
    if selected {
        text = text.strong().color(ACCENT);
    }
    let button = egui::Button::new(text)
        .fill(if selected {
            ui.visuals().widgets.inactive.bg_fill
        } else {
            Color32::TRANSPARENT
        })
        .stroke(if selected {
            Stroke::new(1.0_f32, ACCENT)
        } else {
            Stroke::NONE
        })
        .min_size(Vec2::new(ui.available_width(), 32.0));
    if ui.add(button).clicked() {
        *page = target;
    }
}

fn window_button(ui: &mut egui::Ui, glyph: WinGlyph, tip: &str) -> bool {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(36.0, 26.0), Sense::click());
    let hovered = resp.hovered();
    let bg = if hovered {
        match glyph {
            WinGlyph::Close => Color32::from_rgb(190, 52, 52),
            _ => ui.visuals().widgets.hovered.bg_fill,
        }
    } else {
        Color32::TRANSPARENT
    };
    let color = if hovered && matches!(glyph, WinGlyph::Close) {
        Color32::WHITE
    } else {
        ui.visuals().text_color()
    };
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(4), bg);
    let c = rect.center();
    let stroke = Stroke::new(1.4_f32, color);
    let r = 4.5_f32;
    match glyph {
        WinGlyph::Minimize => {
            painter.line_segment(
                [
                    egui::pos2(c.x - r - 1.0, c.y),
                    egui::pos2(c.x + r + 1.0, c.y),
                ],
                stroke,
            );
        }
        WinGlyph::Maximize => {
            painter.rect_stroke(
                egui::Rect::from_center_size(c, Vec2::new(9.0, 9.0)),
                CornerRadius::same(0),
                stroke,
                egui::StrokeKind::Inside,
            );
        }
        WinGlyph::Close => {
            painter.line_segment(
                [egui::pos2(c.x - r, c.y - r), egui::pos2(c.x + r, c.y + r)],
                stroke,
            );
            painter.line_segment(
                [egui::pos2(c.x + r, c.y - r), egui::pos2(c.x - r, c.y + r)],
                stroke,
            );
        }
    }
    resp.on_hover_text(tip).clicked()
}

/// Invisible resize strips on the window edges for the borderless window.
fn window_resize_edges(ctx: &egui::Context) {
    use egui::ResizeDirection as D;
    let s = ctx.screen_rect();
    if s.width() < 200.0 || s.height() < 200.0 {
        return;
    }
    let t = 5.0_f32;
    let c = 10.0_f32;
    let rects: [(D, egui::Rect); 8] = [
        (
            D::North,
            egui::Rect::from_min_max(
                egui::pos2(s.min.x + c, s.min.y),
                egui::pos2(s.max.x - c, s.min.y + t),
            ),
        ),
        (
            D::South,
            egui::Rect::from_min_max(
                egui::pos2(s.min.x + c, s.max.y - t),
                egui::pos2(s.max.x - c, s.max.y),
            ),
        ),
        (
            D::West,
            egui::Rect::from_min_max(
                egui::pos2(s.min.x, s.min.y + c),
                egui::pos2(s.min.x + t, s.max.y - c),
            ),
        ),
        (
            D::East,
            egui::Rect::from_min_max(
                egui::pos2(s.max.x - t, s.min.y + c),
                egui::pos2(s.max.x, s.max.y - c),
            ),
        ),
        (D::NorthWest, egui::Rect::from_min_size(s.min, Vec2::splat(c))),
        (
            D::NorthEast,
            egui::Rect::from_min_max(
                egui::pos2(s.max.x - c, s.min.y),
                egui::pos2(s.max.x, s.min.y + c),
            ),
        ),
        (
            D::SouthWest,
            egui::Rect::from_min_max(
                egui::pos2(s.min.x, s.max.y - c),
                egui::pos2(s.min.x + c, s.max.y),
            ),
        ),
        (
            D::SouthEast,
            egui::Rect::from_min_max(
                egui::pos2(s.max.x - c, s.max.y - c),
                s.max,
            ),
        ),
    ];
    for (i, (dir, rect)) in rects.into_iter().enumerate() {
        let id = egui::Id::new(("rw_resize_edge", i));
        let resp = egui::Area::new(id)
            .order(egui::Order::Foreground)
            .fixed_pos(rect.min)
            .show(ctx, |ui| {
                ui.allocate_exact_size(rect.size(), Sense::click_and_drag()).1
            })
            .inner;
        if resp.drag_started() {
            ctx.send_viewport_cmd(egui::ViewportCommand::BeginResize(dir));
        }
    }
}

fn form_field(
    ui: &mut egui::Ui,
    label: &str,
    value: &mut String,
    password: bool,
) -> egui::Response {
    ui.label(label);
    ui.add(
        egui::TextEdit::singleline(value)
            .password(password)
            .desired_width(f32::INFINITY)
            .hint_text(label),
    )
}

fn send_ptz(url: &str, action: &str) -> Result<(), String> {
    let final_url = if url.contains("{action}") {
        url.replace("{action}", action)
    } else if url.contains('?') {
        format!("{url}&action={action}")
    } else {
        format!("{url}?action={action}")
    };
    let rest = final_url
        .strip_prefix("http://")
        .ok_or_else(|| "Only http:// PTZ URLs are supported.".to_string())?;
    let (host_port, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let addr = if host_port.contains(':') {
        host_port.to_string()
    } else {
        format!("{host_port}:80")
    };
    let mut stream = std::net::TcpStream::connect(&addr)
        .map_err(|e| format!("Could not connect to {addr}: {e}"))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let request = format!(
        "GET {path} HTTP/1.1\r\nHost: {host_port}\r\nConnection: close\r\n\r\n"
    );
    stream
        .write_all(request.as_bytes())
        .map_err(|e| format!("Could not send PTZ command: {e}"))?;
    let mut response = String::new();
    let _ = stream.read_to_string(&mut response);
    if let Some(code) = response
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
    {
        if !code.starts_with('2') && !code.starts_with('3') {
            return Err(format!("Camera returned HTTP {code}."));
        }
    }
    Ok(())
}

fn start_update_check() -> Receiver<Option<String>> {
    let (tx, rx) = std::sync::mpsc::channel();
    let _ = std::thread::Builder::new()
        .name("rustwatch-update".into())
        .spawn(move || {
            let result = fetch_latest_release().and_then(|tag| {
                let current = env!("CARGO_PKG_VERSION");
                if version_is_newer(&tag, current) {
                    Some(format!(
                        "New RustWatch release available: {tag} (you have v{current})"
                    ))
                } else {
                    None
                }
            });
            let _ = tx.send(result);
        });
    rx
}

fn fetch_latest_release() -> Option<String> {
    let out = std::process::Command::new("curl")
        .args([
            "-s",
            "-L",
            "--max-time",
            "8",
            "-H",
            "User-Agent: RustWatch",
            "https://api.github.com/repos/svteam-India/RustWatch/releases?per_page=1",
        ])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let body = String::from_utf8_lossy(&out.stdout);
    let key = "\"tag_name\":";
    let start = body.find(key)? + key.len();
    let rest = body[start..].trim_start();
    let rest = rest.strip_prefix('"')?;
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

fn version_is_newer(tag: &str, current: &str) -> bool {
    fn parse(s: &str) -> (u32, u32, u32, Option<String>) {
        let s = s.trim().trim_start_matches('v');
        let (core, pre) = match s.split_once('-') {
            Some((c, p)) => (c, Some(p.to_string())),
            None => (s, None),
        };
        let mut nums = core.split('.').map(|x| x.parse::<u32>().unwrap_or(0));
        (
            nums.next().unwrap_or(0),
            nums.next().unwrap_or(0),
            nums.next().unwrap_or(0),
            pre,
        )
    }
    let a = parse(tag);
    let b = parse(current);
    if (a.0, a.1, a.2) != (b.0, b.1, b.2) {
        return (a.0, a.1, a.2) > (b.0, b.1, b.2);
    }
    match (&a.3, &b.3) {
        (_, None) => false,
        (None, Some(_)) => true,
        (Some(x), Some(y)) => x > y,
    }
}

/// Send a motion message to Discord, Telegram and email when configured.
/// Runs on a background thread so the UI never waits on the network.
fn send_remote_alerts(cfg: AlertConfig, camera_name: &str) {
    if !cfg.any() {
        return;
    }
    let name = camera_name.to_string();
    let _ = std::thread::Builder::new()
        .name("rustwatch-alerts".into())
        .spawn(move || {
            let text = format!(
                "RustWatch motion alert: motion detected on '{name}' at {}",
                chrono::Local::now().format("%Y-%m-%d %H:%M:%S")
            );
            // Discord webhook
            let discord = cfg.discord.trim();
            if !discord.is_empty() {
                let json = format!(
                    "{{\"content\":\"{}\"}}",
                    text.replace('\\', "\\\\").replace('"', "\\\"")
                );
                let _ = std::process::Command::new("curl")
                    .args([
                        "-s",
                        "-m",
                        "8",
                        "-H",
                        "Content-Type: application/json",
                        "-X",
                        "POST",
                        "-d",
                        &json,
                        discord,
                    ])
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .status();
            }
            // Telegram bot
            let token = cfg.tg_token.trim();
            let chat = cfg.tg_chat.trim();
            if !token.is_empty() && !chat.is_empty() {
                let url = format!("https://api.telegram.org/bot{token}/sendMessage");
                let chat_field = format!("chat_id={chat}");
                let text_field = format!("text={text}");
                let _ = std::process::Command::new("curl")
                    .args([
                        "-s",
                        "-m",
                        "8",
                        "-X",
                        "POST",
                        "--data-urlencode",
                        &chat_field,
                        "--data-urlencode",
                        &text_field,
                        &url,
                    ])
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .status();
            }
            // Email through curl SMTP
            let smtp = cfg.smtp_url.trim();
            let to = cfg.email_to.trim();
            if !smtp.is_empty() && !to.is_empty() {
                let user = cfg.smtp_user.trim();
                let pass = cfg.smtp_pass.trim();
                let from = if user.contains('@') {
                    user.to_string()
                } else {
                    to.to_string()
                };
                let mut cmd = std::process::Command::new("curl");
                cmd.args(["-s", "-m", "15"]);
                if !user.is_empty() {
                    let cred = if pass.is_empty() {
                        user.to_string()
                    } else {
                        format!("{user}:{pass}")
                    };
                    cmd.args(["--user", &cred]);
                }
                cmd.args(["--mail-from", &from, "--mail-rcpt", to, "-T", "-", smtp])
                    .stdin(std::process::Stdio::piped())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null());
                if let Ok(mut child) = cmd.spawn() {
                    if let Some(mut stdin) = child.stdin.take() {
                        use std::io::Write;
                        let msg = format!(
                            "From: {from}\r\nTo: {to}\r\nSubject: RustWatch motion alert\r\n\r\n{text}\r\n"
                        );
                        let _ = stdin.write_all(msg.as_bytes());
                    }
                    let _ = child.wait();
                }
            }
        });
}

fn send_motion_alert(camera_name: &str) {
    let name = camera_name.to_string();
    let _ = std::thread::Builder::new()
        .name("rustwatch-notify".into())
        .spawn(move || {
            let _ = notify_rust::Notification::new()
                .summary("RustWatch motion alert")
                .body(&format!("Motion detected on '{name}'"))
                .show();
        });
}

fn open_with_default(path: &std::path::Path) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("cmd")
            .args(["/C", "start", ""])
            .arg(path)
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("Could not open {}: {e}", path.display()))
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(path)
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("Could not open {}: {e}", path.display()))
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        std::process::Command::new("xdg-open")
            .arg(path)
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("Could not open {}: {e}", path.display()))
    }
}

/// Fit a rectangle with the given aspect ratio inside `outer`, centered.
fn fit_rect(outer: egui::Rect, aspect: f32) -> egui::Rect {
    let mut w = outer.width();
    let mut h = w / aspect;
    if h > outer.height() {
        h = outer.height();
        w = h * aspect;
    }
    egui::Rect::from_center_size(outer.center(), Vec2::new(w, h))
}

#[cfg(test)]
#[path = "selftest.rs"]
mod selftest;
