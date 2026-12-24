# Herdr-core identity and lifecycle acceptance

Issue #23, primary-backend task B. Verified on Windows on 2026-11-29. This
record covers the public daemon/pane API and CLI diagnostics. The historical
[pane-engine spike](herdr-pane-engine.md) remains the source of its older GUI
evidence; those images and old real-agent passes are not new acceptance.

## Behavior

- Pane records and public registry output expose the actual engine, hc terminal,
  profile owner, connection state and native fallback reason. Text CLI pane
  tables also show engine, terminal, connection and fallback columns.
- `hc-panes.json` is a private, atomic profile journal. It reserves the pane
  before `terminal.run`, records the resulting address and retains explicit
  close intentions. Selection changes only affect new local panes. Recovery
  attaches the recorded owned terminal even after native is selected.
- An uncertain create reconciles labels without sending another create. A
  failed attach retains the existing terminal for later recovery. A missing or
  finished recorded terminal never becomes a replacement shell through restore.
- Closing during disconnection leaves a durable tombstone. Reconnection removes
  only a terminal whose address, pane label and profile owner still match. A
  changed owner is left untouched; closed identities cannot be resurrected by
  stale snapshots. The daemon also retries pending recovery and close cleanup.
- Transport reconnection remains pending while the original terminal is live;
  the previous 60-second cutoff no longer ends the pane. Disconnect errors do
  not replay input. One-shot input returns an error, and stream input displays a
  bounded diagnostic in the terminal instead of silently acknowledging success.
- Daemon detach preserves per-pane history. The periodic sweep also preserves
  history for an offline identity even if no GUI layout names that pane yet.
- Passive input and recognized terminal replies, including kitty graphics
  query acknowledgements, use `AUTOMATIC_INPUT` only when both hello and attach
  negotiate support. Human input remains DATA. Older negotiation falls back to
  DATA. Appearance changes publish display facts without requiring a resize.
- Managed SSH and WSL continue through their existing backends.

## Checks

| Check | Result |
| --- | --- |
| Public daemon fake-core suite | 15 passed; latency benchmark intentionally ignored |
| Recovery after native selection, same identity and history | Passed |
| Offline restart through a full history-sweep interval | Failed before the retention fix; passed afterwards |
| Disconnected close and changed-owner isolation | Passed |
| Same-process reconnect, explicit input failure, no input replay | Passed |
| Uncertain create and failed-attach reconciliation | Passed, no second terminal |
| Missing/finished identity refuses replacement restore | Passed |
| Passive input with feature/attach negotiation downgrade | Passed |
| Theme-only facts and automatic terminal replies | Passed |
| Kitty graphics automatic reply | Failed before reply classification; passed afterwards |
| Core framed transport/compatibility/lifecycle tests | 7 executed checks passed; opt-in live check skipped in this run |
| In-process pane API against a framed fake core | Passed |
| CLI table rendering tests | 9 passed |
| Formatting and whitespace | Passed |

The five real hc 0.1.21 checks completed earlier in this same task used a private
core session: same terminal/pane/shell PID after daemon restart and native
selection; negative Windows exit status; Win32 Shift+Enter and Chinese text
transport; external-editor ownership; two deterministic peers exchanging hc
messages and waiting for a child. The peer test first failed because the
isolation wrapper removed the caller's `HC_TERMINAL_ID`; preserving it for
commands other than `connect` made that test pass. These checks exercise the real
runtime, but do not stand in for a real Claude/Codex full-answer acceptance.

## Reproduction and isolation

Ordinary workspace tests never select an installed/default core automatically.
The fake executable is compiled from `tests/fixtures/fake_hc.rs`; every daemon
gets a separate temporary profile. Run from the repository root:

```powershell
cargo test --locked -p hitty-server --test herdr_engine -- --skip real_hc --nocapture
cargo test --locked -p hitty-core --lib daemon::hc::tests -- --skip real_core_roundtrip_when_installed --nocapture
cargo test --locked -p hitty-cli --bin hitty output::tests
cargo fmt --all -- --check
git diff --check
```

Real tests require `HITTY_TEST_ISOLATED_HC_BIN` pointing to a wrapper executable
that injects a private named session and private core config/state directories,
removes `HC_SOCKET`, and clears `HC_TERMINAL_ID` for `connect` only. Setting
`HC_SESSION` outside the wrapper is insufficient: production Hitty deliberately
removes inherited hc session identity. For the core unit roundtrip,
`HITTY_HC_BIN` must exactly equal `HITTY_TEST_ISOLATED_HC_BIN` too. The wrapper
must forward arguments, stdio and the exit code. No default core is stopped or
restarted by these checks.

For this run, the dedicated wrapper was `hc-lifecycle-isolated.exe`, private
session `hitty-accept-6907b65ba2e4`. Logs are retained in the local acceptance
directory as `lifecycle-red-history.log`, `lifecycle-fake-final.log`,
`lifecycle-core.log`, `lifecycle-cli.log`, `lifecycle-real.log` and
`lifecycle-real-messaging.log`. Copied test binaries used
`HITTY_TEST_SERVER_BIN` so another worktree's build could not replace a running
test's server. That override is optional for normal Cargo runs.

## Remaining acceptance

Native GUI captures for the fallback/input-failure presentation, current Cmder
wrapper parity, native IME composition, real Claude/Codex request/full-answer
roundtrips, and Linux/macOS acceptance belong to the integrated task D. No new
visual acceptance or release acceptance is claimed here. The optional old
Cmder smoke and latency benchmark were not run in this task. Windows Chinese
text transport is not native IME-composition evidence.
