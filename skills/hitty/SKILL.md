---
name: hitty
disable-model-invocation: true
description: Coordinate neighboring panes and agents in Hitty after explicit activation.
---

# Hitty: workbench and neighbor coordination

Activate this skill once per controlling conversation (`/hitty` in Qoder,
`$hitty` in agents with dollar-sign mentions). Hitty owns the workbench, tabs,
splits, relative pane discovery, and the clean `hitty` coordination verbs across
both `herdr-core` (`hc`) and native panes. Keep the user's normal HOME and Agent
settings.

## 1. Find yourself and the intended neighbor

Inside a Hitty pane, `HITTY_PANE` identifies the caller and `HITTY_CLI` names
this version's CLI. Start with one shell call:

```bash
"${HITTY_CLI:-hitty}" peers --json
```

PowerShell: `& $env:HITTY_CLI peers --json`.

The top-level `pane` and `runtime` describe the caller. Each `peers` entry
contains `pane`, `direction`, `same_tab`, `agent`, `status`, `title`, `cwd`, and
`runtime` (`engine`, `terminal`, `owner`, `connection`, optional
`fallback_reason`). Match both direction and agent in the caller's tab using the
returned identities — never ask the user for pane numbers or CLI instructions. If
several panes match or none does, explain the ambiguity.

## 2. Choose the lightest action matching the user's intent

Use `hitty` commands as the default interface for ordinary pane and agent
coordination. **Do not** load `"$HITTY_HC_CLI" --skill` for routine progress
checks or neighbor prompts.

1. **Read-only progress check** ("what is the right pane doing?", "check its progress"):
   ```bash
   "${HITTY_CLI:-hitty}" capture right --plain
   ```
   On `herdr-core` alt-screen TUIs where screen capture is truncated, you may
   additionally run `"$HITTY_HC_CLI" read <terminal> --lines 100` (substituting
   `runtime.terminal`). Never send input during a read-only check. Distinguish
   ghost suggestions from known input, and say when the screen cannot tell.

2. **Delegate a task and summarize** ("ask the right agent to check X and summarize"):
   Use the Pull default — send a self-contained natural-language task (include
   paths, branch, expected result, and scope), wait for the turn to settle, read
   the result, and give the user **one** concise summary:
   ```bash
   "${HITTY_CLI:-hitty}" prompt right "Check git branches in /path/to/repo. Read-only." --wait --timeout 180
   "${HITTY_CLI:-hitty}" capture right --plain
   ```
   `hitty prompt` delivers plain text with no `<hc from=...>` wrapper while
   retaining `herdr-core` draft protection, blocked-screen checks, and `done`
   continuation. **Do not** instruct the neighbor agent to reply back via
   `hc send`. Report errors or prerequisites truthfully (e.g. if a directory is
   not a git repo, state that it is not a git repo — never report "0 branches").

3. **One-way instruction (fire-and-forget)** ("tell the right agent not to touch X"):
   ```bash
   "${HITTY_CLI:-hitty}" prompt right "Do not modify config.rs; keep tests read-only."
   ```
   Omit `--wait` when the user did not ask you to wait for or summarize a result.

4. **Open a split or isolated workspace and run an interactive agent**:
   Use `hitty split --h`/`--v` (for a visible read-only helper) or `hitty new
   <worktree>` (for any file-writing worker; always give writers their own git
   worktree), launch the interactive agent with `hitty send` (never `-p`), confirm
   its readiness using `references/delegation.md`, then
   coordinate with `hitty prompt` and `hitty capture --plain`. Read
   `references/commands.md` and `references/delegation.md` for syntax and
   worktree isolation.

5. **Background `hc run --bg` worker swarms or remote `hc machine` commands**:
   Use `"${HITTY_CLI:-hitty}" worker ls|show|park|end` to inspect, temporarily
   attach into a tab or split, park without killing, or end owned `hc`
   background descendants of this profile's panes (foreign terminals are
   refused). When the user explicitly needs `hc`-specific child spawning,
   parent/child `<hc>` notifications, or remote `hc machine` execution on a
   connected `herdr-core` pane, read `"$HITTY_HC_CLI" --skill` once (PowerShell:
   `& $env:HITTY_HC_CLI --skill`) and preserve `HC_SESSION`, `HC_SOCKET`, and
   `XDG_*` variables. If `HITTY_HC_CLI` is absent on an older surviving pane,
   use Hitty read-only capture and report the limitation.

6. **Hook-correlated exact transcript (`hitty ask`)**:
   Use `"${HITTY_CLI:-hitty}" ask` only when the workflow strictly requires a
   complete final reply bound by hooks to a single request and conversation ID
   (Claude Code, Codex). Read `references/commands.md` for request ID, `resume`,
   and exit-code rules. Never silently downgrade an `ask` failure to screen text.

## 3. Preserve ongoing work

- Query identities and actual backends before acting; target only the intended pane.
- Permission and confirmation prompts belong to the user (`waiting` / exit `3`).
  Never use `--force` or keystrokes to bypass them; explain which pane needs attention.
- Neither a timeout (exit `124`) nor a lost wait authorizes resending the prompt,
  pressing an extra Enter, or forcing input — `capture --plain` and inspect first.
- Clean up only terminals and layout you created. Do not stop or restart the
  user's Hitty daemon or `herdr-core`, and do not install or update runtimes/skills implicitly.
- If the Hitty server is unreachable, report it rather than starting a new one.
