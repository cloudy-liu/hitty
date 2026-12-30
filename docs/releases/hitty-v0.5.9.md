# Hitty v0.5.9

This update fixes two problems that could interrupt long-running sessions on Windows.

## Highlights

- Use Shift+Enter for a new line in Codex after reopening Hitty, even when the pane has produced more than 8 MiB of output (cloudy-liu/hitty#101).
- Keep using the Windows tray menu through thousands of agent status updates without restarting Hitty (cloudy-liu/hitty#100).

## Changes

### Fixed

- Prevent repeated tray updates from exhausting Windows graphics resources and leaving the Close Tab warning blank. Tray commands also keep working and menu labels follow language changes (cloudy-liu/hitty#100).
- Restore the keyboard mode when reconnecting to a busy pane, including when a resize splits the handshake across snapshots. A new shell starts with its own keyboard settings when Hitty restores saved history (cloudy-liu/hitty#101).

## Known limitations

- If Shift+Enter already stopped working in a pane managed by an older daemon, save your work and start a new pane after updating. The update cannot recover a keyboard handshake the old daemon has already discarded (cloudy-liu/hitty#101).
- Windows packages are unsigned. macOS packages use ad hoc signatures and are not notarized. Operating-system download protection may require a first-launch exception.
- Herdr-core is optional and installed separately.

**Full changelog** [v0.5.8...v0.5.9](https://github.com/cloudy-liu/hitty/compare/v0.5.8...v0.5.9)
