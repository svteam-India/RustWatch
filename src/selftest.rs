//! Temporary headless self-test. Runs the app logic without a window.
//! Run with: cargo test -- --test-threads=1 --nocapture

use super::*;
use std::path::{Path, PathBuf};

fn test_rt() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
}

fn temp_db(tag: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!(
        "rustwatch_selftest_{tag}_{}.db",
        std::process::id()
    ));
    cleanup_db(&p);
    p
}

fn cleanup_db(path: &Path) {
    for suffix in ["", "-wal", "-shm"] {
        let mut s = path.as_os_str().to_owned();
        s.push(suffix);
        let _ = std::fs::remove_file(PathBuf::from(s));
    }
}

fn test_app(db_path: &Path) -> RustWatchApp {
    let rt = test_rt();
    let db = Database::open(db_path).unwrap();
    let screen = if db.user_count().unwrap() == 0 {
        Screen::Setup
    } else {
        Screen::Login
    };
    RustWatchApp {
        db,
        rt: Some(rt),
        screen,
        session: None,
        layout: GridLayout::Two,
        cameras: Vec::new(),
        notice: None,
        logo_texture: None,
        dark_theme: true,
        filename_template: "{camera}_{datetime}".into(),
        split_minutes: 0,
        split_mb: 0,
        alerts: AlertConfig::default(),
        web_enabled: false,
        web_port: 8088,
        web_view: None,
        web_error: None,
        web_last_update: Instant::now(),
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
        maximize_pending: false,
        page: Page::Cameras,
        maximized: false,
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
        update_rx: None,
        update_msg: None,
        new_user_name: String::new(),
        new_user_pass: String::new(),
        new_user_role: Role::Viewer,
        new_user_error: None,
        integrity_rx: None,
        integrity_report: None,
        integrity_ok_at: None,
        integrity_dismissed: false,
    }
}

#[test]
fn selftest_auth_and_users_panel() {
    let db_path = temp_db("auth");
    let mut app = test_app(&db_path);
    assert_eq!(app.screen, Screen::Setup);

    // First-time setup
    app.form_user = "admin".into();
    app.form_pass = "admin-pass".into();
    app.form_pass2 = "admin-pass".into();
    app.submit_setup();
    assert_eq!(
        app.screen,
        Screen::Dashboard,
        "setup should log in: {:?}",
        app.form_error
    );
    assert_eq!(app.session.as_ref().unwrap().user.role, Role::Admin);
    println!("SELFTEST: setup created admin and entered dashboard");

    // Users panel: create Operator
    app.page = Page::Users;
    app.new_user_name = "op1".into();
    app.new_user_pass = "op1-pass".into();
    app.new_user_role = Role::Operator;
    app.try_add_user();
    assert!(
        app.new_user_error.is_none(),
        "operator error: {:?}",
        app.new_user_error
    );
    assert!(app.new_user_name.is_empty());

    // Duplicate rejected
    app.new_user_name = "op1".into();
    app.new_user_pass = "other-pass".into();
    app.new_user_role = Role::Viewer;
    app.try_add_user();
    assert!(app
        .new_user_error
        .as_deref()
        .unwrap_or("")
        .contains("already exists"));
    println!("SELFTEST: duplicate rejected: {:?}", app.new_user_error);

    // Admin role rejected
    app.new_user_name = "root2".into();
    app.new_user_pass = "root2-pass".into();
    app.new_user_role = Role::Admin;
    app.try_add_user();
    assert!(app.new_user_error.is_some());
    assert!(app.db.find_user("root2").unwrap().is_none());

    // Short password rejected
    app.new_user_name = "view1".into();
    app.new_user_pass = "123".into();
    app.new_user_role = Role::Viewer;
    app.try_add_user();
    assert!(app.new_user_error.is_some());
    assert!(app.db.find_user("view1").unwrap().is_none());

    // Viewer accepted
    app.new_user_pass = "view1-pass".into();
    app.try_add_user();
    assert!(
        app.new_user_error.is_none(),
        "viewer error: {:?}",
        app.new_user_error
    );

    let users = app.db.users().unwrap();
    let names: Vec<(String, Role)> = users.iter().map(|u| (u.username.clone(), u.role)).collect();
    assert_eq!(names.len(), 3);
    assert_eq!(names[0], ("admin".to_string(), Role::Admin));
    assert_eq!(names[1], ("op1".to_string(), Role::Operator));
    assert_eq!(names[2], ("view1".to_string(), Role::Viewer));
    println!("SELFTEST: users list = {:?}", names);

    // Lock screen, wrong password
    app.lock_session(None);
    assert_eq!(app.screen, Screen::Login);
    assert!(app.session.is_none());
    assert_eq!(app.page, Page::Cameras);

    app.form_user = "op1".into();
    app.form_pass = "bad-pass".into();
    app.submit_login();
    assert_eq!(app.screen, Screen::Login);
    assert!(app.form_error.is_some());
    println!("SELFTEST: wrong password rejected: {:?}", app.form_error);

    // Operator login
    app.form_user = "op1".into();
    app.form_pass = "op1-pass".into();
    app.submit_login();
    assert_eq!(app.screen, Screen::Dashboard);
    let role = app.session.as_ref().unwrap().user.role;
    assert_eq!(role, Role::Operator);
    assert!(role.can_operate());
    assert!(!role.can_manage_cameras());
    println!(
        "SELFTEST: operator login ok, can_operate={} can_manage={}",
        role.can_operate(),
        role.can_manage_cameras()
    );

    // Viewer login
    app.lock_session(None);
    app.form_user = "view1".into();
    app.form_pass = "view1-pass".into();
    app.submit_login();
    let role = app.session.as_ref().unwrap().user.role;
    assert_eq!(role, Role::Viewer);
    assert!(!role.can_operate());
    assert!(!role.can_manage_cameras());
    println!(
        "SELFTEST: viewer login ok, can_operate={}",
        role.can_operate()
    );

    // Auto-lock after 5 minutes idle
    app.session.as_mut().unwrap().last_activity =
        Instant::now() - Duration::from_secs(auth::AUTO_LOCK_SECS + 1);
    app.check_auto_lock(&egui::Context::default());
    assert_eq!(app.screen, Screen::Login);
    assert!(app.session.is_none());
    println!("SELFTEST: auto-lock message = {:?}", app.info_msg);

    drop(app);
    cleanup_db(&db_path);
}

#[test]
fn selftest_camera_grid_snapshot_recording_motion() {
    let db_path = temp_db("cam");
    let mut app = test_app(&db_path);
    app.form_user = "admin".into();
    app.form_pass = "admin-pass".into();
    app.form_pass2 = "admin-pass".into();
    app.submit_setup();
    assert_eq!(app.screen, Screen::Dashboard);

    // Add Test Pattern camera (no name given -> default name)
    app.add_kind = CameraKind::TestPattern;
    app.add_name = String::new();
    let mut open = true;
    app.try_add_camera(&mut open);
    assert!(!open, "add error: {:?}", app.add_error);
    assert_eq!(app.cameras.len(), 1);
    let cam_name = app.cameras[0].stream.source.name.clone();
    println!("SELFTEST: added camera '{cam_name}'");

    // Run the same motion logic the tile uses, for about 2 seconds.
    app.cameras[0].motion_enabled = true;
    let threshold = app.cameras[0].threshold;
    let mut frames_seen = 0u32;
    let mut max_diff = 0.0f32;
    let mut motion_hits = 0u32;
    let mut badge_seen = false;
    let mut last_seq = None;
    let mut size_ok = true;
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(2) {
        if let Some(frame) = app.cameras[0].stream.latest_frame() {
            if last_seq != Some(frame.seq) {
                last_seq = Some(frame.seq);
                frames_seen += 1;
                if frame.width != 640 || frame.height != 360 || frame.rgb.len() != 640 * 360 * 3 {
                    size_ok = false;
                }
                let gray = camera::downsample_gray(&frame.rgb, frame.width, frame.height);
                if let Some(prev) = &app.cameras[0].prev_gray {
                    let score = camera::motion_score(prev, &gray);
                    app.cameras[0].diff = score;
                    if score > max_diff {
                        max_diff = score;
                    }
                    if score > threshold {
                        motion_hits += 1;
                        app.cameras[0].last_motion = Some(Instant::now());
                    }
                }
                app.cameras[0].prev_gray = Some(gray);
                if app.cameras[0].motion_active() {
                    badge_seen = true;
                }
            }
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    let status = app.cameras[0].stream.status();
    let motion_active = app.cameras[0].motion_active();
    println!(
        "SELFTEST: test pattern status={status:?} frames={frames_seen} size_ok={size_ok} max_diff={max_diff:.2} threshold={threshold} motion_hits={motion_hits} badge_seen={badge_seen} badge_active_at_end={motion_active}"
    );
    assert_eq!(status, StreamStatus::Connected);
    assert!(size_ok);
    assert!(frames_seen > 10, "too few frames: {frames_seen}");
    assert!(max_diff > 0.0, "motion score is always zero");
    assert!(
        motion_hits > 0,
        "motion badge never triggers with default threshold {threshold}"
    );
    assert!(badge_seen, "motion badge was never active");

    // Snapshot
    let frame = app.cameras[0]
        .stream
        .latest_frame()
        .expect("no frame for snapshot");
    let snap = camera::save_snapshot(&cam_name, &frame, false).unwrap();
    let snap_size = std::fs::metadata(&snap).unwrap().len();
    println!(
        "SELFTEST: snapshot {} ({} bytes)",
        snap.display(),
        snap_size
    );
    assert!(snap_size > 1000);
    assert!(
        snap.starts_with(crate::paths::snapshots_dir()),
        "snapshot not saved in the data folder: {}",
        snap.display()
    );
    let _ = std::fs::remove_file(&snap);
    let _ = std::fs::remove_dir(crate::paths::snapshots_dir());

    // Recording: one video file per recording. Default format is MKV; then MP4.
    let rec_dir = crate::paths::recordings_dir();
    let rec_existed = rec_dir.exists();
    for fmt in [RecordFormat::Mkv, RecordFormat::Mp4] {
        let before: Vec<PathBuf> = std::fs::read_dir(&rec_dir)
            .map(|rd| rd.filter_map(|e| e.ok().map(|e| e.path())).collect())
            .unwrap_or_default();
        app.cameras[0].stream.set_record_format(fmt);
        app.cameras[0].stream.set_recording(true);
        assert!(app.cameras[0].stream.is_recording());
        std::thread::sleep(Duration::from_millis(1000));
        app.cameras[0].stream.set_recording(false);

        // Wait for the new file, then for ffmpeg to finish writing it.
        let mut new_files = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            new_files = std::fs::read_dir(&rec_dir)
                .map(|rd| {
                    rd.filter_map(|e| e.ok().map(|e| e.path()))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default()
                .into_iter()
                .filter(|p| !before.contains(p))
                .collect();
            if !new_files.is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(30));
        }
        assert_eq!(
            new_files.len(),
            1,
            "expected one recording file for {fmt:?}, got {new_files:?}"
        );
        let path = new_files[0].clone();
        assert!(
            path.is_file(),
            "recording is not a single file: {}",
            path.display()
        );
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
        assert_eq!(ext, fmt.ext(), "wrong recording extension");
        let safe_prefix: String = cam_name
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect::<String>()
            .trim_matches('_')
            .to_string();
        assert!(
            path.file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .starts_with(&safe_prefix),
            "file name should start with the camera name: {}",
            path.display()
        );

        let mut bytes = Vec::new();
        let mut header_ok = false;
        let deadline = Instant::now() + Duration::from_secs(6);
        while Instant::now() < deadline {
            bytes = std::fs::read(&path).unwrap_or_default();
            if bytes.len() > 2000 {
                header_ok = match fmt {
                    RecordFormat::Mkv => bytes.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]),
                    RecordFormat::Mp4 => bytes.len() > 12 && &bytes[4..8] == b"ftyp",
                };
                if header_ok {
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        println!(
            "SELFTEST: recorded {} ({} bytes) header_ok={header_ok}",
            path.display(),
            bytes.len()
        );
        assert!(
            header_ok,
            "recording is not a valid {} file: {}",
            fmt.ext(),
            path.display()
        );
        let _ = std::fs::remove_file(&path);
    }
    if !rec_existed {
        let _ = std::fs::remove_dir(&rec_dir);
    }

    // Lock clears cameras
    app.lock_session(Some("Screen locked.".into()));
    assert!(app.cameras.is_empty());
    assert_eq!(app.screen, Screen::Login);
    println!("SELFTEST: lock cleared cameras and returned to login");

    drop(app);
    cleanup_db(&db_path);
}

#[test]
fn selftest_video_file_playback() {
    let dir = std::env::temp_dir().join(format!("rustwatch_video_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("sample.mp4");

    let make = std::process::Command::new("ffmpeg")
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "testsrc=size=640x360:rate=15",
            "-t",
            "2",
            "-pix_fmt",
            "yuv420p",
        ])
        .arg(&file)
        .status()
        .expect("could not run ffmpeg");
    assert!(make.success(), "ffmpeg could not make test video");

    let rt = test_rt();
    let stream = CameraStream::spawn(
        CameraSource {
            id: 9001,
            name: "Video Test".into(),
            kind: CameraKind::VideoFile,
            source: file.to_string_lossy().to_string(),
        },
        rt.handle(),
    );

    // Wait for Connected + first frame.
    let deadline = Instant::now() + Duration::from_secs(6);
    let mut first: Option<(u64, Vec<u8>, StreamStatus)> = None;
    while Instant::now() < deadline {
        if let Some(f) = stream.latest_frame() {
            let st = stream.status();
            if st == StreamStatus::Connected {
                first = Some((f.seq, f.rgb.clone(), st));
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let (seq0, rgb0, st0) = first.expect("video file did not connect");
    let non_blank = rgb0.iter().any(|&b| b != 0);
    println!(
        "SELFTEST: video file status={st0:?} first_seq={seq0} size={} non_blank={non_blank}",
        rgb0.len()
    );
    assert_eq!(rgb0.len(), 640 * 360 * 3);
    assert!(non_blank, "first video frame is blank");

    // Frames should keep advancing for about 1 second.
    let mut seqs = vec![seq0];
    let mut prev_rgb = rgb0.clone();
    let mut motion_scores = Vec::new();
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs(1) {
        if let Some(f) = stream.latest_frame() {
            if Some(&f.seq) != seqs.last() {
                seqs.push(f.seq);
                let a = camera::downsample_gray(&prev_rgb, 640, 360);
                let b = camera::downsample_gray(&f.rgb, 640, 360);
                motion_scores.push(camera::motion_score(&a, &b));
                prev_rgb = f.rgb.clone();
            }
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    let max_motion = motion_scores.iter().cloned().fold(0.0f32, f32::max);
    println!(
        "SELFTEST: video file frames advanced to seq {:?} (count {}), max motion score {:.2}",
        seqs.last(),
        seqs.len(),
        max_motion
    );
    assert!(seqs.len() > 5, "frames did not advance: {:?}", seqs);

    // Wait for the 2s file to end and loop: seq must restart below the last one,
    // and the stream must become Connected again.
    let mut last_seq = *seqs.last().unwrap();
    let deadline = Instant::now() + Duration::from_secs(6);
    let mut restarted = false;
    while Instant::now() < deadline {
        if let Some(f) = stream.latest_frame() {
            if f.seq < last_seq {
                restarted = true;
                break;
            }
            last_seq = f.seq;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(restarted, "video file did not loop after the end");
    let deadline = Instant::now() + Duration::from_secs(4);
    let mut resumed = false;
    while Instant::now() < deadline {
        if stream.status() == StreamStatus::Connected && stream.latest_frame().is_some() {
            resumed = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    println!(
        "SELFTEST: video file loop restarted={restarted} resumed_connected={resumed} status={:?}",
        stream.status()
    );
    assert!(resumed, "stream did not reconnect after loop");

    drop(stream);
    drop(rt);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn selftest_camera_edit_and_delete() {
    let db_path = temp_db("editcam");
    let mut app = test_app(&db_path);
    app.form_user = "admin".into();
    app.form_pass = "admin-pass".into();
    app.form_pass2 = "admin-pass".into();
    app.submit_setup();
    assert_eq!(app.screen, Screen::Dashboard);

    app.add_kind = CameraKind::TestPattern;
    app.add_name = "Cam A".into();
    let mut open = true;
    app.try_add_camera(&mut open);
    assert!(!open, "add error: {:?}", app.add_error);
    let id = app.cameras[0].stream.source.id;

    // Edit: new name and type, same as the Edit button prefill.
    app.editing_camera = Some(id);
    app.add_name = "Front Door".into();
    app.add_kind = CameraKind::TestPattern;
    app.add_source = String::new();
    app.show_add = true;
    let mut open = true;
    app.try_add_camera(&mut open);
    assert!(!open, "edit error: {:?}", app.add_error);
    assert!(app.editing_camera.is_none());
    assert_eq!(app.cameras.len(), 1);
    assert_eq!(
        app.cameras[0].stream.source.id, id,
        "edit must keep the camera id"
    );
    assert_eq!(app.cameras[0].stream.source.name, "Front Door");
    let list = app.db.cameras().unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].name, "Front Door");
    assert_eq!(list[0].source, "test-pattern://Front Door");
    println!(
        "SELFTEST: camera edited to '{}' (db: {})",
        app.cameras[0].stream.source.name, list[0].source
    );

    // Edited stream must still deliver frames.
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut got_frame = false;
    while Instant::now() < deadline {
        if app.cameras[0].stream.latest_frame().is_some()
            && app.cameras[0].stream.status() == StreamStatus::Connected
        {
            got_frame = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    assert!(got_frame, "edited camera produced no frames");

    // Bad edit is rejected and leaves the camera unchanged.
    app.editing_camera = Some(id);
    app.add_name = "Bad".into();
    app.add_kind = CameraKind::Rtsp;
    app.add_source = "http://not-rtsp".into();
    let mut open = true;
    app.try_add_camera(&mut open);
    assert!(open, "bad edit should keep the dialog open");
    assert!(app.add_error.is_some());
    assert_eq!(app.cameras[0].stream.source.name, "Front Door");
    println!("SELFTEST: bad edit rejected: {:?}", app.add_error);
    // Cancel the dialog.
    app.show_add = false;
    app.editing_camera = None;
    app.add_error = None;

    // Edit to RTSP: stored as typed, stream restarts as RTSP.
    app.editing_camera = Some(id);
    app.add_name = "Gate".into();
    app.add_kind = CameraKind::Rtsp;
    app.add_source = "rtsp://127.0.0.1:1/gate".into();
    let mut open = true;
    app.try_add_camera(&mut open);
    assert!(!open, "rtsp edit error: {:?}", app.add_error);
    assert_eq!(app.cameras[0].stream.source.kind, CameraKind::Rtsp);
    assert_eq!(
        app.cameras[0].stream.source.source,
        "rtsp://127.0.0.1:1/gate"
    );
    let saved = app.db.cameras().unwrap();
    assert_eq!(saved[0].kind, CameraKind::Rtsp);
    assert_eq!(saved[0].source, "rtsp://127.0.0.1:1/gate");
    println!("SELFTEST: camera edited to RTSP '{}'", saved[0].source);

    // Delete after confirmation removes the row and the DB record.
    app.confirm_delete = Some(id);
    app.delete_camera(id);
    assert!(app.cameras.is_empty());
    assert!(app.db.cameras().unwrap().is_empty());
    app.lock_session(None);
    assert!(app.editing_camera.is_none());
    assert!(app.confirm_delete.is_none());
    println!(
        "SELFTEST: camera delete removed row and db record; edit/confirm state cleared on lock"
    );

    drop(app);
    cleanup_db(&db_path);
}

/// Find the center of the first text shape with this exact text.
fn find_text_center(shapes: &[egui::epaint::ClippedShape], text: &str) -> Option<egui::Pos2> {
    fn walk(shape: &egui::Shape, text: &str) -> Option<egui::Pos2> {
        match shape {
            egui::Shape::Text(t) => {
                if t.galley.text() == text {
                    Some(t.pos + t.galley.size() / 2.0)
                } else {
                    None
                }
            }
            egui::Shape::Vec(v) => v.iter().find_map(|s| walk(s, text)),
            _ => None,
        }
    }
    shapes.iter().find_map(|c| walk(&c.shape, text))
}

#[test]
fn selftest_data_paths_live_next_to_exe() {
    let exe = std::env::current_exe().unwrap();
    let exe_dir = exe.parent().unwrap().to_path_buf();
    let dir = crate::paths::data_dir();
    let rec = crate::paths::recordings_dir();
    println!(
        "SELFTEST: data dir = {} (exe dir = {})",
        dir.display(),
        exe_dir.display()
    );
    assert_eq!(crate::paths::db_path(), dir.join("rustwatch.db"));
    assert_eq!(crate::paths::snapshots_dir(), dir.join("snapshots"));
    assert_eq!(crate::paths::recordings_dir(), dir.join("recordings"));
    if std::env::var_os("RUSTWATCH_DATA_DIR").is_none()
        && crate::paths::is_writable_for_test(&exe_dir)
    {
        assert_eq!(
            dir, exe_dir,
            "data must be stored in the folder that holds the exe"
        );
    }
    // No data folder is created in the current (source) folder.
    let cwd_db = std::env::current_dir().unwrap().join("rustwatch.db");
    assert_ne!(rec.join("rustwatch.db"), cwd_db);

    // ffmpeg: use the copy next to the program first, then fall back to PATH.
    assert_eq!(crate::paths::program_dir(), exe_dir);
    let prog = camera::ffmpeg_program();
    let bundled = exe_dir.join(if cfg!(windows) {
        "ffmpeg.exe"
    } else {
        "ffmpeg"
    });
    println!(
        "SELFTEST: ffmpeg program = {:?} (bundled next to exe = {})",
        prog,
        bundled.is_file()
    );
    if bundled.is_file() {
        assert_eq!(std::path::PathBuf::from(&prog), bundled);
    } else {
        assert_eq!(
            prog,
            std::ffi::OsString::from("ffmpeg"),
            "without a bundled ffmpeg the app must fall back to ffmpeg on PATH"
        );
    }
    println!("SELFTEST: db, snapshots and recordings resolve inside the exe folder, not the current folder");
}

#[test]
fn selftest_live_rtsp_stream() {
    let Ok(url) = std::env::var("RUSTWATCH_RTSP_TEST_URL") else {
        println!("SELFTEST: live RTSP test skipped (set RUSTWATCH_RTSP_TEST_URL to run it)");
        return;
    };
    let rt = test_rt();
    let stream = CameraStream::spawn(
        CameraSource {
            id: 9200,
            name: "RTSP Live".into(),
            kind: CameraKind::Rtsp,
            source: url.clone(),
        },
        rt.handle(),
    );
    let deadline = Instant::now() + Duration::from_secs(12);
    let mut first_seq = None;
    while Instant::now() < deadline {
        if let Some(f) = stream.latest_frame() {
            if stream.status() == StreamStatus::Connected {
                first_seq = Some(f.seq);
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    let status = stream.status();
    println!("SELFTEST: live RTSP url={url} status={status:?} first_seq={first_seq:?}");
    assert!(
        first_seq.is_some(),
        "live RTSP stream gave no frames: {status:?}"
    );

    let mut last_seq = first_seq.unwrap();
    let start = Instant::now();
    let mut advanced = 0;
    while start.elapsed() < Duration::from_millis(1500) {
        if let Some(f) = stream.latest_frame() {
            if f.seq != last_seq {
                advanced += 1;
                last_seq = f.seq;
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    println!("SELFTEST: live RTSP frames advanced={advanced} last_seq={last_seq}");
    assert!(advanced >= 5, "live RTSP frames stopped: {advanced}");
    drop(stream);
}

#[test]
fn selftest_stall_watchdog_rules() {
    use camera::frame_stall;
    let s = Duration::from_secs;
    let ms = Duration::from_millis;
    // RTSP after first frame: restart after 4 s without frames.
    assert!(!frame_stall(CameraKind::Rtsp, true, ms(3900)));
    assert!(frame_stall(CameraKind::Rtsp, true, s(4)));
    // RTSP before first frame: wait up to 15 s for the connection.
    assert!(!frame_stall(CameraKind::Rtsp, false, s(9)));
    assert!(frame_stall(CameraKind::Rtsp, false, s(15)));
    // Video file: longer limit for slow or low-frame-rate files.
    assert!(!frame_stall(CameraKind::VideoFile, true, s(7)));
    assert!(frame_stall(CameraKind::VideoFile, true, s(8)));
    println!("SELFTEST: stall limits rtsp=4s video=8s connect=15s ok");
}

#[test]
fn selftest_tile_layout_positions() {
    let db_path = temp_db("layout");
    let mut app = test_app(&db_path);
    app.form_user = "admin".into();
    app.form_pass = "admin-pass".into();
    app.form_pass2 = "admin-pass".into();
    app.submit_setup();
    app.add_kind = CameraKind::TestPattern;
    app.add_name = "Front Door".into();
    let mut open = true;
    app.try_add_camera(&mut open);
    assert!(!open, "add error: {:?}", app.add_error);

    let ctx = egui::Context::default();
    let screen = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1600.0, 900.0));
    let _ = ctx.run(
        egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        },
        |ctx| app.ui_dashboard(ctx),
    );
    // Second frame: sizes are known, layout is stable.
    let out = ctx.run(
        egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        },
        |ctx| app.ui_dashboard(ctx),
    );

    let pos =
        |t: &str| find_text_center(&out.shapes, t).unwrap_or_else(|| panic!("text not drawn: {t}"));
    let name = pos("Front Door");
    let snapshot = pos("Snapshot");
    let record = pos("Record");
    let edit = pos("Edit");
    let delete = pos("Delete");
    let motion = pos("Motion");
    let lock = pos("Lock Screen");
    let add = pos("+ Add Camera");
    let users = pos("Users");
    println!(
        "SELFTEST: tile layout name={name:?} snapshot={snapshot:?} record={record:?} edit={edit:?} delete={delete:?} motion={motion:?} | topbar add={add:?} users={users:?} lock={lock:?}"
    );

    // Tile content must stack vertically, not sit on one line.
    assert!(
        snapshot.y > name.y + 20.0,
        "buttons are not below the camera header"
    );
    assert!(
        motion.y > snapshot.y + 10.0,
        "motion row is not below the buttons"
    );
    // Button row: Snapshot, Record on the left; Edit, Delete on the right edge.
    assert!(
        (record.y - snapshot.y).abs() < 3.0,
        "Record is not on the Snapshot row"
    );
    assert!(
        (edit.y - snapshot.y).abs() < 3.0,
        "Edit is not on the button row"
    );
    assert!(
        (delete.y - snapshot.y).abs() < 3.0,
        "Delete is not on the button row"
    );
    assert!(record.x > snapshot.x + 80.0, "Record overlaps Snapshot");
    assert!(edit.x > record.x + 80.0, "Edit overlaps Record");
    assert!(delete.x > edit.x + 60.0, "Delete overlaps Edit");
    // Tile 1 ends at about half of the main area (2x2 grid, sidebar on the left).
    assert!(
        delete.x < 900.0,
        "Delete is outside the first tile: {delete:?}"
    );
    // New layout: sidebar on the left holds Users and Lock Screen; the cameras
    // toolbar with + Add Camera sits in the main content area.
    assert!(
        users.x < 200.0 && lock.x < 200.0 && add.x > 200.0,
        "sidebar/cameras toolbar position is wrong: add={add:?} users={users:?} lock={lock:?}"
    );

    // Recording format selector: MKV default, MP4 selectable, set on the stream.
    let mkv = pos("MKV");
    let mp4 = pos("MP4");
    assert!(
        mp4.x > mkv.x + 20.0 && (mp4.y - mkv.y).abs() < 3.0,
        "MKV/MP4 options not side by side: mkv={mkv:?} mp4={mp4:?}"
    );
    assert_eq!(
        app.record_format,
        RecordFormat::Mkv,
        "MKV must be the default"
    );
    assert_eq!(app.cameras[0].stream.record_format(), RecordFormat::Mkv);
    app.record_format = RecordFormat::Mp4;
    app.show_format_help = true;
    // First frame opens the window, second frame paints its content.
    let _ = ctx.run(
        egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        },
        |ctx| app.ui_dashboard(ctx),
    );
    let out = ctx.run(
        egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        },
        |ctx| app.ui_dashboard(ctx),
    );
    assert_eq!(
        app.cameras[0].stream.record_format(),
        RecordFormat::Mp4,
        "format change did not reach the camera stream"
    );
    for text in ["Pros", "Cons", "Use MKV", "Use MP4", "Close"] {
        assert!(
            find_text_center(&out.shapes, text).is_some(),
            "format help window is missing: {text}"
        );
    }
    let pros_count = {
        fn count(shape: &egui::Shape, text: &str) -> usize {
            match shape {
                egui::Shape::Text(t) => usize::from(t.galley.text() == text),
                egui::Shape::Vec(v) => v.iter().map(|s| count(s, text)).sum(),
                _ => 0,
            }
        }
        out.shapes
            .iter()
            .map(|c| count(&c.shape, "Pros"))
            .sum::<usize>()
    };
    assert_eq!(pros_count, 2, "expected a Pros list for both MKV and MP4");
    app.show_format_help = false;
    println!("SELFTEST: format selector MKV/MP4 side by side; help window lists pros and cons for both; stream format switches to MP4");

    drop(app);
    cleanup_db(&db_path);
}

#[test]
fn selftest_delete_needs_confirmation() {
    let db_path = temp_db("confirm");
    let mut app = test_app(&db_path);
    app.form_user = "admin".into();
    app.form_pass = "admin-pass".into();
    app.form_pass2 = "admin-pass".into();
    app.submit_setup();
    assert_eq!(app.screen, Screen::Dashboard);
    app.add_kind = CameraKind::TestPattern;
    app.add_name = "Front Door".into();
    let mut open = true;
    app.try_add_camera(&mut open);
    assert!(!open, "add error: {:?}", app.add_error);
    let id = app.cameras[0].stream.source.id;

    // Simulate real mouse clicks on the dashboard at 1600x900.
    let ctx = egui::Context::default();
    let screen = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1600.0, 900.0));
    let mut clock = 0.0f64;
    let mut run = |app: &mut RustWatchApp, events: Vec<egui::Event>| -> egui::FullOutput {
        clock += 0.05;
        let input = egui::RawInput {
            screen_rect: Some(screen),
            time: Some(clock),
            events,
            ..Default::default()
        };
        ctx.run(input, |ctx| app.ui_dashboard(ctx))
    };
    let click = |app: &mut RustWatchApp,
                 pos: egui::Pos2,
                 run: &mut dyn FnMut(&mut RustWatchApp, Vec<egui::Event>) -> egui::FullOutput|
     -> egui::FullOutput {
        let _ = run(app, vec![egui::Event::PointerMoved(pos)]);
        let _ = run(
            app,
            vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        run(
            app,
            vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        )
    };

    // Settle layout, then click the tile's Delete button once.
    let out = run(&mut app, vec![]);
    let del_pos = find_text_center(&out.shapes, "Delete").expect("Delete button not drawn");
    println!("SELFTEST: tile Delete button at {del_pos:?}");
    let _ = click(&mut app, del_pos, &mut run);

    // One click must NOT delete: camera stays, dialog waits for confirmation.
    assert_eq!(app.cameras.len(), 1, "one click deleted the camera");
    assert_eq!(app.db.cameras().unwrap().len(), 1);
    assert_eq!(app.confirm_delete, Some(id));
    let out = run(&mut app, vec![]);
    let confirm_pos = find_text_center(&out.shapes, "Confirm Delete")
        .expect("confirmation dialog with Confirm Delete button not drawn");
    assert!(
        find_text_center(&out.shapes, "Cancel").is_some(),
        "Cancel button missing"
    );
    println!(
        "SELFTEST: one click opened confirmation dialog at {confirm_pos:?}; camera still present"
    );

    // Cancel keeps the camera.
    let _ = click(
        &mut app,
        find_text_center(&out.shapes, "Cancel").unwrap(),
        &mut run,
    );
    assert_eq!(app.cameras.len(), 1, "Cancel deleted the camera");
    assert!(app.confirm_delete.is_none());
    assert_eq!(app.db.cameras().unwrap().len(), 1);
    println!("SELFTEST: Cancel closed the dialog and kept the camera");

    // Click Delete again, then Confirm Delete -> camera is removed.
    let out = run(&mut app, vec![]);
    assert!(
        find_text_center(&out.shapes, "Confirm Delete").is_none(),
        "dialog still open after Cancel"
    );
    let del_pos = find_text_center(&out.shapes, "Delete").expect("Delete button not drawn");
    let _ = click(&mut app, del_pos, &mut run);
    let out = run(&mut app, vec![]);
    let confirm_pos = find_text_center(&out.shapes, "Confirm Delete")
        .expect("confirmation dialog not drawn on second click");

    let _ = click(&mut app, confirm_pos, &mut run);
    assert!(
        app.cameras.is_empty(),
        "Confirm Delete did not remove the camera"
    );
    assert!(
        app.db.cameras().unwrap().is_empty(),
        "Confirm Delete did not remove the db row"
    );
    assert!(app.confirm_delete.is_none());
    let notice = app.notice.clone().map(|(m, _)| m).unwrap_or_default();
    println!("SELFTEST: Confirm Delete removed camera and db row; notice = {notice:?}");

    drop(app);
    cleanup_db(&db_path);
}

#[test]
fn selftest_rtsp_failure_and_stop() {
    let rt = test_rt();

    // 1. A dead RTSP URL must report a reason quickly, not hang in Connecting.
    let stream = CameraStream::spawn(
        CameraSource {
            id: 9100,
            name: "RTSP Bad".into(),
            kind: CameraKind::Rtsp,
            source: "rtsp://127.0.0.1:1/stream".into(),
        },
        rt.handle(),
    );
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut message: Option<String> = None;
    while Instant::now() < deadline {
        match stream.status() {
            StreamStatus::Reconnecting(msg) | StreamStatus::Error(msg) => {
                message = Some(msg);
                break;
            }
            _ => {}
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    drop(stream);
    let message = message.expect("dead RTSP URL never reported an error");
    println!("SELFTEST: dead RTSP URL status message = {message:?}");
    assert!(
        !message.contains("Option not found"),
        "ffmpeg rejected an option: {message}"
    );

    // 2. A stalled RTSP server (accepts, never answers): ffmpeg waits in the
    // handshake. Dropping the stream must kill ffmpeg and close the socket.
    use std::io::Read;
    use std::sync::mpsc;
    use std::time::Duration as StdDuration;

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = mpsc::channel::<()>();
    let server = std::thread::spawn(move || {
        let accept_deadline = Instant::now() + StdDuration::from_secs(8);
        let mut sock = loop {
            match listener.accept() {
                Ok((s, _)) => break Some(s),
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    if Instant::now() > accept_deadline {
                        break None;
                    }
                    std::thread::sleep(StdDuration::from_millis(20));
                }
                Err(_) => break None,
            }
        };
        let Some(mut sock) = sock.take() else {
            return;
        };
        // On Windows an accepted socket inherits non-blocking mode.
        let _ = sock.set_nonblocking(false);
        let _ = tx.send(());
        let _ = sock.set_read_timeout(Some(StdDuration::from_secs(10)));
        let mut buf = [0u8; 256];
        loop {
            match sock.read(&mut buf) {
                Ok(0) => break,
                Ok(_) => continue,
                Err(_) => break,
            }
        }
    });

    let stream = CameraStream::spawn(
        CameraSource {
            id: 9101,
            name: "RTSP Stall".into(),
            kind: CameraKind::Rtsp,
            source: format!("rtsp://127.0.0.1:{port}/stream"),
        },
        rt.handle(),
    );
    rx.recv_timeout(StdDuration::from_secs(6))
        .expect("ffmpeg did not connect to the test server");
    std::thread::sleep(StdDuration::from_millis(300));
    let status_while_stalled = stream.status();
    let t0 = Instant::now();
    drop(stream);
    let deadline = Instant::now() + StdDuration::from_secs(3);
    while !server.is_finished() && Instant::now() < deadline {
        std::thread::sleep(StdDuration::from_millis(20));
    }
    let closed = server.is_finished();
    println!(
        "SELFTEST: stalled RTSP status={status_while_stalled:?}, socket closed after drop={closed} in {:.2}s",
        t0.elapsed().as_secs_f32()
    );
    assert_eq!(status_while_stalled, StreamStatus::Connecting);
    assert!(
        closed,
        "ffmpeg kept the RTSP connection open after the stream was dropped"
    );
    drop(rt);
}

#[test]
fn selftest_ui_screens_render() {
    let db_path = temp_db("ui");
    let mut app = test_app(&db_path);
    let ctx = egui::Context::default();

    let frame = |app: &mut RustWatchApp| -> usize {
        let out = ctx.run(egui::RawInput::default(), |ctx| match app.screen {
            Screen::Setup => app.ui_setup(ctx),
            Screen::Login => app.ui_login(ctx),
            Screen::Dashboard => app.ui_dashboard(ctx),
        });
        out.shapes.len()
    };

    // 1. First-time setup screen
    assert_eq!(app.screen, Screen::Setup);
    let n = frame(&mut app);
    println!("SELFTEST: setup screen shapes = {n}");
    assert!(n > 0, "setup screen drew nothing");

    // Finish setup through the form + submit function -> dashboard with admin
    app.form_user = "admin".into();
    app.form_pass = "admin-pass".into();
    app.form_pass2 = "admin-pass".into();
    app.submit_setup();
    assert_eq!(app.screen, Screen::Dashboard);

    // 2. Login screen (after lock)
    app.lock_session(Some("Screen locked.".into()));
    let n = frame(&mut app);
    println!("SELFTEST: login screen shapes = {n}");
    assert!(n > 0, "login screen drew nothing");
    app.form_user = "admin".into();
    app.form_pass = "admin-pass".into();
    app.submit_login();
    assert_eq!(app.screen, Screen::Dashboard);

    // 3. Users panel on the dashboard (Admin)
    app.page = Page::Users;
    let n = frame(&mut app);
    println!("SELFTEST: dashboard + users panel shapes = {n}");
    assert!(n > 0);

    // Create an Operator from the users panel, then close it
    app.new_user_name = "op2".into();
    app.new_user_pass = "op2-pass".into();
    app.new_user_role = Role::Operator;
    app.try_add_user();
    assert!(app.new_user_error.is_none(), "{:?}", app.new_user_error);
    let n = frame(&mut app);
    assert!(n > 0);
    app.page = Page::Cameras;

    // 4. Add-camera dialog
    app.show_add = true;
    let n = frame(&mut app);
    println!("SELFTEST: add-camera dialog shapes = {n}");
    assert!(n > 0);
    app.show_add = false;

    // 4b. MKV / MP4 help window with pros and cons
    app.show_format_help = true;
    let n = frame(&mut app);
    println!("SELFTEST: format help window shapes = {n}");
    assert!(n > 0, "format help window drew nothing");
    app.show_format_help = false;

    // 5. Camera grid with a Test Pattern camera, motion on
    app.add_kind = CameraKind::TestPattern;
    app.add_name = String::new();
    let mut open = true;
    app.try_add_camera(&mut open);
    assert_eq!(app.cameras.len(), 1);
    app.cameras[0].motion_enabled = true;
    let start = Instant::now();
    let mut frames = 0;
    while start.elapsed() < Duration::from_secs(1) {
        let n = frame(&mut app);
        assert!(n > 0);
        frames += 1;
        std::thread::sleep(Duration::from_millis(50));
    }
    let tex_ok = app.cameras[0].texture.is_some();
    println!(
        "SELFTEST: camera grid rendered {frames} frames, texture_created={tex_ok}, last_seq={:?}, diff={:.2}",
        app.cameras[0].last_seq, app.cameras[0].diff
    );
    assert!(tex_ok, "camera tile did not create a texture");

    // 6. Video file in the real UI loop
    let dir = std::env::temp_dir().join(format!("rustwatch_ui_video_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("sample.mp4");
    let ok = std::process::Command::new("ffmpeg")
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "testsrc=size=640x360:rate=15",
            "-t",
            "2",
            "-pix_fmt",
            "yuv420p",
        ])
        .arg(&file)
        .status()
        .expect("ffmpeg")
        .success();
    assert!(ok);
    app.add_kind = CameraKind::VideoFile;
    app.add_source = file.to_string_lossy().to_string();
    let mut open = true;
    app.try_add_camera(&mut open);
    assert_eq!(app.cameras.len(), 2);
    app.cameras[1].motion_enabled = true;
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(2) {
        let n = frame(&mut app);
        assert!(n > 0);
        std::thread::sleep(Duration::from_millis(40));
    }
    println!(
        "SELFTEST: video tile status={:?} texture_created={} last_seq={:?} diff={:.2}",
        app.cameras[1].stream.status(),
        app.cameras[1].texture.is_some(),
        app.cameras[1].last_seq,
        app.cameras[1].diff
    );
    assert_eq!(app.cameras[1].stream.status(), StreamStatus::Connected);
    assert!(
        app.cameras[1].texture.is_some(),
        "video tile did not create a texture"
    );
    assert!(
        app.cameras[1].last_seq.unwrap_or(0) > 0,
        "video tile did not advance frames"
    );

    drop(app);
    let _ = std::fs::remove_dir_all(&dir);
    cleanup_db(&db_path);
}

#[test]
fn selftest_sha256_and_tamper_popup() {
    use crate::integrity::{self, IntegrityReport, MANIFEST_NAME, WARN_WAIT_SECS};

    // Known SHA-256 test values (FIPS 180-4).
    assert_eq!(
        integrity::sha256_hex(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        integrity::sha256_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(
        integrity::sha256_hex(&vec![b'a'; 1000]),
        "41edece42d63e8d9bf515a9ba6932e1c20cbc9f5a5d134645adb5db1b9737ea3"
    );
    println!("SELFTEST: SHA-256 test values ok");

    let dir = std::env::temp_dir().join(format!("rustwatch_integrity_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("RustWatch.exe"), b"program bytes").unwrap();
    std::fs::write(dir.join("ffmpeg.exe"), b"ffmpeg bytes").unwrap();
    let h1 = integrity::sha256_file(&dir.join("RustWatch.exe")).unwrap();
    let h2 = integrity::sha256_file(&dir.join("ffmpeg.exe")).unwrap();
    let manifest = format!("{h1}  RustWatch.exe\n{h2} *ffmpeg.exe\n");
    std::fs::write(dir.join(MANIFEST_NAME), &manifest).unwrap();

    // All files match: valid, no warning.
    let report = integrity::verify_dir(&dir);
    println!("SELFTEST: integrity valid = {report:?}");
    assert!(!report.is_tampered());
    assert!(
        matches!(&report, IntegrityReport::Valid(c) if c.len() == 2 && c.iter().all(|x| x.ok()))
    );

    // No hash list (run from source): not checked, no warning.
    std::fs::remove_file(dir.join(MANIFEST_NAME)).unwrap();
    assert_eq!(integrity::verify_dir(&dir), IntegrityReport::NotChecked);

    // Changed file: tampered.
    std::fs::write(dir.join(MANIFEST_NAME), &manifest).unwrap();
    std::fs::write(dir.join("ffmpeg.exe"), b"changed ffmpeg bytes").unwrap();
    let tampered = integrity::verify_dir(&dir);
    assert!(tampered.is_tampered());
    match &tampered {
        IntegrityReport::Tampered(c) => {
            assert!(c[0].ok());
            assert!(!c[1].ok());
            assert_eq!(c[1].name, "ffmpeg.exe");
            assert_eq!(c[1].expected, h2);
            assert_ne!(c[1].actual.as_deref(), Some(h2.as_str()));
        }
        other => panic!("expected tampered, got {other:?}"),
    }
    println!("SELFTEST: changed file -> tampered: {tampered:?}");

    // Missing file: tampered with actual = None.
    std::fs::remove_file(dir.join("ffmpeg.exe")).unwrap();
    match integrity::verify_dir(&dir) {
        IntegrityReport::Tampered(c) => assert!(c[1].actual.is_none() && !c[1].ok()),
        other => panic!("expected tampered for missing file, got {other:?}"),
    }
    // Broken hash list: tampered. Path names in the list are ignored.
    std::fs::write(dir.join(MANIFEST_NAME), "not a hash list\n").unwrap();
    assert!(integrity::verify_dir(&dir).is_tampered());
    assert!(
        integrity::parse_manifest(&format!("{h1}  ../RustWatch.exe\n{h1}  sub/ffmpeg.exe\n"))
            .is_empty()
    );
    println!("SELFTEST: missing file and bad list are tampered; path names are ignored");

    // Warning window: OK stays disabled during the 10-second wait.
    fn text_starts(shapes: &[egui::epaint::ClippedShape], prefix: &str) -> bool {
        fn walk(shape: &egui::Shape, prefix: &str) -> bool {
            match shape {
                egui::Shape::Text(t) => t.galley.text().starts_with(prefix),
                egui::Shape::Vec(v) => v.iter().any(|s| walk(s, prefix)),
                _ => false,
            }
        }
        shapes.iter().any(|c| walk(&c.shape, prefix))
    }

    let db_path = temp_db("integrity");
    let mut app = test_app(&db_path);
    app.integrity_report = Some(tampered);
    app.integrity_ok_at = Some(Instant::now() + Duration::from_secs(WARN_WAIT_SECS));
    let ctx = egui::Context::default();
    let screen = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1600.0, 900.0));
    let mut clock = 0.0f64;
    let mut run = |app: &mut RustWatchApp, events: Vec<egui::Event>| -> egui::FullOutput {
        clock += 0.05;
        ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                time: Some(clock),
                events,
                ..Default::default()
            },
            |ctx| app.integrity_popup(ctx),
        )
    };
    let click = |app: &mut RustWatchApp,
                 pos: egui::Pos2,
                 run: &mut dyn FnMut(&mut RustWatchApp, Vec<egui::Event>) -> egui::FullOutput|
     -> egui::FullOutput {
        let _ = run(app, vec![egui::Event::PointerMoved(pos)]);
        let _ = run(
            app,
            vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        run(
            app,
            vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        )
    };

    let _ = run(&mut app, vec![]);
    let out = run(&mut app, vec![]);
    assert!(
        text_starts(&out.shapes, "File tampering detected"),
        "warning title missing"
    );
    assert!(
        text_starts(&out.shapes, "OK (10 s)"),
        "OK must show the countdown while disabled"
    );
    let ok_pos = find_text_center(&out.shapes, "OK (10 s)").unwrap();
    let exit_pos = find_text_center(&out.shapes, "EXIT").expect("EXIT button missing");
    println!("SELFTEST: popup ok_pos={ok_pos:?} exit_pos={exit_pos:?} (OK shows countdown)");

    // A click on the disabled OK button does nothing.
    let _ = click(&mut app, ok_pos, &mut run);
    assert!(
        !app.integrity_dismissed,
        "OK must not close the warning while disabled"
    );
    println!("SELFTEST: click on disabled OK ignored");

    // EXIT closes the window and does not dismiss the warning.
    let out_exit = click(&mut app, exit_pos, &mut run);
    let out_next = run(&mut app, vec![]);
    let closed = [&out_exit, &out_next].iter().any(|o| {
        o.viewport_output.values().any(|v| {
            v.commands
                .iter()
                .any(|c| matches!(c, egui::ViewportCommand::Close))
        })
    });
    assert!(closed, "EXIT must ask the window to close");
    assert!(!app.integrity_dismissed, "EXIT must not act like OK");
    println!("SELFTEST: EXIT sends the window close command");

    // After the 10-second wait OK is enabled and closes the warning.
    app.integrity_ok_at = Some(Instant::now() - Duration::from_secs(1));
    let out = run(&mut app, vec![]);
    let ok_pos = find_text_center(&out.shapes, "OK").expect("OK button not enabled after the wait");
    assert!(
        find_text_center(&out.shapes, "EXIT").is_some(),
        "EXIT button missing after wait"
    );
    let _ = click(&mut app, ok_pos, &mut run);
    assert!(
        app.integrity_dismissed,
        "OK click after the wait must close the warning"
    );
    let out = run(&mut app, vec![]);
    assert!(
        find_text_center(&out.shapes, "File tampering detected").is_none(),
        "warning still shown after OK"
    );
    println!("SELFTEST: OK enabled after the wait and closes the warning");

    drop(app);
    let _ = std::fs::remove_dir_all(&dir);
    cleanup_db(&db_path);
}
