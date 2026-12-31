# Hitty v0.5.10

Preview a session without switching to it, adjust sidebar text sizes, and keep your workspace in view while changing settings.

**Upgrading** — Hitty now shows project logos or initials by default, including for existing projects. If you prefer folders, turn off **Settings → Window & Tabs → Use project icons** once after upgrading. Hitty remembers your choice (cloudy-liu/hitty#104).

## Highlights

- Hover over a session in the left sidebar to see its title, branch, changes, working directory, and latest agent message in a card beside the sidebar (cloudy-liu/hitty#107).
- Look for a muted green check to find completed turns you have already read. Unread results keep their bright green check (cloudy-liu/hitty#104).

## Changes

### Added

- Set project and session font sizes independently under **Settings → Window & Tabs** without changing terminal text or the top tab bar (cloudy-liu/hitty#104).
- Check the remote host, connection status, and pane count on the session card when available. Move between rows to compare sessions, or move out of the sidebar to dismiss the card (cloudy-liu/hitty#107).

### Changed

- Settings opens in a centered dialog over your workspace. Clicking the backdrop runs the same close checks as the close button (cloudy-liu/hitty#105).
- Pinned projects stay above the divider. Hover over a project to pin or unpin it from the right side of the row (cloudy-liu/hitty#106).
- The English and Chinese quick starts now show the current workspace and explain sidebar status indicators (cloudy-liu/hitty#103).

### Fixed

- Keep the completion check visible when an agent finishes in the focused session or you open a background result (cloudy-liu/hitty#104).
- Remove the duplicate pin icon that appeared when hovering over a pinned project (cloudy-liu/hitty#106).

## Known limitations

- Session cards are available in the left sidebar. The top tab bar keeps its existing tooltips (cloudy-liu/hitty#107).
- Windows packages are unsigned. macOS packages use ad hoc signatures and are not notarized. Operating-system download protection may require a first-launch exception.
- Herdr-core is optional and installed separately.

**Full changelog** [v0.5.9...v0.5.10](https://github.com/cloudy-liu/hitty/compare/v0.5.9...v0.5.10)
