# Delegating work to another coding agent

Use Hitty for ordinary visible-pane delegation: discover, launch, confirm
readiness, prompt, wait, and read. Load the bound `HITTY_HC_CLI --skill` manual
only for explicitly requested background children or remote-core workflows.

## 1. Give the worker a place to work

A worker that writes files gets its own branch and git worktree. Keep the user's
current checkout and unrelated workers untouched. A read-only helper may use a
split in the current directory. Honor an explicitly requested shared checkout.

```bash
REPO=/path/to/repo
WT=/path/to/worker-worktree
git -C "$REPO" worktree add "$WT" -b agent/parser-tests
hitty new "$WT" --json
```

Read the returned workspace and pane IDs. A Hitty Session is the sidebar task;
a Document tab is a file/diff within that Session, not a new worker. Use
`hitty split --h` or `--v` for a helper the user wants beside the caller.

## 2. Launch and confirm readiness

Launch the interactive agent in its shell, using its normal permission settings:

```bash
hitty send "$PANE" 'qodercli' --enter
hitty capture "$PANE" --plain
hitty peers --json
```

Use the selected agent's supported interactive command; reserve print mode for
explicitly non-interactive work. A running process or visible splash screen is
not proof that the agent can accept its first prompt.

For an hc pane, use the `runtime.terminal` returned by peers and inspect its
bound runtime before assigning the initial task:

```bash
"$HITTY_HC_CLI" get "$TERMINAL"
```

PowerShell: `& $env:HITTY_HC_CLI get $terminal`.

Wait for a ready `idle`/`done` core status and confirm the screen is an input
prompt. If status is absent, continue read-only inspection and report readiness
as unverified; do not treat the initial screen's idle classification as proof.
This readiness check is for a newly launched worker, not a requirement for
conversation hooks on every ordinary prompt. Existing per-run hook settings
may be in use even when global hook installation diagnostics say otherwise.

A native pane needs observed agent readiness through its screen/status. A trust
or permission prompt requires the user. If a launch or task stays in its editor,
report that observation; an extra Enter can submit the wrong input.

## 3. Assign the task and inspect its result

Give the worker a self-contained task: directory, branch, requested change,
constraints, expected output and validation. Only request a commit or push when
that delivery action is authorized.

```bash
hitty prompt "$PANE" "In /path/to/worker-worktree, inspect tokenizer edge cases. Read-only; summarize the findings." --wait --timeout 180
hitty capture "$PANE" --plain
```

The default is a plain prompt, bounded waiting and one summary to the user.
The worker answers in its own conversation; it does not need to send a second
message back through core. Omit `--wait` for a one-way instruction.

Read the exit code and JSON fields using the [command reference](commands.md#hitty-prompt-pane-message---wait---timeout-secs).
`sent` records delivery, `started` records observed startup, and `settled`
records completion of the ordinary wait. Initial readiness is not task
completion. A timeout, unobserved start or failed wait requires inspection of
the same task, not automatic resending. A normal settled result still is not
a request-correlated complete-answer transcript.

## 4. Handle attention and collect work

When the worker needs permission or a decision, read its screen and tell the
user which pane needs attention. Resume observation after the user handles it.
Changing permission settings or selecting an approval is not part of delegation.

Read long output through core when a terminal capture is insufficient. For
substantial results, ask the worker to write a result file in its own worktree.
Inspect actual changes and validation rather than inferring correctness from
an agent's done status:

```bash
git -C "$WT" status --short
git -C "$WT" diff
git -C "$WT" log --oneline
```

Use enhanced `hitty ask` only when complete request/conversation-correlated
answers are required and its prerequisites are met. Keep its acceptance and
failure behavior distinct from ordinary prompt/read coordination.

## 5. Clean up owned work

Close only the worker's explicitly recorded panes/workspace when the task no
longer needs them. Inspect uncommitted work before removing its worktree.
Preserve branches and deliverables until their disposition is agreed. Never
stop the user's shared Hitty server or core to clean up a worker.

For owned background `hc` children descending from this profile's panes, use
`hitty worker ls [--all]`, `hitty worker show` (in a tab or `--split %PANE
--h|--v`, keeping current focus unless `--activate` is passed), `hitty worker
park` (detaches the view pane while keeping the worker and its PID alive), and
`hitty worker end [--force]` (kills the owned worker and requires `--force` when
live dependent children exist). Foreign `hc` terminals are never modified.
Hiding a view and ending a task are separate operations; follow the bound core
manual's parent/child lifetime contract.
