# Hitty v0.5.7

Drag local files into desktop apps, preview large HTML reports, and keep agent sessions in their repository group when they run SSH commands.

## Highlights

- Select one or more local files in **Files** and drag them into a browser, editor, or other desktop app that accepts file drops (cloudy-liu/hitty#93).
- Open a local HTML report larger than 4 MiB directly in the preview on Windows and macOS (cloudy-liu/hitty#90).
- Run one-off SSH commands from a local agent without losing the session under an unexpected **SSH ssh** heading (cloudy-liu/hitty#94).

## Changes

### Added

- Drag local files out of Hitty on Windows, macOS, and Linux with X11 or Wayland. Hitty offers a copy operation and leaves the originals in place (cloudy-liu/hitty#93).
- Hover over a file or folder in **Files** to see its full name, even when the right panel is narrow (cloudy-liu/hitty#92).

### Changed

- Open large local HTML files in preview even when they exceed the source editor's 4 MiB limit. Hitty explains the limit if you try to switch to source (cloudy-liu/hitty#90).

### Fixed

- Keep a pipe inside inline code in its Markdown table cell so later columns stay aligned and copied text retains the pipe (cloudy-liu/hitty#91).
- Keep short-lived SSH commands from moving local agent sessions into an SSH group. On Windows, the sidebar can return to the repository after an interactive SSH session ends even if the shell prints no new prompt (cloudy-liu/hitty#94).

## Known limitations

- Desktop drag and drop is limited to local files (cloudy-liu/hitty#93).
- HTML files larger than 4 MiB are preview-only on Windows and macOS. Linux opens HTML as source and retains the 4 MiB editing limit (cloudy-liu/hitty#90).
- After a silent SSH exit, the saved sidebar group can lag behind the visible group until the agent exits (cloudy-liu/hitty#94).
- Windows packages are unsigned. macOS packages use ad hoc signatures and are not notarized. Operating-system download protection may require a first-launch exception.
- Herdr-core is optional and installed separately.

**Full changelog** [v0.5.6...v0.5.7](https://github.com/cloudy-liu/hitty/compare/v0.5.6...v0.5.7)
