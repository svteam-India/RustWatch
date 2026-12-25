<img width="600" height="200" alt="RUSTWATCH" src="https://github.com/user-attachments/assets/8593114d-1696-4611-b6f1-a90720a05a3e" />


# RustWatch

[![License: PolyForm Perimeter 1.0.1](https://img.shields.io/badge/License-PolyForm%20Perimeter%201.0.1-orange.svg)](LICENSE)
[![Latest release](https://img.shields.io/github/v/release/svteam-India/RustWatch?include_prereleases&label=release)](https://github.com/svteam-India/RustWatch/releases/latest)
[![Build and Release](https://github.com/svteam-India/RustWatch/actions/workflows/release.yml/badge.svg)](https://github.com/svteam-India/RustWatch/actions/workflows/release.yml)
[![Platform: Windows x64, Windows ARM64, Linux x64, macOS ARM64](https://img.shields.io/badge/platform-Windows%20x64%20%7C%20Windows%20ARM64%20%7C%20Linux%20x64%20%7C%20macOS%20ARM64-0078D6.svg)](#download)
[![Rust 2024](https://img.shields.io/badge/Rust-2024-orange.svg)](https://www.rust-lang.org/)

A fast, lightweight desktop CCTV viewer and motion-recording dashboard built in pure Rust with egui, SQLite RBAC authentication, and multi-stream RTSP support.

## Download

Open the [latest release](https://github.com/svteam-India/RustWatch/releases/latest). All packages for a version are in the same release.

**Windows x64**

1. Download `RustWatch_<version>_windows_x64.zip` or `RustWatch_<version>_windows_x64_installer.exe`.
2. For the zip: unzip the folder. It holds `RustWatch.exe`, `ffmpeg.exe` and `SHA256SUMS.txt`. Keep all files together. For the installer: run it. It installs the app and adds an uninstaller in Windows settings.
3. Run `RustWatch.exe`.

**Windows ARM64** (Windows on ARM computers)

1. Download `RustWatch_<version>_windows_arm64.zip` or `RustWatch_<version>_windows_arm64_installer.exe`.
2. For the zip: unzip the folder. It holds `RustWatch.exe`, `ffmpeg.exe` and `SHA256SUMS.txt`. Keep all files together. For the installer: run it. It installs the app and adds an uninstaller in Windows settings.
3. Run `RustWatch.exe`.

**Linux x64**

1. Download `RustWatch_<version>_linux_x64.tar.gz`.
2. Extract it. It holds the program `RustWatch`, `ffmpeg`, `SHA256SUMS.txt`, `README.md` and `LICENSE`.
3. Start it: `./RustWatch`

**macOS (Apple Silicon)**

1. Download `RustWatch_<version>_macos_arm64.tar.gz`.
2. Extract it. It holds the program `RustWatch`, `ffmpeg`, `SHA256SUMS.txt`, `README.md` and `LICENSE`.
3. Start it: `./RustWatch`

The packages are not signed with an Apple or Microsoft developer certificate. If Windows SmartScreen or macOS Gatekeeper shows a warning, allow the app to start. On macOS, right-click `RustWatch` in Finder, click **Open**, then click **Open** again.

On Windows the app keeps its database, snapshots and recordings in the same folder as `RustWatch.exe`. On Linux and macOS it uses the program folder, or `~/.local/share/RustWatch` if that folder is read-only. See [Data written at runtime](#data-written-at-runtime).

A version with a suffix such as `0.1.0-BETA` is a pre-release. GitHub does not show it on the main releases page; open [All releases](https://github.com/svteam-India/RustWatch/releases) to find it.

## Features

- **Local RBAC login** with Argon2 password hashing and SQLite storage.
  - First launch shows a **First-Time Admin Setup** screen.
  - Later launches show a centered **login screen** before the dashboard unlocks.
  - Roles:
    | Role | Permissions |
    | ------------ | ------------------------------------------------------------ |
    | **Admin** | Everything: add/edit/delete cameras, view raw RTSP URLs, snapshots, recording |
    | **Operator** | View live feeds, take snapshots, toggle recording |
    | **Viewer** | View live feeds only |
  - **Auto-lock**: the session locks back to the login screen after 5 minutes of no input. You can also lock it manually.
- **Multi-camera grid** with `1x1`, `2x2` and `3x3` layouts.
- **Camera sources**:
  - **Test Pattern / Simulated Feed**: built in, no camera and no ffmpeg needed.
  - **RTSP URL**: decoded by an `ffmpeg` child process. The app tries UDP first (the RTSP default) and switches to TCP automatically if UDP gives no video, and back again.
  - **Local video file**: decoded by an `ffmpeg` child process.
- **Non-blocking video pipeline**: each camera runs in a Tokio task and sends the newest frame over a `watch` channel. The UI only uploads new frames to a GPU texture, so it never blocks.
- **Graceful fallback**: if `ffmpeg` is missing from `PATH` or a stream drops, the tile shows `Reconnecting` or `Error` and retries in the background.
- **Motion detection** per camera: compares consecutive grayscale frames. When the difference exceeds the threshold slider, the tile border turns red and a `MOTION` badge appears.
- **Snapshots**: saves a timestamped PNG to `./snapshots/`.
- **Recording**: writes one video file per recording to `./recordings/<camera>_<timestamp>.<ext>` with `ffmpeg` (H.264). Pick the file type in the top bar: **MKV** (default) or **MP4**. The `?` button shows the pros and cons of each type.
- **Tamper check (SHA-256)**: on start the app hashes `RustWatch` and `ffmpeg` and compares the values with `SHA256SUMS.txt` in the package. If a file was changed or is missing, a warning window opens. **OK** stays disabled for 10 seconds, then it becomes active. **EXIT** closes the app at once.
- **Live status**: per-tile FPS counter and `Connected` / `Reconnecting` indicator.

## Prerequisites

- [Rust](https://rustup.rs/) toolchain (stable). SQLite is bundled through `rusqlite`, so no system SQLite install is needed.
- **Release package**: `ffmpeg.exe` (Windows) or `ffmpeg` (Linux, macOS) is included next to the RustWatch program, so you do not install anything else. The app uses ffmpeg from its own folder first and then `ffmpeg` from `PATH`.
- **Run from source**: install [ffmpeg](https://ffmpeg.org/) on your `PATH`. You need it for RTSP URLs, local video files and recording. The Test Pattern source and snapshots work without it.

## Run

```bash
cargo run
```

For an optimized build:

```bash
cargo run --release
```

On first launch, create the Admin account. Then click **+ Add Camera**, pick **Test Pattern**, and click **Add Camera** to see a live simulated feed right away.

RTSP example: `rtsp://user:password@192.168.1.50:554/stream1`

## Project layout

| File | Purpose |
| -------------- | ------------------------------------------------------------- |
| `src/main.rs` | Starts the Tokio runtime and the eframe window |
| `src/auth.rs` | Argon2 hashing, verification, input rules, auto-lock constant |
| `src/db.rs` | SQLite schema, users and roles, camera records |
| `src/camera.rs` | Camera workers, ffmpeg reader, test pattern, motion helpers, snapshots and recording |
| `src/integrity.rs` | SHA-256 hash of the program files and the `SHA256SUMS.txt` tamper check |
| `src/ui.rs` | egui screens: setup, login, dashboard, tiles, dialogs |

## Data written at runtime

The app writes its data in the folder that holds the program (for example the folder with `rustwatch.exe`), not in the folder you start it from:

- `rustwatch.db` (plus `-wal` / `-shm` files): users and cameras
- `snapshots/`: PNG snapshots
- `recordings/`: MKV / MP4 recordings

If that folder is read-only (for example `C:\Program Files\RustWatch`), the app uses the user data folder instead: `%APPDATA%\RustWatch` on Windows, `~/.local/share/RustWatch` on Linux and macOS. Set the environment variable `RUSTWATCH_DATA_DIR` to choose another folder.

On the first start, if the data folder has no `rustwatch.db` but the current folder has one (from an older build run from source), the app copies that database to the data folder.

In the source folder, these paths are ignored by git:

- `rustwatch.db` (plus `-wal` / `-shm` files)
- `snapshots/`
- `recordings/`

## Releases (GitHub Actions)

The single workflow `.github/workflows/release.yml` has one job for each platform. All jobs add their file to the **same GitHub release** with the tag `v<version>`:

| Job | Runs on | File in the release |
| --- | --- | --- |
| `windows-x64` | `windows-latest` | `RustWatch_<version>_windows_x64.zip` and `RustWatch_<version>_windows_x64_installer.exe` (`RustWatch.exe` + `ffmpeg.exe` + `SHA256SUMS.txt`) |
| `windows-arm64` | `windows-latest` | `RustWatch_<version>_windows_arm64.zip` and `RustWatch_<version>_windows_arm64_installer.exe` (`RustWatch.exe` + `ffmpeg.exe` + `SHA256SUMS.txt`) |
| `linux-x64` | `ubuntu-latest` | `RustWatch_<version>_linux_x64.tar.gz` (`RustWatch` + `ffmpeg` + `SHA256SUMS.txt`) |
| `macos-arm64` | `macos-latest` | `RustWatch_<version>_macos_arm64.tar.gz` (`RustWatch` + `ffmpeg` + `SHA256SUMS.txt`) |

First a small job works out the version and checks the tag. Then the four platform jobs run together. The first one that finishes creates the release. The others find it and add their file. If a release already has that file, the job replaces it. You need one of these ways to start it:

1. **Push a tag** that matches the version in `Cargo.toml` (for example `Cargo.toml` version `0.2.0` -> tag `v0.2.0`):

   ```bash
   git tag v0.2.0
   git push origin v0.2.0
   ```

   If the tag does not match `Cargo.toml`, the workflow stops with an error.

2. **Run the workflow by hand**: open **Actions -> Build and Release -> Run workflow**. Type the version in the `version` input (for example `0.2.0`), or leave it empty to use the version in `Cargo.toml`. The workflow creates the tag `v<version>` at the selected branch if it does not exist yet.

A version with a suffix such as `0.1.0-BETA` is marked as a pre-release.

## Git & GitHub Setup

### 1. Open a terminal in the project folder

```bash
cd rustwatch
```

### 2. Set your git identity

```bash
git config --global user.name "Your Name"
git config --global user.email "you@example.com"
```

Use `--global` for all repositories on this computer. Drop it to set the identity for this repository only.

### 3. Initialize the repository and make the first commit

```bash
git init
git branch -M main
git add .
git commit -m "Initial commit: RustWatch CCTV dashboard"
```

The `.gitignore` file keeps `/target`, `*.db`, `*.sqlite`, `/snapshots`, `/recordings` and `.env` out of git, so local databases, credentials and camera captures are never committed.

### 4. Authenticate with GitHub

Pick one method.

**Option A: GitHub CLI (recommended)**

```bash
gh auth login
```

Choose `GitHub.com`, `HTTPS`, and `Login with a web browser` (or paste a token). Then check:

```bash
gh auth status
```

**Option B: Personal Access Token (PAT)**

1. Open GitHub, then **Settings -> Developer settings -> Personal access tokens -> Tokens (classic)**.
2. Click **Generate new token (classic)**, select the `repo` scope, and copy the token.
3. Use the token as the password when git asks, or store it with git:

```bash
git config --global credential.helper manager
```

Never commit a token to the repository. Keep it out of `.env` files that get pushed.

### 5. Create a GitHub repository

With GitHub CLI:

```bash
gh repo create rustwatch --private --source=. --remote=origin
```

Use `--public` instead of `--private` if you want it public. This creates the repository and adds the `origin` remote.

Without GitHub CLI: create an empty repository on github.com, then add the remote:

```bash
git remote add origin https://github.com/<your-username>/rustwatch.git
```

### 6. Push the code to `main`

```bash
git push -u origin main
```

Done. Open `https://github.com/<your-username>/rustwatch` to see the source.

## Community

- [CONTRIBUTING.md](CONTRIBUTING.md): how to report bugs, set up a development machine and open a pull request.
- [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md): the rules for all community spaces.
- [SECURITY.md](SECURITY.md): how to report a security problem in private.
- [ACCESSIBILITY.md](ACCESSIBILITY.md): what works today for keyboard and screen reader users, and known limits.

## License

RustWatch uses the PolyForm Perimeter License 1.0.1 for all releases after `0.2.3-BETA`. See [LICENSE](LICENSE).

Releases up to and including `0.2.3-BETA` stay under the MIT License. Copies already given to others under MIT keep that license.

### Plugins

Under the PolyForm Perimeter License 1.0.1:

- You may make, share and sell a plugin that adds features to RustWatch, such as a new alert channel, camera type or overlay.
- You may not make a plugin that is a practical substitute for RustWatch itself. A competing product includes a free one, one on another platform, and one that works as a plug-in.
- If a plugin includes RustWatch code or is built from it, it must keep the license terms and the `Required Notice` line.
