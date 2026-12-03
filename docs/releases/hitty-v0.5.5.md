# Hitty v0.5.5

**Unreleased candidate.** Agent collaboration and release acceptance remain
open.

Enable herdr-core for local terminals from Settings and track requests and
complete answers from supported neighboring Agents.

**Upgrade note:** Existing panes retain their engine. Enable herdr-core in
**Settings → Terminal → Terminal engine** to use it for new local panes.
Install or refresh the supported Agent hooks in **Settings → Agents** before
using complete-answer collaboration (cloudy-liu/hitty#46).

## Highlights

- Enable a compatible installed herdr-core, or install the verified official
  distribution from Settings. Hitty keeps the current shell and startup
  configuration (cloudy-liu/hitty#46).
- Ask the Agent in a neighboring pane to do a task, wait for its answer, and
  continue waiting after a timeout without sending the task again
  (cloudy-liu/hitty#46).
- Reconnect to the original hc terminal after a Hitty daemon restart, even
  when the selected engine for new panes has changed (cloudy-liu/hitty#46).

## Changes

### Added

- Install and enable herdr-core 0.1.21 with download verification, progress,
  cancellation, compatibility checks, and localized Settings controls
  (cloudy-liu/hitty#46).
- Use `hitty peers` and `hitty ask` to address Agents by pane, relative
  position, or an unambiguous Agent name. Continue an existing request with
  `hitty wait %PANE --request ID` (cloudy-liu/hitty#46).
- Inspect the actual pane engine, hc terminal identity, connection state,
  and fallback reason through public pane diagnostics (cloudy-liu/hitty#46).
- Export this version's pane skill with `hitty --skill`. After installing it,
  activate it explicitly in an Agent conversation to use natural-language
  pane discovery. Complete workflow acceptance is pending (cloudy-liu/hitty#46).

### Changed

- After explicit Hitty skill activation, use Hitty to discover neighboring panes
  and the bound core CLI to message, wait and read their hc terminals. Ordinary
  core messaging does not require complete-answer hooks (cloudy-liu/hitty#46).

- Guard hc message delivery through the core and match complete Agent
  answers to their request and conversation. Busy and permission-blocked
  Agents return control to the caller (cloudy-liu/hitty#46).
- Preserve installed core ownership: enabling uses the shared core without
  restarting or upgrading it, and Hitty manages only its own terminals
  (cloudy-liu/hitty#46).

### Fixed

- Keep the original reason when an enhanced ask ends without an answer and
  show resume instructions only for unfinished requests (cloudy-liu/hitty#46).

- Reserve herdr-core pane identities prior to shell creation so lost or delayed
  spawn replies retry without duplicating terminals (cloudy-liu/hitty#46).
- Retain disconnected close requests and hc history through reconnection,
  and report input failures when a terminal is unavailable
  (cloudy-liu/hitty#46).
- Distinguish automatic terminal replies from human input so they do not
  interfere with hc's draft protection (cloudy-liu/hitty#46).
- Keep pinned folders visible after their final session closes
  (cloudy-liu/hitty#72).

## Known limitations

- Backend selection affects new local panes. SSH and WSL retain their
  existing engines; active panes are not migrated (cloudy-liu/hitty#46).
- Enabling through Settings requires a compatible binary and running core
  at version 0.1.21 or newer. Updating an older shared core is a separate
  user action (cloudy-liu/hitty#46).
- Complete answers require supported Agent hooks. Screen excerpts are not
  returned as complete answers, and tool permissions remain human decisions
  (cloudy-liu/hitty#46).
- With hc 0.1.21, Agents that retain native `done` status, including Codex
  0.172.0, reject a subsequent guarded ask until they return to `idle`.
  Hitty reports the rejection without typing or retrying the task
  (cloudy-liu/hitty#46).
- Reconnection preserves a still-running terminal. It does not restart a
  dead shell or keep processes alive through an operating-system reboot
  (cloudy-liu/hitty#46).
- Windows packages are unsigned. macOS packages use ad hoc signatures and
  are not notarized. Operating-system download protection may require a
  first-launch exception.
- Linux opens HTML documents as source.

**Full changelog** [v0.5.4...v0.5.5](https://github.com/cloudy-liu/hitty/compare/v0.5.4...v0.5.5)
