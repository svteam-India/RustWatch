# Security Policy

RustWatch is a local desktop app for watching camera feeds and recording video. It stores users, roles and camera settings on the local computer.

## Supported versions

Security fixes go into the latest release and the `main` branch. Older releases do not get fixes.

## Report a vulnerability

Do not open a public issue for a security bug.

1. Go to the **Security** tab of this repository on GitHub.
2. Click **Report a vulnerability**. This opens a private advisory that only the maintainers can read.
3. Include:
   - The RustWatch version and your operating system (Windows, Linux or macOS, and the CPU type).
   - Steps to repeat the problem.
   - What an attacker can do, and what access they need.
   - A proof of concept, if you have one.

What to expect:

- We try to confirm your report within 7 days.
- We tell you if the report is accepted, and give a fix plan and a time line.
- We publish the fix and credit you in the advisory and release notes, unless you ask us not to.

Please give us time to ship a fix before you tell other people about the problem.

## Scope

In scope:

- Login, password hashing (Argon2) and password rules.
- Role checks: Admin, Operator and Viewer rights.
- The auto-lock timer after 5 minutes of no input.
- Handling of RTSP URLs, video files and ffmpeg child processes.
- The start-up SHA-256 tamper check of the program files (`SHA256SUMS.txt`).
- File names used for snapshots and recordings, and the data folder location.
- The release packages: the Windows zips, the Linux and macOS archives, the program files and the bundled `ffmpeg.exe` / `ffmpeg`.
- The GitHub Actions release workflow and its permissions.

Out of scope:

- Someone with access to your unlocked desktop, or who can change files in the app folder (`rustwatch.db`, `rustwatch.exe`, `ffmpeg.exe`). The app trusts the folder it is installed in.
- Bugs in ffmpeg itself. Report those to the [ffmpeg project](https://ffmpeg.org/security.html). Tell us too if RustWatch makes an ffmpeg bug easier to use.
- Streams that are slow or stop, or cameras that send broken video.
- The app has no network server and sends no telemetry. Findings about a third-party server you use with it are not in scope.

## Security notes for users

- The SQLite database (`rustwatch.db`) is not encrypted. User password hashes are stored with Argon2, but camera URLs, including RTSP user names and passwords, are stored as text. Keep the app folder, or the `%APPDATA%\RustWatch` folder, private to the users who need it.
- RTSP credentials in the URL are shown in the Admin camera tile source line. Only Admin accounts can see them.
- The app runs `ffmpeg.exe` (Windows) or `ffmpeg` (Linux, macOS) from its own folder first and then `ffmpeg` from `PATH`. Only put files you trust in the app folder and on `PATH`.
- On a shared computer, lock the screen when you leave, or wait for the 5-minute auto-lock.
- The tamper check compares the program files with `SHA256SUMS.txt` in the app folder. It finds a changed `RustWatch` or `ffmpeg` file. It does not stop an attacker who can replace the program and the hash list together. It does not check the database.
