# Accessibility

RustWatch is a desktop app for watching camera feeds. We want more people to be able to use it. This page tells you what works today, what does not, and how to report a problem.

## What works today

- **Keyboard:** use `Tab` and `Shift+Tab` (or the arrow keys) to move focus between text fields, buttons, check boxes and sliders. Use `Enter` or `Space` to press a focused button. In the first-time setup and login screens, `Enter` sends the form. `Escape` removes focus.
- **Screen readers:** the app uses `egui`, which builds with the AccessKit bridge by default. On Windows, screen readers that read the UI Automation tree (for example NVDA) can see labels, buttons, text fields and windows. We have not fully tested this yet.
- **Text and colour:** status is shown with a colour dot and a text label (`Connected`, `Connecting`, `Reconnecting`, `Error`). The `MOTION` badge has text, not only a red border. Errors and notices are written text.
- **Contrast:** the app uses a dark theme with light text on dark cards. Primary buttons use strong blue or red fills with white text.
- **Layout:** the window opens maximized. It has a minimum size of 900 x 600 points. Camera tiles use fixed button sizes and one row of buttons so they do not overlap.
- **Messages:** each camera tile shows why it has no picture, for example `Waiting for video...`, `Reconnecting... (reason)` or `Stream unavailable: reason`.

## Known limits

- There is no light theme and no high-contrast theme option.
- There is no in-app text size control. The app follows the display scaling of Windows, but text in the video area stays small.
- Screen reader support is not complete or fully tested. Video, the camera grid and the custom-drawn tile area have no text description for screen readers.
- The `MOTION` badge is small and its text is 13 points.
- The motion threshold slider does not show a number directly. Its value appears in the hover text and in the `diff / thr` readout next to it.
- Dialog windows (Add Camera, Edit Camera, Delete Camera, Users, Recording Format) do not keep keyboard focus inside the window. `Tab` can move to items behind the dialog.
- The FPS counter changes often, which can make screen readers read it many times.
- Camera streams have no audio.

## How to report an accessibility problem

1. Open an issue on GitHub with the label `accessibility`.
2. Say what you tried to do, what happened, and what you expected.
3. Include your Windows version, screen reader (if any), display scaling, and the steps to repeat the problem.
4. Do not include camera passwords or private video in the report.

We treat accessibility reports as important bugs. If you can, also say which part of the app is affected: setup, login, dashboard, camera tile, Users panel, or a dialog.
