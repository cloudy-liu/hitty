# Antigravity status hooks

Without hooks, Antigravity (`agy`) falls back to screen detection. When the main
execution loop ends its turn while a non-daemon background `run_command` is still
running, agy's status bar keeps that task `running` and its `Stop` hook reports
`fullyIdle: false`, but the terminal screen looks idle and screen detection marks
the session Done early (which PR #109 then clears to idle once viewed).

Hitty installs the `"hitty"` named group in `~/.gemini/config/hooks.json` with
`SessionStart` (`session-start`), `PreInvocation` (`prompt-submit`) and `Stop`
(`stop`), leaving other groups (`herdr`, `win-island`) untouched.
`PreInvocation` maps `invocationNum == 0` (or absent) to `prompt-submit` and
follow-up calls (`invocationNum > 0`) to `tool-complete`, so mid-turn model
calls keep Working, lift Waiting, and avoid overwriting
`last_agent_activity` or duplicating outline turns. Only `prompt-submit`
extracts Antigravity's common `lastUserInput` field. `Stop` with
`fullyIdle: false` is translated to `tool-complete`, which preserves Working.
A worker with a distinct `rootConversationId` is filtered before IPC. The daemon
acknowledges repeated Working events without writing more outline markers.
While a turn is `Working` or `Waiting`, `SessionStart` events with a different
`conversationId` (such as a subagent or swarm worker) are rejected so they
cannot hijack the main session.

Antigravity parses hook stdout strictly as protojson, so every hook exit path
answers `{}\n` on a cloned stdout pipe handle captured before `detach_console()`
or console attachment; on Windows the group invokes the console `hitty.exe`
beside `hitty-app.exe` because `cmd /c` neither waits for a GUI-subsystem
binary nor gives it pipe stdout. Antigravity remains a non-authority agent for
hooks, so evidenced screen states such as permission or question dialogs still
win over hook Working/Done.

## Reproduce and verify

Both runs used Antigravity CLI 1.6.6 on Windows, 200% display scale, dark theme
and English UI for live captures (1180 × 760 logical window, sidebar width 320)
and light theme for **Settings → Agents** (1200 × 900 logical window,
`settings_section: "agents"` scrolled 20 wheel notches to the bottom of Status
hooks). Isolated app data (`HITTY_CONFIG_DIR`, `HITTY_DATA_DIR`) and agent home
(`USERPROFILE`, `HOME`, `APPDATA`, `LOCALAPPDATA`) were used per run; OAuth
credentials were copied only into the scratch `.gemini` directory and deleted
along with the scratch directory in `finally`, and the real global `hooks.json`
was never modified. Both live runs also loaded a passive `probe` hook group
that records real stdin payloads to JSONL and answers `{}`.

```sh
cargo build --locked
# Before: baseline origin/main (commit c80b5fd), hookless screen detection.
python -I scripts/antigravity-hooks-acceptance.py \
  --bin-dir "<baseline-bin-dir>" \
  --hooks none --expect-missing --output /tmp/agy-hooks-evidence
# After: this branch's build with the "hitty" group installed.
python -I scripts/antigravity-hooks-acceptance.py \
  --bin-dir target/debug --hooks installed \
  --output /tmp/agy-hooks-evidence
```

Each live run sends one tool-free 8-line `PONG 1`–`PONG 8` turn (scrolling the
startup banner and account email out of the viewport), then asks for a
non-daemon background `run_command` (`WaitMsBeforeAsync: 500`,
`Start-Sleep -Seconds 35`) and lets the model end its turn per agy's own
background-task guidance. Captures use `scripts/capture-native-window.ps1`
(PrintWindow, pointer outside the frame).

Observed results:

- Before (`hooks: none`, `origin/main` `c80b5fd`): probe recorded `Stop` with
  `fullyIdle: false` at dt = 30.91 s after start and `Stop` with
  `fullyIdle: true` at dt = 76.26 s (background completion wake-up
  `PreInvocation` at dt = 63.12 s). Between those Stops, `machine.json`
  recorded `turn_finished` in 45 samples; at the `bg-running` capture the
  focused session showed no Working badge (premature Done already viewed per
  PR #109) while agy's own status bar showed `running` and `1 task(s)`.
- After (`hooks: installed`): `hitty doctor --json` reported `antigravity` in
  `hooks.installed`. The plain turn reported hook `status: done`, `rich: true`
  and `session_id` equal to agy's `conversationId`
  (`0b96a6ac-3ea2-4090-bb6c-98fb8e0e3a27`). Probe recorded
  `Stop(fullyIdle=false)` at dt = 22.62 s and `Stop(fullyIdle=true)` at
  dt = 58.37 s (with wake-up `PreInvocation` at dt = 54.56 s). Between the two
  Stops there were **0** `turn_finished` samples; at `bg-running` the hook
  status was `working`, `last_agent_activity.kind` was `prompt_submitted`, and
  the sidebar showed Working. The final hook status became `done` once the
  background task finished. Hook error/protojson lines in `agy.log`: 0 in both
  runs.

| Before | After |
| --- | --- |
| <a href="images/antigravity-hooks/before-settings-agents.png"><img width="360" src="images/antigravity-hooks/before-settings-agents.png" alt="before-settings-agents"></a> | <a href="images/antigravity-hooks/after-settings-agents.png"><img width="360" src="images/antigravity-hooks/after-settings-agents.png" alt="after-settings-agents"></a> |
| <a href="images/antigravity-hooks/before-bg-running.png"><img width="360" src="images/antigravity-hooks/before-bg-running.png" alt="before-bg-running"></a> | <a href="images/antigravity-hooks/after-bg-running.png"><img width="360" src="images/antigravity-hooks/after-bg-running.png" alt="after-bg-running"></a> |
| <a href="images/antigravity-hooks/before-bg-finished.png"><img width="360" src="images/antigravity-hooks/before-bg-finished.png" alt="before-bg-finished"></a> | <a href="images/antigravity-hooks/after-bg-finished.png"><img width="360" src="images/antigravity-hooks/after-bg-finished.png" alt="after-bg-finished"></a> |

Top row: **Settings → Agents** — After adds the Antigravity row pointing at
`~/.gemini/config/hooks.json`. Middle row: background command still running
(`1 task(s)` in agy's status bar) — Before loses Working prematurely (45
`turn_finished` samples; viewed Done clears per PR #109), After keeps Working
(0 `turn_finished` samples). Bottom row: background command finished — both
return to the idle/viewed state (`final_hook.status = done` in After).

## Live Swarm verification

Repeat the two commands above with `--swarm` in a separate output directory.
The test submits one two-worker task after the warm-up turn. One worker reads
RED immediately and the other waits 25 seconds before reading BLUE. The
coordinator waits for both and reports 46. Only coordinator Stops count toward
completion. The screenshots use the same PrintWindow settings as above.

On Windows with AGY 1.6.6, the hookless baseline showed Done while a worker
was still visible at the returned prompt. In the updated build, all 27 samples
with that prompt and one subagent showed Working. After the warm-up result
cleared, the daemon reported Working in 84 consecutive samples starting at
0.97 s, then Done at 74.84 s with the final coordinator Stop. Neither
`hitty://` nor `{}` appeared in any of the 86 plain terminal samples.
The AGY log contained hook loading messages and no hook or protojson errors.
Sampling times include CLI overhead and vary with model response times.

| Before | After |
| --- | --- |
| <a href="images/antigravity-hooks/before-swarm.png"><img width="360" src="images/antigravity-hooks/before-swarm.png" alt="before swarm"></a> | <a href="images/antigravity-hooks/after-swarm.png"><img width="360" src="images/antigravity-hooks/after-swarm.png" alt="after swarm"></a> |
| <a href="images/antigravity-hooks/before-swarm-finished.png"><img width="360" src="images/antigravity-hooks/before-swarm-finished.png" alt="before swarm-finished"></a> | <a href="images/antigravity-hooks/after-swarm-finished.png"><img width="360" src="images/antigravity-hooks/after-swarm-finished.png" alt="after swarm-finished"></a> |

The first pair shows one remaining worker. The second shows the final sum.

## Limitations

- Shared `agy server` mode across multiple panes is not routed separately;
  Hitty supports the default embedded mode.
- Permission-dialog screen override is covered by unit tests rather than live
  capture because the acceptance profile skips tool approvals.
- Swarm testing uses the embedded server with two workers on Windows.
- The macOS and Linux matrix legs run on GitHub Actions CI rather than this
  Windows machine.

## Local CI checks (Windows x86_64)

Run on the final change set with `--test-threads=4` for local test parallelism:

- `cargo fmt --all -- --check`
- `python scripts/sync-agent-detection.py --check` and
  `python -m unittest discover -s scripts -p 'test_sync_agent_detection.py'`
- `bash .github/scripts/check-host-boundary.sh`
- `cargo build --locked`
- `cargo test --locked --workspace -- --test-threads=4`
- `cargo test --locked --features updater --bin hitty-updater -- --test-threads=4`
