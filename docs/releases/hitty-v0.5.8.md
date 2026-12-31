# Hitty v0.5.8

Spot sessions that need a reply in the sidebar and recover local agent conversations more reliably after a sudden restart.

## Highlights

- Find the red question mark beside a session title, or look for the first red dot on a folded project to see where an agent needs input (cloudy-liu/hitty#98).
- Return to the right Codex or Qoder conversation when Hitty restarts shortly after a reply or a conversation switch (cloudy-liu/hitty#96).

## Changes

### Added

- Identify local projects by their logos. Hitty falls back to initials or a folder, and you can switch back to folders under **Settings → Window & Tabs → Use project icons** (cloudy-liu/hitty#98).

### Changed

- See agent status beside the session title, with the agent icon and Git branch below. A blue ring indicates work in progress, a green check marks an unread result, and a grey dot means the status is unknown (cloudy-liu/hitty#98).
- Keep the status icon visible beside the close button on hover. Narrow sidebars drop the text label first, and folded projects show input requests ahead of work in progress and unread results (cloudy-liu/hitty#98).

### Fixed

- Save the active conversation sooner and retain recovery details for individual panes when only some sessions reconnect (cloudy-liu/hitty#96).
- Keep activity, repository grouping and replay history with the correct Codex conversation when several clients share a server (cloudy-liu/hitty#97).

## Known limitations

- Remote projects use initials or a folder. Hitty only looks for project logos on the local machine (cloudy-liu/hitty#98).
- Windows packages are unsigned. macOS packages use ad hoc signatures and are not notarized. Operating-system download protection may require a first-launch exception.
- Herdr-core is optional and installed separately.

**Full changelog** [v0.5.7...v0.5.8](https://github.com/cloudy-liu/hitty/compare/v0.5.7...v0.5.8)
