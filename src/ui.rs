//! egui dashboard: first-time setup, login, camera grid, and controls.

use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, FontId, Layout, RichText, Sense, Stroke,
    TextureHandle, TextureOptions, Vec2,
};

use crate::auth;
use crate::camera::{self, CameraKind, CameraSource, CameraStream, StreamStatus};
use crate::db::{Database, Role, User};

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

#[derive(Clone, Copy, PartialEq, Eq)]
enum Screen {
    Setup,
    Login,
    Dashboard,
}

struct Session {
    user: User,
    last_activity: Instant,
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
    threshold: f32,
    prev_gray: Option<Vec<u8>>,
    diff: f32,
    last_motion: Option<Instant>,
}

impl CameraView {
    fn new(stream: CameraStream) -> Self {
        Self {
            stream,
            texture: None,
            last_seq: None,
            fps_frames: 0,
            fps_window: Instant::now(),
            fps: 0.0,
            motion_enabled: false,
            threshold: 6.0,
            prev_gray: None,
            diff: 0.0,
            last_motion: None,
        }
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
    rt: tokio::runtime::Runtime,
    screen: Screen,
    session: Option<Session>,
    layout: GridLayout,
    cameras: Vec<CameraView>,
    notice: Option<(String, Instant)>,

    // Setup / login form
    form_user: String,
    form_pass: String,
    form_pass2: String,
    form_error: Option<String>,
    info_msg: Option<String>,

    // Add camera dialog
    show_add: bool,
    add_name: String,
    add_kind: CameraKind,
    add_source: String,
    add_error: Option<String>,
}

impl RustWatchApp {
    pub fn new(cc: &eframe::CreationContext<'_>, rt: tokio::runtime::Runtime) -> Self {
        cc.egui_ctx.set_visuals(egui::Visuals::dark());

        let db = Database::open("rustwatch.db").expect("could not open rustwatch.db");
        let screen = match db.user_count() {
            Ok(0) => Screen::Setup,
            _ => Screen::Login,
        };

        Self {
            db,
            rt,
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
            add_name: String::new(),
            add_kind: CameraKind::TestPattern,
            add_source: String::new(),
            add_error: None,
        }
    }

    fn set_notice(&mut self, msg: impl Into<String>) {
        self.notice = Some((msg.into(), Instant::now()));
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
                        self.rt.handle(),
                    );
                    self.cameras.push(CameraView::new(stream));
                }
            }
            Err(e) => self.set_notice(format!("Could not load cameras: {e}")),
        }
        self.screen = Screen::Dashboard;
    }

    fn lock_session(&mut self, msg: Option<String>) {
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
        let mut submit = false;
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.with_layout(Layout::centered_and_justified(egui::Direction::TopDown), |ui| {
                egui::Frame::new()
                    .fill(CARD_BG)
                    .stroke(Stroke::new(1.0_f32, CARD_BORDER))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(24)
                    .show(ui, |ui| {
                        ui.set_width(360.0);
                        ui.vertical(|ui| {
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
                            let button = egui::Button::new(
                                RichText::new("Create Admin Account").strong(),
                            )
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
                self.set_notice(format!("Welcome, {}. You are logged in as Admin.", user.username));
                self.enter_dashboard(user);
            }
            Err(e) => self.form_error = Some(format!("Could not create user: {e}")),
        }
    }

    // -----------------------------------------------------------------------
    // Login
    // -----------------------------------------------------------------------

    fn ui_login(&mut self, ctx: &egui::Context) {
        let mut submit = false;
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.with_layout(Layout::centered_and_justified(egui::Direction::TopDown), |ui| {
                egui::Frame::new()
                    .fill(CARD_BG)
                    .stroke(Stroke::new(1.0_f32, CARD_BORDER))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(24)
                    .show(ui, |ui| {
                        ui.set_width(360.0);
                        ui.vertical(|ui| {
                            ui.label(RichText::new("RustWatch").size(28.0).strong());
                            ui.label(RichText::new("Sign in to unlock the dashboard").color(ACCENT));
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
                                RichText::new("Sessions lock automatically after 5 minutes of inactivity.")
                                    .small()
                                    .color(Color32::from_gray(140)),
                            );
                        });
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
                    self.set_notice(format!("Signed in as {} ({})", user.username, user.role));
                    self.enter_dashboard(user);
                } else {
                    self.form_pass.clear();
                    self.form_error = Some("Invalid username or password.".to_string());
                }
            }
            Ok(None) => {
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

        let mut layout = self.layout;
        let mut lock = false;
        let mut open_add = false;

        egui::TopBottomPanel::top("top_bar").show(ctx, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("RustWatch").size(20.0).strong());
                ui.separator();
                for l in [GridLayout::One, GridLayout::Two, GridLayout::Three] {
                    ui.selectable_value(&mut layout, l, l.label());
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.button("Lock Screen").clicked() {
                        lock = true;
                    }
                    ui.separator();
                    ui.label(
                        RichText::new(format!("{}  [{}]", username, role))
                            .strong()
                            .color(ACCENT),
                    );
                    if role.can_manage_cameras() {
                        ui.separator();
                        if ui.button("+ Add Camera").clicked() {
                            open_add = true;
                        }
                    }
                });
            });
            ui.add_space(4.0);
        });
        self.layout = layout;

        if open_add {
            self.show_add = true;
            self.add_error = None;
        }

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

        egui::CentralPanel::default().show(ctx, |ui| {
            let n = self.cameras.len();
            if n == 0 {
                ui.vertical_centered(|ui| {
                    ui.add_space(70.0);
                    ui.label(RichText::new("No cameras configured").size(22.0).strong());
                    ui.add_space(6.0);
                    if role.can_manage_cameras() {
                        ui.label("Click '+ Add Camera' in the top bar to add a Test Pattern, RTSP URL, or video file.");
                    } else {
                        ui.label("Ask an Admin to add camera sources.");
                    }
                });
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
                                let i = idx;
                                self.camera_tile(ui, i, Vec2::new(cell_w, cell_h));
                                idx += 1;
                            }
                        }
                    });
                    ui.add_space(spacing);
                }
            });
        });

        self.add_camera_window(ctx);

        // Keep frames, FPS counters, motion and the auto-lock timer moving.
        ctx.request_repaint_after(Duration::from_millis(16));

        if lock {
            self.lock_session(Some("Screen locked.".to_string()));
        } else if self.screen == Screen::Dashboard {
            self.check_auto_lock(ctx);
        }
    }

    fn camera_tile(&mut self, ui: &mut egui::Ui, idx: usize, size: Vec2) {
        let role = match &self.session {
            Some(s) => s.user.role,
            None => return,
        };
        let mut take_snapshot = false;
        let mut toggle_rec = false;
        let mut remove = false;

        // 1. Pull the newest frame from the channel and update FPS + motion.
        {
            let view = &mut self.cameras[idx];
            let new_frame = match view.stream.latest_frame() {
                Some(f) if view.last_seq != Some(f.seq) => Some(f),
                _ => None,
            };
            if let Some(frame) = new_frame {
                view.last_seq = Some(frame.seq);
                view.fps_frames += 1;

                if view.motion_enabled {
                    let gray = camera::downsample_gray(&frame.rgb, frame.width, frame.height);
                    if let Some(prev) = &view.prev_gray {
                        let score = camera::motion_score(prev, &gray);
                        view.diff = score;
                        if score > view.threshold {
                            view.last_motion = Some(Instant::now());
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

            let elapsed = view.fps_window.elapsed().as_secs_f32();
            if elapsed >= 1.0 {
                view.fps = view.fps_frames as f32 / elapsed;
                view.fps_frames = 0;
                view.fps_window = Instant::now();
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
                ui.set_width(size.x - 20.0);
                ui.set_min_height(size.y - 20.0);

                // --- Header: name, status dot, FPS ---
                let name = self.cameras[idx].stream.source.name.clone();
                let raw_source = self.cameras[idx].stream.source.source.clone();
                let status = self.cameras[idx].stream.status();
                let fps = self.cameras[idx].fps;

                ui.horizontal(|ui| {
                    let name_label = ui.label(RichText::new(name).strong().size(15.0));
                    if role.can_manage_cameras() {
                        name_label.on_hover_text(format!("Source: {raw_source}"));
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let color = match &status {
                            StreamStatus::Connected => OK_GREEN,
                            StreamStatus::Connecting | StreamStatus::Reconnecting(_) => WARN_AMBER,
                            StreamStatus::Error(_) => MOTION_RED,
                        };
                        let (dot_rect, _) =
                            ui.allocate_exact_size(Vec2::new(12.0, 12.0), Sense::hover());
                        ui.painter().circle_filled(dot_rect.center(), 4.5, color);
                        let status_label = ui.label(RichText::new(status.label()).color(color).small());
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
                ui.painter()
                    .rect_filled(area_rect, CornerRadius::ZERO, Color32::from_rgb(10, 11, 14));
                let img_rect = fit_rect(area_rect, 16.0 / 9.0);

                let view = &self.cameras[idx];
                match &view.texture {
                    Some(tex) => {
                        ui.painter().image(
                            tex.id(),
                            img_rect,
                            egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                            Color32::WHITE,
                        );
                    }
                    None => {
                        let msg = match view.stream.status() {
                            StreamStatus::Error(e) => format!("Stream unavailable: {e}"),
                            StreamStatus::Reconnecting(e) if !e.is_empty() => {
                                format!("Reconnecting... ({e})")
                            }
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

                // --- Controls: Snapshot / Record / Remove ---
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if role.can_operate() {
                        if ui.button("Snapshot").clicked() {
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
                        if ui.add(egui::Button::new(label).fill(fill)).clicked() {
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
                            if ui
                                .button(RichText::new("Remove").color(MOTION_RED))
                                .clicked()
                            {
                                remove = true;
                            }
                        });
                    }
                });

                // --- Motion toggle + threshold slider ---
                ui.horizontal(|ui| {
                    let view = &mut self.cameras[idx];
                    ui.checkbox(&mut view.motion_enabled, "Motion");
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
            });

        // 2. Handle actions after the tile closure ends.
        if take_snapshot {
            let name = self.cameras[idx].stream.source.name.clone();
            match self.cameras[idx].stream.latest_frame() {
                Some(frame) => match camera::save_snapshot(&name, &frame) {
                    Ok(path) => self.set_notice(format!("Snapshot saved: {}", path.display())),
                    Err(e) => self.set_notice(format!("Snapshot failed: {e}")),
                },
                None => self.set_notice("No frame available for snapshot."),
            }
        }
        if toggle_rec {
            let name = self.cameras[idx].stream.source.name.clone();
            let on = !self.cameras[idx].stream.is_recording();
            self.cameras[idx].stream.set_recording(on);
            if on {
                self.set_notice(format!(
                    "Recording started for '{name}'. Frames go to ./recordings/."
                ));
            } else {
                self.set_notice(format!("Recording stopped for '{name}'."));
            }
        }
        if remove {
            let cam = self.cameras.remove(idx);
            let name = cam.stream.source.name.clone();
            let id = cam.stream.source.id;
            drop(cam);
            if let Err(e) = self.db.remove_camera(id) {
                self.set_notice(format!("Could not remove camera from database: {e}"));
            } else {
                self.set_notice(format!("Removed camera '{name}'."));
            }
        }
    }

    // -----------------------------------------------------------------------
    // Add camera dialog (Admin only)
    // -----------------------------------------------------------------------

    fn add_camera_window(&mut self, ctx: &egui::Context) {
        if !self.show_add {
            return;
        }
        let mut open = true;
        let mut submit = false;
        let mut cancel = false;

        egui::Window::new("Add Camera")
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
                ui.label("Source type");
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut self.add_kind, CameraKind::TestPattern, "Test Pattern");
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
                            RichText::new("Decoded with ffmpeg. The URL is stored in the local database.")
                                .small()
                                .color(Color32::from_gray(150)),
                        );
                    }
                    CameraKind::VideoFile => {
                        ui.label("Video file path");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.add_source)
                                .desired_width(f32::INFINITY)
                                .hint_text("C:/videos/sample.mp4"),
                        );
                        ui.label(
                            RichText::new("Decoded with ffmpeg. The file should exist on this computer.")
                                .small()
                                .color(Color32::from_gray(150)),
                        );
                    }
                }

                if let Some(err) = &self.add_error {
                    ui.add_space(8.0);
                    ui.colored_label(MOTION_RED, err);
                }

                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    if ui.button("Add Camera").clicked() {
                        submit = true;
                    }
                    if ui.button("Cancel").clicked() {
                        cancel = true;
                    }
                });
            });

        if cancel {
            open = false;
        }
        if submit {
            self.try_add_camera(&mut open);
        }
        if !open {
            self.show_add = false;
            self.add_error = None;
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
        if self.add_kind == CameraKind::TestPattern && self.cameras.len() >= 16 {
            self.add_error = Some("At most 16 cameras can be shown at once.".to_string());
            return;
        }

        let stored = match self.add_kind {
            CameraKind::TestPattern => format!("test-pattern://{}", name),
            CameraKind::Rtsp | CameraKind::VideoFile => source,
        };

        match self.db.add_camera(&name, self.add_kind, &stored) {
            Ok(rec) => {
                let stream = CameraStream::spawn(
                    CameraSource {
                        id: rec.id,
                        name: rec.name.clone(),
                        kind: rec.kind,
                        source: rec.source,
                    },
                    self.rt.handle(),
                );
                self.cameras.push(CameraView::new(stream));
                self.add_name.clear();
                self.add_source.clear();
                self.add_error = None;
                *open = false;
                self.set_notice(format!("Added camera '{}'.", rec.name));
            }
            Err(e) => self.add_error = Some(format!("Database error: {e}")),
        }
    }
}

impl eframe::App for RustWatchApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        match self.screen {
            Screen::Setup => self.ui_setup(ctx),
            Screen::Login => self.ui_login(ctx),
            Screen::Dashboard => self.ui_dashboard(ctx),
        }
    }
}

// ---------------------------------------------------------------------------
// Small helpers
// ---------------------------------------------------------------------------

fn form_field(ui: &mut egui::Ui, label: &str, value: &mut String, password: bool) -> egui::Response {
    ui.label(label);
    ui.add(
        egui::TextEdit::singleline(value)
            .password(password)
            .desired_width(f32::INFINITY)
            .hint_text(label),
    )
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
