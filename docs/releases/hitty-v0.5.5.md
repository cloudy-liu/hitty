# Hitty v0.5.5

Customize sidebar quick launch, spot symbolic links in Files, and keep your workspace folders visible between sessions.

## Highlights

- Build your own quick launch menu in **Settings → Agents → Quick launch**. Add installed Agents or custom commands, choose icons, and drag entries into the order you want (cloudy-liu/hitty#80).
- Spot symbolic links in Files by the small curved arrow on their file or folder icon (cloudy-liu/hitty#81).

## Changes

### Added

- Edit, duplicate, or delete quick launch entries, scan for installed Agents, and restore the default list. Open **Manage Launchers** from a directory's `+` menu to get to these settings (cloudy-liu/hitty#80).
- Show the symbolic link arrow in file lists and search results, and keep it visible while renaming a link (cloudy-liu/hitty#81).

### Changed

- Find **Settings** at the bottom of the session sidebar, where it stays visible as sessions scroll. Use the title bar gear when the sidebar is hidden (cloudy-liu/hitty#78).

### Fixed

- Keep local folders in the sidebar after their last session closes, and restore those folders in order when the workspace reopens (cloudy-liu/hitty#72).
- Refresh sidebar Git Diff totals after a commit without opening the Diff panel (cloudy-liu/hitty#79).

## Known limitations

- Search results from older remote hosts may omit the symbolic link arrow (cloudy-liu/hitty#81).
- Windows packages are unsigned. macOS packages use ad hoc signatures and are not notarized. Operating-system download protection may require a first-launch exception.
- Linux opens HTML as source. Herdr-core is optional and installed separately.

**Full changelog** [v0.5.4...v0.5.5](https://github.com/cloudy-liu/hitty/compare/v0.5.4...v0.5.5)
