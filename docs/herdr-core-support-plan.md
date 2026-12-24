# Herdr-core support: scope and delivery decisions

Status: product scope accepted; runtime, lifecycle and collaboration integrated
on 2026-11-29 (Asia/Shanghai). Native application, genuine Agent, workspace and
platform acceptance are in progress. The maintainer plans to review on
2026-11-30; release tagging and publication follow that review and the agreed
acceptance gates. See the [integration acceptance record](testing/herdr-core-primary-acceptance.md).

Current checkpoint: Settings/Runtime (A) and Identity/Lifecycle (B) —
including durable pre-creation spawn reservation, Retry/reopen recovery,
natural-exit retirement, CLI parity, and independent Standards/Spec review
through `f2042ec` — are complete and verified. Continuous genuine-Agent
enhanced ask collaboration, its exact-idle predicate rejecting Codex `done`,
and the core's final conversation-epoch delivery gate remain release blockers (Milestones
C and D). Existing issue #23 stays open and PR #46 stays draft; the historical
audit below describes the starting point, not the current tracker state.

Natural-language pane discovery is required after explicit skill activation.
Install the Hitty skill once, then invoke it in each participating conversation
before asking “看下右边 Qoder 的进度？” The Agent must find the intended
neighbor and report its actual output. The maintainer selected user-controlled
installation and activation on December 2. The CLI exports its version-matched
skill with `hitty --skill` and gives new panes the matching CLI path.
Complete natural-language readback still needs execution evidence.

## App/core boundary accepted on 2026-12-03

Use herdr-app's separation: Hitty owns workbench/layout and pane resolution;
core owns terminal execution, identity, input queues, messaging and waiting.
The explicitly activated Hitty skill composes `peers` runtime discovery with
the bound core's send/wait/read workflow. This ordinary messaging path does
not require Hitty conversation hooks. Core's default send already accepts
`done` while retaining its draft and blocked guards; the existing enhanced
ask adapter adds the narrower exact-idle predicate.

Keep complete-answer extraction as an upper-layer provider adapter. The
strong request/conversation guarantees remain separately open acceptance
items; they do not justify building a second input queue in Hitty. Provider
submission fixes and atomic final-delivery identity checks belong at the
core-owned queue and require a reviewed runtime extension. Herdr TUI supplies
interaction references. The current runtime pin and lifecycle rules remain.

The [specification](specs/herdr-core-primary.md) and
[ADR 0002](adr/0002-herdr-core-primary-backend.md) record the current boundary.
The historical contract investigation below still applies to enhanced ask.

## Accepted in this discussion

- Herdr-core becomes Hitty's primary backend for terminal execution, terminal
  identity, lifecycle, and agent messaging/waiting. Hitty retains its UI and
  layout. See [ADR 0002](adr/0002-herdr-core-primary-backend.md).
- Settings offers one-click installation of herdr-core. Successful installation
  and compatibility validation select herdr-core as the primary backend.
  Reuse an existing compatible installation; show Enable in that case.
  Install an officially distributed, fixed validated version only when
  missing. Runtime updates are a separate explicit operation.
- Preserve the existing terminal experience: Tab completion, Up-arrow command
  history, command suggestions, tabs, splits, and normal shell interaction.
  Behavioral parity is a release requirement, not a claim that every path has
  already been tested. Keep the user's selected shell and its configuration.
- Switching to herdr-core affects newly created local panes. Existing panes
  keep their current engine and running processes until they close naturally;
  enabling the backend must not restart or recreate them.
- This release completes local-pane support. Managed SSH and WSL keep their
  existing backends. Remote deployment and identity/recovery unification are
  outside this release's scope.
- Reuse the default shared core. Hitty owns only its labelled terminals and
  connection; enabling or disabling it does not stop or update other work.
- A new pane may fall back to native only when it is known that an hc
  terminal was not created. Show the actual backend and the reason. Existing
  hc panes reconnect to their original terminal; never substitute an empty
  shell. Selecting native applies to future panes and preserves existing hc
  panes and their recovery.
- This release must demonstrate a real Claude/Codex collaboration roundtrip:
  target the neighboring agent, send a task, wait, and return its full answer.
  Permission prompts return control to the user. Keep Hitty status detection
  and answer extraction as adapters for capabilities hc does not provide;
  integrate the useful parts of #46/#48 around this boundary.

## Verified starting point (before this implementation)

The live GitHub repository is `cloudy-liu/hitty`. Its current `main` is
`d3cd85fb98a3d4fcadc9e53469c4805962de4f87` (PR #72). The latest published
release is v0.5.4, published on 2026-11-27 at 22:05 Shanghai time; no draft
release exists. The local checkout is on `fix/sidebar-zero-session-folders`
and has unrelated, untracked visual evidence. Implementation should start
from current `main` in an isolated worktree once the design is agreed.

| Work item | State on 2026-11-29 | What it actually covers |
| --- | --- | --- |
| [#23](https://github.com/cloudy-liu/hitty/issues/23) | Closed | Stage-one local pane engine spike, with later product decisions explicitly deferred. |
| [#30](https://github.com/cloudy-liu/hitty/pull/30) | Merged | Optional local herdr-core PTYs, recovery, ownership isolation, and native fallback. |
| [#46](https://github.com/cloudy-liu/hitty/pull/46) | Open, draft, conflicting with main | `hitty ask` / `peers`, pane targeting, and hook-reported answers; does not automatically select herdr-core. |
| [#48](https://github.com/cloudy-liu/hitty/pull/48) | Open, based on #46 | CLI status detection shared with the GUI; hookless agents and permission/session guards. |

At the initial audit the only open issues were #24, #25, and #26, concerning appearance preview,
sidebar group icons, and pane cards. There was no open issue specifying full
herdr-core productization. PR #48's mergeable state applied to
`feat/agent-ask`, not current `main`. Both open PRs were last validated on
their November 17 heads.

On November 29 the maintainer requested reuse of the existing records. Issue
#23 is reopened with the [accepted specification](specs/herdr-core-primary.md)
and A-D dependency graph. Existing PR #46 is the combined delivery record;
#48's source and ancestry are integrated into its branch, which caused GitHub
to mark #48 merged into that branch. This is not a merge into `main` or a release.
Duplicate issues #73-77 were closed and point back to #23.

Implementation runs in independent worktrees. The integration branch is
`feat/herdr-core-primary`; it fast-forwards the existing PR's `feat/agent-ask`
remote branch without rewriting the original PR history. A and B implement
runtime/Settings and identity/lifecycle respectively; C follows B's identity
seam; D verifies the combined product and release gates.

## Historical stage-one decisions

These describe the shipped optional-engine spike. The accepted Settings,
installation and collaboration scope above supersedes its product boundary.

- Native is the default engine. Selecting herdr-core affects newly created
  local panes; SSH and other remote paths retain their current backends.
- Hitty discovers a separately installed `hc`. Missing or incompatible cores
  produce a diagnostic and fall back to native. Hitty does not install,
  bundle, or upgrade the core.
- The adapter uses the user's default core, generation 1, with a minimum
  core version of 0.1.15. This compatibility floor is not a new dependency pin.
- Hitty retains its daemon, GUI protocol, replay, hooks, and screen detection.
  Ownership labels distinguish Hitty panes from other terminals in the core.
- Daemon shutdown detaches owned terminals. Startup recovers their terminal
  and pane identities. Explicit close removes only the owned terminal.
- The spike uses `keep=false`; restarting a dead shell is not part of its
  recovery promise. The final recovery policy remains a product decision.

See [the spike acceptance](testing/herdr-pane-engine.md),
[its review](testing/herdr-pane-engine-review.md), and
[source provenance](provenance/herdr-pane-engine.md).

## Evidence and remaining gaps

The existing local engine has Windows acceptance for real Claude/Codex
messaging, Chinese IME, Shift+Enter, Cmder, GUI reconnect, and an isolated
core restart retaining the same terminal and shell PID. Real core runtime
acceptance on macOS/Linux and swapping the core binary to another version
remain unverified in that record.

The ask/status PRs have isolated stand-in and scripted-screen tests, but no
recorded live-agent messaging acceptance. Their old green checks do not
validate integration with current `main`, including subsequent remote-pane,
agent-resume, and hook changes.

### Terminal parity to verify

The current user's selected shell is CMD with the Cmder Hitty startup wrapper;
prompt editing, Tab completion, and history search are enabled. Use an
isolated copy of this configuration for the primary Windows comparison.

| Behavior | Existing evidence | Required comparison for this change |
| --- | --- | --- |
| Tab completion menu, grey suggestions, Ctrl+R | Implemented in Hitty's GUI without an engine branch | Same commands, files, input, selection, and cancellation on native and hc |
| Up/Down command history | Input is delegated to the selected shell; old real-hc Cmder Up+Enter test passed | Current Cmder startup wrapper, repeated commands, draft restoration, and a new/reopened pane |
| Shell setup | Both engines use the prepared command, environment, and shell integration | Same shell/profile, PATH, cwd, prompt, aliases, and commands |
| Text and Agent input | Old Windows hc tests cover Shift+Enter and Chinese input | Current application: IME, paste, Ctrl+C, selection, and actual Claude/Codex input |
| Tabs, splits, resize, appearance | Hitty retains layout and rendering | Same application scenes and keyboard actions; theme/resize while attached |
| Restart and recovery | Old hc tests preserve the terminal and shell PID | Current GUI/daemon restart, history, output replay, and explicit close |

Do not equate code sharing with completed acceptance. In particular, the old
Cmder test used its vendor initialization rather than the current optimized
startup wrapper. Per-pane bash/zsh history retirement on preserved hc panes
and closing a pane while hc is unreachable are code-review concerns requiring
targeted verification; neither is a reproduced defect yet.

### Reusing the open PRs

The recommendation is to reuse their targeting, ambiguity rules, permission
guards, result semantics, and regression cases after the backend contract is
agreed. Their implementation currently creates a Hitty reply/turn store,
injects PTY paste, and detects status through Hitty hooks/screens. It does not
delegate collaboration to hc. The managed-SSH proxy also lacks transport for
those proposed reply/turn fields, and `hitty wait` does not share all of #48's
screen-status behavior. Therefore merging the PRs unchanged does not complete
the accepted primary-backend objective.

### Initial runtime and collaboration investigation

Read-only inspection found installed `hc 0.1.21`; the previous Hitty acceptance
used 0.1.15. This discovery does not itself approve a dependency/runtime
upgrade or prove the newer runtime compatible with the complete application.
Versioned upstream release manifests exist for both versions, generation 1,
covering Windows x86_64, Linux x86_64/ARM64, and macOS x86_64/ARM64.

The official installer can update an existing installation and restart its
core. The Settings design therefore needs an explicit reuse/update policy
before invoking an installer. A different executable path alone does not
isolate a core; its endpoint/session controls runtime ownership.

Upstream 0.1.21's messaging/wait APIs expose status and turn outcomes, not a
complete Agent answer-text store. Core Agent status is reported through OSC
7501 in terminal output; there is no external status-set RPC or replacement
for Hitty's hookless screen detector. The accepted primary-backend direction
must preserve these missing presentation/reporting capabilities through a
defined adapter contract. It does not authorize dropping Hitty detection or
assuming that changing the PTY automatically supplies Agent answer retrieval.

At the initial audit, Hitty had hook helpers capable of writing to a pane's
actual terminal output, but lacked the OSC 7501 bridge. The integrated
implementation now publishes accepted hook state after resolving the owning
pane and Agent conversation; controlled real-core regression evidence is in
[the collaboration record](testing/herdr-agent-collaboration.md). Genuine
provider acceptance remains separate. Viewer input cannot substitute for
terminal-output reporting.

### Runtime contract found during real Codex acceptance

Codex 0.172.0 emits native OSC 7501 `done` after the Hitty hook reports its
accepted completion. That state can persist until human interaction. The
pinned hc 0.1.21 `terminal.send` predicate accepts only exact `idle` or
`working`; its final guarded send correctly refuses `done`. Reading, waiting,
or focusing a terminal does not provide a supported status acknowledgement.

An earlier `done` observation cannot authorize a later unconditional send or
`idle` overwrite: a new working turn or permission dialog may have appeared
while hc was protecting a human draft. Keep the rejection explicit. The
smallest compatible runtime extension is an `idle | done` predicate checked
under hc's existing state lock after the draft/quiet gate. A future runtime
change must be reviewed and validated separately; it has not been installed
or substituted into this delivery. The complete real-provider workflow stays
a release blocker, tracked in existing issue #23 and PR #46.

### Conversation ordering at delivery

The other required runtime contract is an Agent conversation/epoch predicate
at the final delivery gate, or an alternative ordering guarantee covering all
relevant output writers and viewers. Hitty's cancellation notification is
asynchronous. A human draft can release after Hitty accepts a replacement
conversation but before hc receives cancellation. The current final predicate
can then allow the old request into a different conversation. This is a
source-derived concurrent schedule, not a reproduced genuine-provider event.

A Hitty-only mutex, synchronous cancel write or delayed Hitty idle publication
does not itself serialize independent native Agent status and other viewers.
Retain the original worker's delivered, rejected, cancelled or uncertain
result; cancellation is not proof that no input was sent. The negotiated
runtime API and conversation source need a separate reviewed design. The
official 0.1.21 pin remains unchanged.

Before closing collaboration and release acceptance, prove the following:

- After the draft/quiet gate, allow idle or done and reject working, blocked,
  unknown/cleared, error, exited, lost and removed targets without pasted input.
- Hold a human draft, change done to working and separately to blocked, then
  release the gate and prove refusal in both cases.
- Release the gate concurrently with conversation replacement. Cover cancel
  arriving before, during and after delivery reservation; the old request
  must not enter the new conversation.
- Preserve truthful delivery outcomes when cancellation loses the race.
  Repeating a wait with the same request must not resend it.
- Complete two successive genuine Claude and Codex asks, large replies,
  timeout/resume, permission handoff and same-directory shared Codex routing.

Those contracts do not resolve the separately observed unsubmitted composer
drafts or the configured Claude provider's HTTP 502. Each remains in the
[genuine-Agent record](testing/herdr-real-agent-acceptance.md). No forced send,
unguarded send, synthetic acknowledgement, late idle overwrite, automatic
resend or extra Enter substitutes for these acceptance results.

## Implementation sequence

1. Start an isolated worktree at current `main`, integrate the ask/status
   changes, and preserve newer lifecycle, activity, and resume behavior.
2. Add passive runtime discovery, verified installation, live enablement
   checks, explicit actual-backend diagnostics, and the Settings flow.
3. Preserve engine identity/recovery for existing panes, make fallback
   unambiguous, and exercise close/reconnect failure cases.
4. Route hc collaboration through its terminal identities and message/wait
   capabilities. Keep session-safe answer extraction and permission/status
   adapters. Validate real Claude/Codex and native compatibility.
5. Run the locked workspace/updater checks, native/hc terminal parity,
   actual matching UI captures, platform package acceptance, then prepare
   the release draft and publish after the acceptance gate passes.

Retain the accepted spike's ordinary exit policy (`keep=false`) and shared
core ownership. Live takeover by unrelated viewers and remote-core unification
are not added in this release. Implementation details must preserve those
boundaries; any newly discovered product trade-off returns to discussion.

Confirmed domain terms will be recorded in `GLOSSARY.md`; hard-to-reverse
architectural trade-offs receive an ADR when agreed. The target architecture
supersedes the spike's optional-only product boundary; the spike remains the
description of the currently shipped implementation.

## Existing delivery constraints

Preserve source attribution and licenses. Keep dependency versions, pinned
Git revisions, and CI action versions on the reviewed baseline unless the
maintainer separately requests and validates a change.

Use locked workspace/updater checks and isolated public application/CLI
acceptance. Visual changes require matching actual Before/After application
captures under `docs/testing/images/`. Follow the existing four-target
release process, verify all twelve program assets plus checksums, assemble
a draft, and publish explicitly after the agreed platform acceptance.

See [contributor guidance](../AGENTS.md),
[validation](testing/README.md), and
[release procedure](maintenance/hitty-release.md).
