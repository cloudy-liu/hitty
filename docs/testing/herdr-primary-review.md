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

The three initial deterministic implementation findings are assigned to an isolated
fix worktree for failing-then-passing regression tests. Their final commit and
the later live-acceptance delta require another pinned review. The runtime
cancellation contract and genuine-provider acceptance remain open.

**Additional confirmed P1: screen-only Waiting leaves a pending send alive.**
Focused exploration reproduced the initial review's observation with the public
CLI, actual hc 0.1.21 and a controlled screen-only permission fixture. After
`wait --request` returned exit 3 with `waiting / pending`, the original paste
and Enter reached the fixture 8.514 seconds later, with no further terminal
input and the permission screen unchanged. Hooks and hc still reported idle.
This is an additional missing cancellation path, separate from the final-gate
race. Persist a request/session-specific blocked observation and cancel pending
delivery before returning control, preserving the original send's outcome.
The isolated fix worktree also owns this regression and correction.

The two exploratory private cores and daemons were stopped successfully.
The executed binaries came from `d08ed46`; the relevant collaboration, status
and daemon sources are unchanged through the reviewed `b0ed78b`. This proves
the controlled public transport path, not a specific genuine provider sequence
or approval of an actual protected action. The source-derived final-gate race
remains distinct even after the missing cancellation path is corrected.

The reviewers did not run builds, inspect user credentials, drive live providers,
or independently recheck every native image. Executed runtime, GUI and package
evidence belongs in the [acceptance record](herdr-core-primary-acceptance.md).

## Independent review after the four repairs

Fresh reviewers separately examined
`d3cd85fb98a3d4fcadc9e53469c4805962de4f87...05a9cc9fb7983e329fd6830248e5c8dc46c4e609`,
with particular attention to the repairs since the initial review. This is a
source review of that immutable revision. The
[fix validation record](herdr-primary-review-fixes.md) supplies execution evidence.

### Standards

**No confirmed documented-standard violation.** Ordinary wait now consumes
the live title alongside hook state, as required by the independent detection
inputs in `assets/agent-detection/README.md`. Retained failed-spawn identity
reaches GUI Retry, saved sessions and pending close. Permission observation
preserves the original worker's delivery outcome. Dependency versions and
existing CI action pins remain aligned with the reviewed baseline. Acceptance
uses isolated profiles and cores and distinguishes controlled fixtures from
genuine providers.

**Nonblocking heuristic: possible Primitive Obsession.** Collaboration status
and delivery are string-valued finite states with repeated literal comparisons.
Small enums retaining the serialized values could improve maintainability.
This is a judgement about the series, not a documented-standard breach or
evidence of a new functional regression. It is outside the focused repairs.

Result: zero confirmed violations, one nonblocking heuristic. The reviewer did
not run builds, providers or cores, or independently inspect images.

### Spec

**P1: lost or delayed GUI Spawn replies can still duplicate terminals.** The
spec requires identity-aware reconciliation for uncertain creation. The GUI
reply deadline is 15 seconds, while hc creation permits 30 seconds. A late
successful creation can remain alive after a plain GUI timeout omits the
retained identity. GUI Retry then creates a fresh pane. EOF/reset can also
automatically restart and repeat Spawn. The acknowledged-error repair does
not cover lost replies. Reserve a client-visible identity before creation and
exercise delayed/lost replies through Retry, persistence and close. This
finding is source-derived; the review did not reproduce it live.

**P1: final-gate conversation ordering remains unresolved.** A replacement
conversation requests asynchronous cancellation, but the human-draft gate can
release before hc receives it. Its final predicate checks terminal status,
not the Agent conversation. Screen-block cancellation fixes the missing path;
it does not establish atomic conversation/epoch safety. Keep adversarial
gate-release acceptance open.

**P1: genuine-provider acceptance remains incomplete.** The spec requires two
successive real Claude asks and two successive real Codex asks with complete,
correlated replies. The genuine record proves one exact Codex ask; native
done blocks the next, Claude fails at its provider, and large-answer and
same-directory shared-client cases remain unproved.

The four focused repairs trace correctly: live title input, stale human Stop
rejection, retained identity for acknowledged attach failure, and matching
screen-block cancellation with truthful delivery results. No additional
defect in those four repairs or confirmed scope creep was found. Result:
three open Spec findings, including one new Hitty lifecycle defect and two
previously recorded runtime/provider requirements. Subsequent changes need
their own final-delta review.

## Spawn reservation and final verification review

Subsequent independent reviews tracked the Milestone B durable spawn-reservation
corrections through final code commit `f2042ec9ba0d102a11fba433b863daf6db398134`:

- **Initial `1bf2514` / `eb7a048` review:** Confirmed pre-creation reservation
  in `spawn-reservations.json` and layout pre-saving in `TreeSync`, plus the
  Unix stale-socket crash-restart fix and Linux/macOS/Windows CI test fixes in
  `eb7a048`. Identified four remaining defects: closed-record blocking on
  reopen, delayed background-ticker recovery on immediate Retry, CLI
  `PaneClient::spawn` reservation parity, and indefinite split-tree holding
  after unreserved leaf failure.
- **Follow-up `fe63092` review:** Confirmed all four defects resolved, and
  identified two moderate edge cases (`hc::Session::close` leaving
  `spawn-reservations.json` in `State::Started` on natural exit; pre-`hc_lifecycle`
  failures wedging `Started`) plus four minor fixes (`retained_spawn_error`
  double wrapping, restored-screen banner parity on reserved spawns, saving
  split tabs when unreserved leaves fail, and avoiding 25 ms `workspaces.json`
  rewrites while polling `pane_is_saved`).
- **Verification review (`fe63092...3cad0d3`) and cleanup (`f2042ec`):** Fresh
  parallel Standards and Spec reviewers confirmed all six findings from
  `fe63092` were resolved with zero Critical, Moderate, Spec-gap, or Spec-drift
  findings. Two minor polish items noted in that verification pass (removing an
  unreachable `revert_unused` copy in `ClientMsg::SpawnNativeSsh`, gating
  `hc_lifecycle::identities()` on `reserved.is_some()` in `Spawn` error cleanup,
  and logging `spawn_reservations::close` failures before `hc_lifecycle::close`)
  were cleaned up and re-verified at `f2042ec`.

Milestone C runtime contract gaps (Codex `done` vs `hc` exact-idle predicate
and final-gate session/epoch ordering) and Milestone D genuine-provider and
platform release gates remain open.
