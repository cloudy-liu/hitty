# Herdr-core primary backend independent review

Review date: November 29, 2026. Both reviewers used independent fresh contexts
and read-only source inspection. This record describes the reviewed revision,
not an approval of subsequent fixes or release acceptance.

- Base: `d3cd85fb98a3d4fcadc9e53469c4805962de4f87`.
- Head: `e230b72f51741fd7a320a2eeb0539f6b0770b83a`.
- Command: `git diff d3cd85fb98a3d4fcadc9e53469c4805962de4f87...e230b72f51741fd7a320a2eeb0539f6b0770b83a`.
- Spec: [accepted primary backend scope](../specs/herdr-core-primary.md).

## Standards

**P2: ordinary `wait` drops OSC title input for hooked Agents.**
`crates/hitty-cli/src/commands.rs` fetches the pane record only when no hook
entry exists, so a hooked Agent's screen reader receives an empty title.
This conflicts with `assets/agent-detection/README.md`, which treats screen
text, OSC title and progress as independent detection inputs. A stale Done hook
and a current Codex `Action Required` title can make ordinary `wait` disagree
with `peers` and the GUI. Preserve the current title and cover this combination
through the public CLI. No other confirmed standard breach or actionable
baseline smell was found; tool-enforced checks were outside this source review.

## Spec

**P1: a delayed human Stop can finish a newer ask and publish false idle.**
`crates/hitty-core/src/daemon/collaboration.rs` rejects a foreign ask envelope
or mismatched turn IDs, but a duplicate Stop for an earlier plain human prompt
without a turn ID passes. It can finish the current ask as `uncorrelated_reply`
and publish idle while that ask is working. Preserve the active human prompt
identity and reject foreign completion before changing state or publishing it.

**P1: GUI Retry loses identity after the first hc attach fails.**
The daemon persists the created terminal but returns only an error string.
The pending GUI pane therefore lacks a recovery identity, and Retry performs
a new spawn. Carry the retained identity through the error, Retry and pending
close. The existing daemon recovery test explicitly discovers and attaches the
original pane; it does not exercise the GUI's failed-spawn actions.

**P1: cancellation lacks ordering at the final hc delivery gate.**
Local replacement sets a flag, which the send worker polls every 25 ms before
writing the cancellation frame. A draft can release before the frame reaches
hc, whose final predicate checks idle but has no Agent session or epoch.
This is a source-derived concurrent schedule, not a live reproduction.
A final session-aware predicate or another proven ordering contract is needed.
The existing held-draft cancellation fixture does not cover that schedule.
Sending cancellation synchronously or delaying Hitty's idle publication alone
does not serialize independent native status writers and other viewers.

Genuine-provider acceptance remains incomplete, including the already known
native Codex `done` versus hc exact-idle contract. Controlled Agent fixtures do
not satisfy the required successive genuine Claude/Codex conversations.
No scope creep was identified.

## Follow-up and limits

The three deterministic implementation findings are assigned to an isolated
fix worktree for failing-then-passing regression tests. Their final commit and
the later live-acceptance delta require another pinned review. The runtime
cancellation contract and genuine-provider acceptance remain open.

A separate observation is under focused investigation: request-specific wait
can return screen-only Waiting without cancelling a pending daemon send. The
initial reviewer did not establish a live-provider sequence and did not count
this observation as another confirmed defect.

The reviewers did not run builds, inspect user credentials, drive live providers,
or independently recheck every native image. Executed runtime, GUI and package
evidence belongs in the [acceptance record](herdr-core-primary-acceptance.md).
