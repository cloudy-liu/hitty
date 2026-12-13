# Sidebar Diff refresh after a commit

Baseline: `d3cd85fb98a3d4fcadc9e53469c4805962de4f87`.

## Expected behavior

- An external commit updates the sidebar's branch and Diff totals without
  opening Diff, activating the window, or waiting for an Agent turn to end.
- Committing every change removes the Diff totals. A partial commit keeps the
  remaining staged and unstaged changes, using `git diff --numstat HEAD`.
- Sessions in the same worktree share its observation; another repository or
  linked worktree retains its own totals.
- Reuse the existing Git directory watcher and 250 ms debounce with a 1 s
  maximum burst wait. Normal local operation does not poll Git.
- Sidebar-only observation reads the lightweight branch and numstat snapshot;
  detailed Source Control status remains demand-driven.
- Unavailable watches retry at the existing 10 s interval and reconcile the
  sidebar at each attempt. Healthy watches have no retry timer. Re-establishing
  a watch reads the state after installation to close the startup gap.
- Closing a sidebar or its window releases its subscriptions. Existing command
  boundaries, window activation and Native SSH refresh remain available.

## Native reproduction

Build each revision with the locked baseline dependencies, then copy its binary
and adjacent runtime DLLs before building the other revision:

```powershell
cargo build --locked --features markdown-visual-tests --bin hitty-app
python scripts/sidebar-diff-refresh-native.py <baseline>/hitty-app.exe `
  docs/testing/images/sidebar-diff-refresh --phase before
python scripts/sidebar-diff-refresh-native.py <implementation>/hitty-app.exe `
  docs/testing/images/sidebar-diff-refresh --phase after
python scripts/sidebar-diff-refresh-native.py <implementation>/hitty-app.exe `
  docs/testing/images/sidebar-diff-refresh --phase after --worktree --sessions
```

Each run creates an isolated repository and application profile. The single
session scene closes its document and has no right panel; the shared-session
scene uses the existing six-session README fixture and its Files panel. Git
writes run in a child process with `CREATE_NO_WINDOW`: opening a console would
activate a different window and could mask the bug through the focus refresh.

All images use `scripts/capture-native-window.ps1` (PrintWindow), a 1000 x 700
logical viewport, 200% display scale and the same dark preset. Posted input
does not move the real pointer. Captures are checked for a valid window size
and the Diff area's colored pixels; partial commits must also change that
area's fingerprint while retaining nonzero totals. The screenshots are
visually inspected to verify their actual numbers.

## Verification

The baseline retains `+2 / -1` five seconds after a clean external commit.
The implementation removes those totals and updates `+2 / -2` to `+1 / -1`
after committing one of two changed files.

Application regression tests use real Git repositories and quiet panes through
the daemon protocol, observe session Git totals and rendered sidebar controls,
and exercise shared sessions, partial commits, independent linked worktrees, and
the original observing window moving elsewhere and then closing. The shared
session test first failed on the baseline with `commit must clear both sidebar
badges without clicking Diff`. The cross-window test first failed on the initial
implementation with `remaining window must refresh without the owner's pane`.
All three pass on the final implementation.

The two-axis review found that a pane-owned refresh could lose a shared-window
update or an in-flight retry. Refreshes now land through the shared application
cache. The watch records its actual owning window, and globally increasing
attempt IDs reject retired opening results even when a watch is recreated.
Standards and specification re-reviews found no unresolved issues. The simplify
and ponytail review passes removed the pane lookup/delegation and redundant
subscription replacement; no further worthwhile cuts were identified.

Passed locally on Windows:

- `cargo fmt --all -- --check`
- `cargo check --locked --workspace --all-targets --features updater`
- `cargo test --locked --workspace`: 3367 passed, 13 ignored.
- `cargo test --locked --features updater --bin hitty-updater`: 32 passed,
  1 ignored.
- `cargo test --locked --bin hitty-app git_refresh_tests -- --test-threads=1`:
  all three application regression tests passed.
- `python scripts/sync-agent-detection.py --check` and its four script tests.
- `bash .github/scripts/check-host-boundary.sh` and Python syntax compilation.

The native runs' measured Diff-area results are alongside their images in
`*-result.json`. Build identities and the verification summary are recorded in
[records/sidebar-diff-refresh/verification.json](records/sidebar-diff-refresh/verification.json).

## Evidence

An external clean commit with only the sidebar and a quiet terminal open:

| Before | After |
| --- | --- |
| <a href="images/sidebar-diff-refresh/before-committed.png"><img src="images/sidebar-diff-refresh/before-committed.png" width="360" alt="Before: clean commit retains +2 -1"></a> | <a href="images/sidebar-diff-refresh/after-committed.png"><img src="images/sidebar-diff-refresh/after-committed.png" width="360" alt="After: clean commit automatically removes the counts"></a> |

An external clean commit in a linked worktree shared by six sessions:

| Before | After |
| --- | --- |
| <a href="images/sidebar-diff-refresh/before-worktree-sessions-committed.png"><img src="images/sidebar-diff-refresh/before-worktree-sessions-committed.png" width="360" alt="Before: six sessions retain stale worktree counts"></a> | <a href="images/sidebar-diff-refresh/after-worktree-sessions-committed.png"><img src="images/sidebar-diff-refresh/after-worktree-sessions-committed.png" width="360" alt="After: all six session counts clear automatically"></a> |

Partial commits retain the real remainder:
[single session](images/sidebar-diff-refresh/after-partial-committed.png),
[shared linked worktree](images/sidebar-diff-refresh/after-worktree-sessions-partial-committed.png).
