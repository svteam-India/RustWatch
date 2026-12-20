# Contributing to RustWatch

Thank you for your interest in RustWatch. Bug reports, fixes, documentation and small improvements are all welcome.

Read the [Code of Conduct](CODE_OF_CONDUCT.md) first. It applies to every issue, pull request and discussion. For security bugs, do not open a public issue. Follow [SECURITY.md](SECURITY.md) instead.

## Report a bug

1. Search the existing issues first.
2. Open a new issue with:
   - What you did and what you expected.
   - What happened instead. Copy the message on the camera tile, for example `Reconnecting... (reason)`.
   - Your Windows version, the RustWatch version, and your ffmpeg version (`ffmpeg -version`).
   - The camera type: Test Pattern, RTSP URL, or video file.
3. Remove passwords and private network names from logs, screenshots and RTSP URLs before you post them.

## Ask for a feature

Open an issue and describe the problem you want to solve, not only the solution. Small, focused ideas are easier to discuss.

## Set up a development machine

You need:

- Rust stable from [rustup.rs](https://rustup.rs/).
- `ffmpeg` on `PATH` for RTSP URLs, video files and recording. The Test Pattern source and snapshots work without it.
- For release builds: Windows for the Windows packages and Linux (Ubuntu) for the Linux package. The release workflows run on GitHub Actions.

Commands:

```bash
cargo run                         # start the app
cargo check                       # type check
cargo test -- --test-threads=1    # run the tests
cargo fmt                         # format the code
cargo clippy                      # lints, if installed
```

Run the tests with `--test-threads=1`. The tests share the snapshots and recordings folders and open a local test server, so they must not run in parallel.

Optional live RTSP test: `selftest_live_rtsp_stream` is skipped unless you give it a stream URL:

```bash
RUSTWATCH_RTSP_TEST_URL=rtsp://127.0.0.1:8554/test cargo test selftest_live_rtsp_stream -- --nocapture
```

## Project layout

| File | Purpose |
| --- | --- |
| `src/main.rs` | Starts the Tokio runtime, copies an old database, opens the window |
| `src/auth.rs` | Argon2 hashing, password rules, auto-lock constant |
| `src/db.rs` | SQLite schema, users, roles, camera records |
| `src/camera.rs` | Camera workers, ffmpeg reader, recording, snapshots, motion helpers |
| `src/paths.rs` | Data folder (next to the exe), database, snapshots, recordings, legacy database copy |
| `src/ui.rs` | Screens, camera tiles, dialogs, keyboard and layout |
| `src/selftest.rs` | Headless tests that drive the real UI functions |
| `.github/workflows/release-windows-x86_x64.yml` | Builds the Windows x64 zip with `ffmpeg.exe` and adds it to the release |
| `.github/workflows/windows-arm64.yml` | Builds the Windows ARM64 zip with `ffmpeg.exe` and adds it to the release |
| `.github/workflows/release-linux-x64.yml` | Builds the Linux x64 archive with `ffmpeg` and adds it to the release |

Runtime files (`rustwatch.db`, `snapshots/`, `recordings/`) are ignored by git. Never commit them, camera passwords, or tokens.

## Make a change

1. Fork the repository and create a branch from `main`, for example `fix/rtsp-udp`.
2. Keep each change small and focused. Update `README.md` or another document when behaviour changes.
3. Add or change a test in `src/selftest.rs` when you change logic that a test can cover.
4. Run `cargo fmt`, `cargo check` and `cargo test -- --test-threads=1`.
5. Check the app in a real window when you change the UI. Say in the pull request what you saw.
6. Open a pull request that explains what changed and why. Link the issue if there is one.

## Style

- Use `cargo fmt` defaults.
- Prefer simple, direct code and short comments that say why.
- Keep user-visible text short and clear. Do not use jargon in the UI.
- Do not add a new dependency without a good reason. Say why in the pull request.

## Commit messages

Write a short first line in the imperative mood, then a body that lists what changed and why. Example:

```text
Fix RTSP stream stall on cameras that drop frames

- Try UDP first, fall back to TCP when no video arrives
- Stop ffmpeg when a stream stops sending frames
```

## Releases

Maintainers publish releases with three GitHub Actions workflows: **Release Windows x64**, **Release Windows ARM64** and **Release Linux x64**. Push a tag `v<version>` that matches `Cargo.toml` to start all three, or run one workflow by hand and type a version. Each workflow builds the program, adds `ffmpeg`, packs its file (`RustWatch_<version>_windows_x64.zip`, `RustWatch_<version>_windows_arm64.zip` or `RustWatch_<version>_linux_x64.tar.gz`) and adds it to the same GitHub release. A version with a suffix such as `0.1.0-BETA` is marked as a pre-release.

## License

RustWatch is released under the MIT License (see `LICENSE`). By contributing, you agree that your work is released under the same license.
