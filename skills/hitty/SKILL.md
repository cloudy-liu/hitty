---
name: hitty
disable-model-invocation: true
description: Talk to coding agents in neighboring Hitty splits, delegate a task or code review, read another pane's progress/output, or open a split for a helper. Invoke explicitly once per conversation with /hitty or $hitty.
---

# Hitty split conversations

Invoke `/hitty` (or `$hitty`) explicitly **once per conversation**. Once loaded
in context, handle subsequent Hitty requests in the same conversation directly
without asking the user to invoke `/hitty` again. Re-activate only in a new
conversation or after context compaction loses these instructions. Any pane can
initiate; an existing agent can receive a plain task and answer in its own pane
without activating a skill. Keep the user's normal HOME and Agent settings.

Check `$HITTY_PANE` is set first; if absent, tell the user you are not inside a
Hitty pane and stop.

Binary: `"${HITTY_CLI:-hitty}"` in Bash/POSIX, or
`$h = if ($env:HITTY_CLI) { $env:HITTY_CLI } else { "hitty" }` in PowerShell.

**Never call `hc`, `hc --skill`, `hitty --help`, or `hitty --skill` for ordinary
Hitty pane collaboration.** `hitty` drives `herdr-core` internally.

## 1. Discover and pin the target pane

Start each request with `peers --json`:

```bash
"${HITTY_CLI:-hitty}" peers --json
```

PowerShell: `$h = if ($env:HITTY_CLI) { $env:HITTY_CLI } else { "hitty" }; & $h peers --json`

- `HITTY_PANE` and top-level `pane` identify the caller. Directions (`left`,
  `right`, `up`, `down`) are relative to **this caller**, even if the user
  focused another split.
- For a direction, require `same_tab: true`. For a named agent, match `agent`
  (Qoder uses `qodercli`). When the user names both (e.g. "右边 Qoder"), require
  both. If missing or ambiguous, report what you found and ask — never guess a
  different agent.
- Pin the matched pane number with a leading `%` (e.g. `%52`) for `prompt`,
  `wait`, and `capture` in this task, and record its `cwd`, `agent`, and
  `runtime`. Users never need to supply pane numbers.

## 2. Follow the user's intent

### Delegate or ask an existing neighbor

Pass a self-contained prompt (repo path, comparison base/scope, read-only
constraint for reviews, expected output). Chain `prompt` and `capture`:

Bash:
```bash
"${HITTY_CLI:-hitty}" prompt %52 "<self-contained task>" --wait --timeout 180 --json && "${HITTY_CLI:-hitty}" capture %52 --plain
```

PowerShell:
```powershell
& $h prompt %52 "<self-contained task>" --wait --timeout 180 --json; if ($LASTEXITCODE -eq 0) { & $h capture %52 --plain }
```

- **Long or multiline prompts (> ~800 chars):** write the full brief to a
  temporary file readable by the target (e.g. in the shared repo or temp dir)
  and pass a short single-line `prompt` telling the agent to read that file and
  answer in its pane. Large bracketed pastes (`[Pasted Content ...]`) can cause
  agent TUIs (such as Codex) to swallow Enter.
- Check the receipt and verify the captured output answers this task. Summarize
  once; note if output appears truncated (a screen excerpt is not a full
  transcript).

### Check progress / read screen (read-only)

```bash
"${HITTY_CLI:-hitty}" capture %52 --plain
```

Never type or press Enter just to check progress.

### One-way instruction (no wait)

```bash
"${HITTY_CLI:-hitty}" prompt %47 "Please leave the configuration unchanged." --json
```

Report whether delivery and startup succeeded (`sent`, `started`).

### Open a new split and start an agent (only when asked)

1. `"${HITTY_CLI:-hitty}" split --h --json` (right) or `--v` (below); confirm
   the returned `%N` is the fresh shell.
2. `"${HITTY_CLI:-hitty}" send %N qodercli --enter` (replace with requested
   agent).
3. Wait for startup without `--changed` so a fast boot to `idle` returns
   immediately:
   ```bash
   "${HITTY_CLI:-hitty}" wait %N --until idle,done --timeout 30
   ```
   If `wait` times out (exit `124`, e.g. `still no-agent` when the launch
   command exited back to the shell or paused on login/trust), inspect with
   `procs %N` and `capture %N --plain --scrollback` instead of retrying blindly.
4. Confirm real readiness via `peers --json` and `capture %N --plain`:
   - On a fresh `herdr-core` pane, require **both** `core.state` (`idle` or
     `done`) **and** a visible ready input prompt with no `Initializing...`
     banner or welcome/trust modal blocking the composer. A missing Core report
     leaves readiness unconfirmed.
   - On a native pane, require observed agent readiness and a visible ready
     input prompt.
   - If login, trust, or approval is needed, let the user handle it.
5. Submit the task with
   `"${HITTY_CLI:-hitty}" prompt %N "<task>" --wait --timeout 180 --json && "${HITTY_CLI:-hitty}" capture %N --plain`
   (never `send`). See [readiness checks](references/delegation.md#2-launch-and-confirm-readiness).

## 3. No manual polling loops

**Never write manual `for` / `while` / `sleep` / `grep` polling loops over
`capture`.** Scrollback keeps historical lines such as `Initializing...` forever
and breaks grep loops. If `capture` shows the neighbor is still running
(`Generating...` / `Initializing...`), block with:

```bash
"${HITTY_CLI:-hitty}" wait %52 --until done,waiting,error --timeout 180 && "${HITTY_CLI:-hitty}" capture %52 --plain
```

## 4. Exit codes & safety

- `0`: prompt accepted and started (without `--wait`), or started turn settled
  (`--wait`).
- `3`: target is waiting on user approval/permission — inspect read-only with
  `capture %N --plain` and ask the user. Never force input.
- `124`: timed out — inspect read-only with `capture %N --plain`. Never resend
  or press an extra Enter.
- `1`: refused (busy, draft present, still starting, plain shell, editor active,
  ambiguous), `not_started` (`started: false`, even without `--wait`),
  `wait_failed`, or error — inspect stderr/JSON and `peers --json` before
  acting; never auto-resend after an acknowledged delivery.
- Never run `server stop`/`restart`, install software, change permissions, or
  close panes you did not create.
- Only consult `"$HITTY_HC_CLI" --skill` if the user explicitly asks for raw
  background `hc` children (`hc run --bg`) or remote `hc` core workflows.

See [command details](references/commands.md) for full flags/JSON schemas and
[delegation guide](references/delegation.md) for worktree-isolated delegation.
