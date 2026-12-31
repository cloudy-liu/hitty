# Hitty v0.5.11

Track Antigravity Swarm tasks from the sidebar and keep terminal colors intact after Windows updates.

## Highlights

- Install Antigravity hooks in **Settings → Agents** to keep a session marked **Working** while its coordinator waits for workers or background commands. Hitty leaves your custom status line in place (cloudy-liu/hitty#110).
- Windows panes retain their colors when the updater or launcher temporarily sets `NO_COLOR`. Hitty still respects your own color preferences (cloudy-liu/hitty#109).

## Changes

### Added

- Hitty can recognize a visible Swarm worker panel and its active subagent count even without hooks. Install hooks to track tasks when the panel is hidden (cloudy-liu/hitty#110).

### Changed

- After you view a completed result, the sidebar clears its Done check and shows the activity time when available. The English label for a session awaiting your reply is now **Input** (cloudy-liu/hitty#109).
- Hover over a project logo row or focus it with the keyboard to reveal its folding arrow. Folder icons show whether the project is open or closed (cloudy-liu/hitty#109).

### Fixed

- A worker finishing its own part of a Swarm task no longer marks the entire conversation Done. Automatic wake-ups no longer add duplicate prompts to the outline (cloudy-liu/hitty#110).
- Collapsed projects keep idle agent dots, and Git change counts stay beside their branch names (cloudy-liu/hitty#109).

## Known limitations

- Antigravity hooks support embedded sessions. A shared `agy server` does not route status separately across multiple panes (cloudy-liu/hitty#110).
- Windows packages are unsigned. macOS packages use ad hoc signatures and are not notarized. Operating-system download protection may require a first-launch exception.
- Herdr-core is optional and installed separately.

**Full changelog** [v0.5.10...v0.5.11](https://github.com/cloudy-liu/hitty/compare/v0.5.10...v0.5.11)
