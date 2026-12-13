# Herdr-core primary backend

Accepted scope: 2026-11-29, Asia/Shanghai. Implementation and release acceptance
are tracked separately; acceptance below is required, not a statement of results.

Tracker: existing issue #23 and implementation PR #46. PR #48 is integrated into
that delivery. Reuse these records; do not open new issues or PRs for this work.

## PR #46 delivery scope (2026-12-12)

The maintainer narrowed this delivery to everyday communication between
visible local splits through the explicitly activated Hitty skill. This takes
precedence over the broader delivery matrix below for #46.

- Any split can initiate a request. Resolve a direction from that caller,
  optionally match an agent by name, and use the same pane for follow-up reads.
- Support a one-way instruction, a review with a bounded wait and a summary
  of visible results, and read-only progress checks. Demonstrate successive
  requests and a separately initiated request in the reverse direction.
- When requested, open a visible split, launch the chosen interactive agent
  and confirm readiness before assigning a task. Leave permission decisions
  and user drafts untouched. Refuse plain shells and suspended agent input.

Full Herdr TUI parity, background worker management, worktree automation,
general layout controls and hook-correlated complete answers are outside
this workflow. Their separate correctness requirements still apply wherever
those features are shipped. Existing implementation and acceptance records
below document the earlier, broader plan.

## App/core responsibility boundary (accepted 2026-12-03)

Hitty follows herdr-app's upper-layer boundary. It owns the workbench, visible
layout, focus and relative pane discovery. Core owns hc terminal execution,
identity, input queues, draft protection, messaging, waiting and parent/child
lifetime. Herdr TUI is an interaction/compatibility reference, not a second
runtime to transplant. See [ADR 0002](../adr/0002-herdr-core-primary-backend.md).

The explicitly activated Hitty skill queries `peers` for actual runtime and
core addresses, then uses `prompt`, optional waiting, and `capture` for ordinary
neighbor coordination. The bound core CLI's manual is loaded only for explicit
core workflows such as background children and remote execution. Ordinary messaging can begin without conversation
hooks and from reported `done`; core's default permission and draft protection
still apply. New hc panes receive `HITTY_HC_CLI` so another installed CLI on
PATH cannot silently select the wrong runtime.

The enhanced `ask` adapter retains its complete-answer/request/conversation
contract. The busy/unknown rejection, atomic conversation protection and full
answer requirements below apply to that enhanced contract, not to a new
Hitty-owned queue for ordinary core messaging. Its remaining gates are not
waived. Core input fixes and final-delivery identity checks need a separately
reviewed runtime change with capability negotiation; the 0.1.21 pin stays.

## App alignment scope (accepted 2026-12-08)

Herdr TUI remains the maintainer's familiar workflow and compatibility baseline.
Herdr App is the primary reference for workbench design, and herdr-core owns
execution and coordination. Preserve the useful TUI workflows through that
App/Core division. Existing GUI features and core capabilities are not missing
merely because Hitty lacks a corresponding convenience command.

The December 6 comparison used PR #46 at `de13f1c`, installed Herdr App 0.1.10
and hc 0.1.21, plus the then-current official App documentation. Implementation
must check the pinned runtime's capabilities instead of assuming newer upstream
features are available. A missing acceptance receipt is not a confirmed defect.

| Sequence | Workstream | Existing foundation | Required completion |
| --- | --- | --- | --- |
| 1 | Natural-language neighbor coordination | Explicit skill, peers, plain prompts, capture; historical real Qoder messaging | Genuine successive tasks, progress-only reads, permission handoff and truthful outcomes |
| 1 | Consistent status and attention | Screen/hook reconciliation and visible-agent status | GUI/CLI agreement, blocked/error/exit distinction, correct agent ownership |
| 1 | Reading and waiting | Capture/wait plus core read and output/child waits | Long-output guidance, honest completion, timeout inspection without resending |
| 1 | Enhanced complete answers | Request/conversation-bound ask adapter | Existing provider, large-answer, shared-client and final-delivery gates remain open |
| 2 | Named agent launch | Splits, program launch and core templates/names | Directory/role/name/task workflow with readiness distinguished from creation |
| 2 | Background workers in the workbench | Core children, lifetime and background execution | Owned worker list, parent relation, temporary inspection, show in a pane, park without termination |
| 2 | Workbench command parity | Existing GUI focus, zoom, resize and swap | Explicit-target public actions usable by agents as well as people |
| 2 | Lifetime and recovery | Verified identity/reconnect work | Clear close-window, park-view and end-task semantics across visible/background transitions |
| 2 | Worktree workflow | Existing GUI worktree support and skill isolation guidance | Create branch/worktree, start writer, inspect changes and clean up owned work coherently |
| Later | Remote parity | Existing SSH/WSL and core machine operations | Separately scoped remote discovery, delegation and reconnection; no migration in this local delivery |

Sequence 1 stabilizes daily coordination first. Sequence 2 follows with the
background-worker/workbench connection as its first priority. Keep one tracker
and the existing PR; do not describe the entire matrix as delivered by a partial
implementation. Mods and a new extension system are not prerequisites.

## Delivery task graph

- [x] **A — Runtime and Settings:** verified install/reuse, live compatibility,
  selected backend, progress/errors, localized controls and native UI evidence.
  Ready independently of B.
- [x] **B — Identity and lifecycle:** actual backend diagnostics, persistent hc
  identity, safe recovery/fallback, disconnected close, history and display/input
  parity. Ready independently of A. Durable pre-creation identity reservation,
  layout pre-saving, Retry/reopen persistence, CLI parity, natural-exit
  retirement, and pre-`hc_lifecycle` failure rollback are complete and verified
  through final source revision `f2042ec`.
- [ ] **C — Collaboration:** core-native skill messaging and discovery, plus
  enhanced answer-adapter acceptance: hc send/wait, accepted-state publication,
  correlated complete answers, permission safety and resumable waits. Uses B's identity
  seam and integrates the existing #46/#48 code. Genuine provider acceptance
  remains part of D. Genuine Codex reports exposed the enhanced adapter's
  exact-idle condition rejecting reported `done`; ordinary core send accepts it.
  Independent review also found that asynchronous cancellation cannot guarantee session identity
  at the core's final delivery gate.
- [ ] **D — Acceptance and release:** public app/CLI parity, real-agent roundtrips,
  locked workspace/updater checks, independent code review, platform assets and
  release acceptance. Blocked by A, B and C.
- [ ] **E — App workbench alignment:** named launch, owned background-worker
  discovery and viewing, public layout actions, lifetime semantics and worktree
  workflow. Follow sequence 1; track implementation and acceptance separately.

## Problem Statement

Users moving from Herdr TUI need the same practical ability to find agents,
delegate successive tasks, inspect progress and results, and resume work in
Hitty. Runtime installation and local terminal recovery have been implemented,
but ordinary collaboration still needs complete genuine-provider acceptance.
Background core workers are not yet integrated into an equivalent App workbench
workflow, and some GUI operations lack public agent-facing commands. The enhanced
answer adapter also has unresolved, separately tracked runtime guarantees.

## Solution

Offer one action in Settings to install and enable herdr-core, or enable an
existing compatible installation. After successful live validation, use hc for
new local panes while retaining Hitty's shell setup, terminal interaction and
layout. Keep existing work running through selection changes and reconnection.
Allow a user or agent to address a neighbor, deliver a task safely, wait, inspect
its result and continue the conversation. Distinguish terminal output from an
exact request-bound complete answer. Make owned background workers discoverable
and viewable through Hitty, with coherent launch, layout, worktree and lifetime
operations. Human permission prompts remain human decisions.

## User Stories

1. As a Hitty user, I want to enable herdr-core in Settings, so that I can use the backend without editing configuration.
2. As a user without hc installed, I want one action to install and enable a validated release, so that setup is straightforward.
3. As a user with compatible hc installed, I want Hitty to reuse it, so that setup does not replace or upgrade my runtime.
4. As a user with an incompatible runtime, I want a clear explanation and recovery action, so that enabling cannot silently fail.
5. As a user on a slow network, I want installation progress and a useful failure state, so that I know whether to wait or retry.
6. As a user whose download was interrupted or corrupted, I want installation to leave the prior selection intact, so that my terminals continue to work.
7. As a user enabling hc, I want both the installed binary and running core checked, so that a stale shared core cannot masquerade as compatible.
8. As a user with active panes, I want changing the selected engine to affect new local panes only, so that existing commands are not restarted.
9. As a user selecting the built-in engine again, I want existing hc panes to remain reconnectable, so that switching does not lose work.
10. As a user of other hc clients, I want Hitty to reuse the default shared core and manage only its own terminals, so that unrelated work is untouched.
11. As a terminal user, I want my selected shell, working directory, profile, aliases and environment retained, so that switching backends feels familiar.
12. As a Cmder user, I want the existing optimized startup wrapper and Clink configuration preserved, so that history and completion behave as before.
13. As a keyboard user, I want Tab completion and its menu to work, so that command entry stays efficient.
14. As a keyboard user, I want Up/Down command history and draft restoration to work, so that I can repeat commands reliably.
15. As a terminal user, I want command suggestions and Ctrl+R history search to work, so that enabling hc does not remove input assistance.
16. As a multilingual user, I want IME, paste, Shift+Enter and Ctrl+C to work, so that ordinary terminal and agent input stays reliable.
17. As a user organizing work, I want tabs, splits, focus and resize to work, so that backend selection does not change my layout workflow.
18. As a user changing appearance, I want the terminal's reported colors and dimensions updated, so that attached programs see the current display.
19. As a user whose hc cannot start a new terminal, I want a visible built-in fallback only when no terminal was created, so that I do not get duplicate tasks.
20. As a user whose terminal creation result is uncertain, I want an explicit error and identity-aware recovery, so that a retry cannot silently create another shell.
21. As a user of an existing hc pane, I want reconnection to the same terminal, so that transport loss never opens a blank replacement shell.
22. As a user restarting Hitty, I want terminal identity, running processes and history preserved, so that I can resume the same work.
23. As a user closing a pane while hc is unavailable, I want that close remembered, so that the terminal cannot unexpectedly reappear later.
24. As a user troubleshooting a pane, I want the actual backend and fallback reason visible, so that a native fallback cannot be mistaken for hc.
25. As a user of managed SSH or WSL, I want the existing backend preserved, so that this local feature does not change remote behavior.
26. As a collaborating agent, I want to find peers by relative position or an unambiguous name, so that I can address the intended pane.
    After installing the Hitty skill, the user explicitly activates it once
    in a local Agent conversation. “看下右边 Qoder 的进度？” must then find
    the right-hand Qoder in its own tab and report its actual latest output.
    The user supplies no CLI instructions or pane ID. Skill installation and
    activation are user-controlled. A progress query leaves the target's
    input untouched.
27. As a collaborating agent, I want busy, unknown and permission-blocked targets rejected before delivery, so that a task cannot become an accidental approval.
28. As a user typing a draft, I want hc's guarded message delivery retained, so that automation does not immediately overwrite my input.
29. As a collaborating agent, I want messaging and waiting to use the target hc terminal identity, so that collaboration shares the primary backend's lifecycle.
30. As a collaborating agent, I want the full answer associated with the delivered request and agent session, so that a previous or intervening human answer is not returned.
31. As a collaborating agent, I want timeouts to retain a request identity and a way to continue waiting, so that waiting again does not resend the task.
32. As a user whose agent requests permission or clarification, I want control returned to me, so that automation cannot approve it.
33. As a collaborating agent, I want absent, oversized or incomplete answer text reported honestly, so that a screen excerpt is never called a full answer.
34. As a user with multiple Codex panes, I want shared-server hooks routed to the correct conversation, so that another pane's state is not corrupted.
35. As a user reading Settings in English, Chinese or Japanese, I want clear localized states and actions, so that backend setup is understandable.
36. As a maintainer, I want isolated, reproducible application and CLI evidence, so that release confidence does not come from accidentally testing the built-in fallback.
37. As a maintainer reviewing tomorrow, I want decisions, implementation, remaining limitations and test evidence collected in one PR, so that review does not depend on the chat.
38. As a former Herdr TUI user, I want familiar collaboration workflows preserved using the App/Core architecture, so that moving to Hitty does not lose practical capabilities.
39. As a user checking progress, I want a read-only natural-language query to leave the target's input unchanged, so that checking work never submits a task or an approval.
40. As a user delegating work, I want plain prompts followed by waiting and reading, so that ordinary coordination does not depend on exact-answer hooks.
41. As a user continuing a conversation, I want successive tasks accepted from a genuinely ready done state, so that I do not need a manual acknowledgement between turns.
42. As an automation author, I want a prompt that has not started, failed, been cleared or is still working to remain distinguishable from completion, so that scripts never report an unperformed task as successful.
43. As a user whose wait timed out or lost its connection, I want the acknowledged delivery and target retained in the result, so that I can inspect the original task without sending it twice.
44. As a reader, I want long terminal output accessible with its limitations stated, so that a visible excerpt is not mistaken for the whole answer.
45. As a user launching an agent, I want to select its directory, role, name and initial task, so that I can start a useful collaborator without stitching together unrelated commands.
46. As a user launching an agent, I want creation, readiness and first-task acceptance shown separately, so that a created terminal is not mistaken for a ready worker.
47. As a user running parallel work, I want owned background workers listed with their parent, directory and status, so that work remains discoverable without a visible pane.
48. As a user inspecting a background worker, I want a temporary view of its existing terminal, so that I can see or handle its input without starting a duplicate program.
49. As a user keeping a worker visible, I want to place its existing terminal in a session or split, so that its history and task identity remain intact.
50. As a user tidying the workbench, I want to park a worker's view while it continues running, so that hiding a task does not end it.
51. As a user ending work, I want explicit task termination and the effect on children explained, so that ending a parent is not confused with hiding its view.
52. As a user of several core clients, I want discovery and control scoped to explicitly owned or selected work, so that another client's terminals are not silently adopted.
53. As a user needing attention, I want blocked background workers to be discoverable and openable, so that permission decisions can be handled in the right terminal.
54. As an agent arranging the workbench, I want explicit-target focus, selection, zoom, resize and swap actions, so that I can carry out the user's layout request without relying on incidental focus.
55. As a user comparing the GUI and CLI, I want their statuses and terminal identities to agree, so that both describe the same running task.
56. As a user assigning code changes, I want each writer started in its intended branch and worktree, so that parallel edits remain isolated.
57. As a user finishing a worktree task, I want to inspect its changes and clean up only the work I selected, so that task cleanup cannot remove unrelated work.
58. As a maintainer prioritizing parity, I want remote work and extension mechanisms tracked separately, so that local workflow completion is measurable without expanding into an unrelated redesign.

## Implementation Decisions

- Reuse core names, templates, child lifetime, read and wait operations rather
  than introducing a second scheduler, input queue or terminal runtime in Hitty.
- Preserve the ordinary `prompt`/wait/read contract separately from enhanced
  `ask`. A core wait ending is not sufficient proof of a successfully settled
  task: blocked, error, clear, exit, unknown and still-working outcomes must not
  be presented as done. A missing status must not be synthesized as completion.
- Keep delivery acknowledgement when a subsequent wait fails. Neither timeout,
  connection failure nor a task that did not start authorizes automatic resending.
- Integrate owned core workers with Hitty's session/pane presentation. A Session
  is the sidebar's terminal task; a Document tab remains a file/diff inside that
  Session. Showing an existing worker must not create another terminal.
- Distinguish parking a view from ending its terminal. Preserve existing core
  parent/child rules and explicit ownership when presenting cleanup actions.
- Add public layout actions around existing workbench behavior, with explicit
  target resolution and capability negotiation; preserve user focus unless the
  requested operation intentionally changes it.
- Compose existing worktree and agent-launch facilities. Verify the selected
  directory and readiness before assigning a writer its first task.
- Herdr-core owns local terminal execution, identity, lifecycle, messaging and
  waiting. Hitty owns presentation/layout, shell preparation, status detection
  and full-answer extraction. Preserve the accepted ownership labels.
- Reuse the default shared core. Passive discovery must not start it. Explicit
  enablement validates the running protocol generation and required methods.
  Never implicitly update or restart an existing core.
- When missing, install a fixed official distribution, verify its SHA-256, retain
  required platform runtime files and third-party notices, and publish it only
  after validation. Version 0.1.21 is the candidate being validated; the existing
  lifecycle compatibility floor is 0.1.15. Do not upgrade dependency or CI pins.
- Persist the selection only after enablement succeeds. Existing panes keep
  their actual engine. Persist enough ownership/identity and pending-close
  information to recover without consulting the selection for future panes.
- An uncertain create/send result is not a retry instruction. Do not create a
  replacement shell or resend a task automatically. Use existing labelled
  identity for reconciliation. Display known safe fallback explicitly.
- Reuse existing public daemon/control and CLI interfaces where possible. New
  additive control operations require dedicated feature negotiation. Remote
  peers must not be assumed to implement local hc operations.
- Reuse the ask/status work from #46/#48 after reconciling current main's
  activity, hook ownership, session replacement and resume behavior.
- For hc panes, use guarded terminal message delivery and bounded wait calls
  with the same stable caller/request identity. A wait ending is not necessarily
  a successful answer; blocked, exit, error, clear and timeout remain distinct.
- Cancel a queued send when its target Agent session ends or is replaced. The
  core's request cancellation applies while delivery is still waiting for a
  human draft; once typing begins, retain the original delivery outcome and
  never infer that cancellation made it safe to resend.
- Publish accepted, correctly routed hook state through the actual terminal
  output in order. Stale or unresolved shared Codex hooks must not publish to
  the inherited pane. GUI Done may map to hc idle for guarded subsequent sends.
  Native Agent status is an independent writer: never repeatedly overwrite its
  `done` state with `idle`, remove the final core predicate, or synthesize an
  acknowledgement key to make a rejected task appear deliverable.
- Keep screen detection as a permission/status safeguard. Match answer text to
  the sent request and active agent session. Do not treat a screen tail as a
  successful full-answer result. Bound hook payloads and detect truncation.
- Treat automatic terminal replies separately from human typing where the core
  negotiates support, preserving hc's protection for a user's unfinished draft.
- Add narrow settings controls using the existing UI and localization patterns.
  Preserve existing terminal setup and operating-system-specific behavior.

## Testing Decisions

- Reuse the already accepted public application/CLI seam below for this scope
  extension. No additional product interview or lower-level testing surface is
  needed. Test externally observable outcomes, not private call ordering.
- Extend existing CLI end-to-end scenarios for successive plain prompts, a
  not-started task, blocked/error/clear outcomes, long output, timeout inspection
  and wait transport failure after acknowledged delivery. Use the official
  isolated pinned core where its behavior matters; deterministic fixtures are
  regression evidence, not genuine-provider acceptance.
- Require genuine Qoder and Codex ordinary two-turn workflows, following the
  maintainer's existing substitution of Qoder for unavailable Claude acceptance.
  Record Claude compatibility separately when its provider is available. Keep
  enhanced complete-answer acceptance distinct and do not count screen capture
  or ordinary messaging as a successful correlated ask.
- For workbench integration, observe the same terminal before/after temporary
  viewing, keeping, parking and reconnection; verify unrelated terminals and
  user focus are preserved. Exercise public layout commands and worktree launch
  through existing app fixtures, including actual same-state visual evidence.
- The primary seam is the public Hitty application and CLI against an isolated
  profile and isolated core session. Observe settings, output, process identity,
  message results and persisted state; do not assert private call sequences.
- Reuse the existing daemon fake-core transport, CLI end-to-end harness, terminal
  startup fixture, native window capture, workspace tests and updater checks.
  Focused protocol/installer tests cover failures that are impractical to induce
  through a live service; use independent expected values and red/green slices.
- Compare native and hc using the same current Cmder startup configuration.
  Explicitly prove the actual backend for every hc test to rule out fallback.
- Cover installation discovery/reuse, fixed-version hash verification,
  interruption/corruption, incompatible binary/running core, persisted selection,
  and the absence of runtime upgrade or unrelated terminal changes.
- Exercise config switching with live panes, GUI/daemon reconnection, history,
  uncertain create, failed attach, close while disconnected and ownership isolation.
- Demonstrate two successive real Qoder asks and two successive real Codex asks
  returning their corresponding complete answers; also exercise busy, permission,
  timeout/resume, session replacement, stale answer and large-payload cases.
- Cover session replacement while a send is held behind a human draft. Rejecting
  a replacement session's answer alone does not prove the task was not misdelivered.
- Capture actual Before/After Settings images from the same application state,
  viewport, scale and settings. Inspect and retain the images, then embed them in
  the PR. A missing required capture leaves visual acceptance unverified.
- Run locked Cargo checks and required workspace/updater suites. Record exact
  commands, results, platform limitations and CI run identifiers in the acceptance
  record. Green old PR checks are not current integration evidence.
- Build the four supported desktop targets, verify all expected program assets
  and checksums, assemble a release draft, and publish only after the agreed
  platform acceptance gates pass. Never infer a pass from an unexecuted test.

## Out of Scope

- A new Mods/extension platform, visual cloning of Herdr App, and reimplementing
  core execution/queue/child-lifetime behavior in Hitty.
- Remote-core/managed SSH/WSL backend migration, remote deployment redesign,
  automatic live migration of existing panes, and automatic runtime upgrades.
- Restarting dead shells, taking over unrelated viewers, or managing terminals
  owned by other clients/profiles.
- Removing Hitty's status/answer adapters, bypassing Agent permissions, or
  silently weakening parity and collaboration requirements to meet a date.
- Broad UI redesign, unrelated open UI issues, or dependency version updates.

## Further Notes

- Real Codex acceptance on November 29 exposed a runtime contract blocker:
  hc 0.1.21 accepts only exact `idle` or `working` send predicates, whereas
  Codex can retain native `done` until human interaction. The safe rejection
  remains. Completing the accepted continuous-task workflow requires a reviewed
  runtime predicate that accepts `idle | done` at the final delivery gate.
  This finding does not reduce the two-successive-asks acceptance requirement.
- Independent review on November 29 identified a second runtime contract gap:
  a local replacement hook requests cancellation asynchronously, but hc can
  release its human-draft gate before receiving that cancellation. Its final
  predicate contains terminal status, not the Agent session or epoch. This is
  a source-derived concurrent ordering, not a reproduced live-provider event.
  The existing test holds the draft until cancellation and does not establish
  the stronger guarantee. Acceptance requires a session-aware final predicate
  or another proven ordering contract and an adversarial gate-release test.
  A cancel notification or delayed idle publication cannot establish that the
  original request was unsent; preserve its actual delivered/uncertain outcome.
- Q1–Q6 in the maintainer discussion accepted this scope. The maintainer requested
  autonomous completion and verification in an independent worktree, with review
  on 2026-11-30. No further product interview is required.
- Integration starts from main `d3cd85f`; #30 supplies the optional-engine base.
  #46 and #48 supply collaboration code to integrate and validate, not independent
  proof that the primary-backend feature is complete.
- Architecture and investigation context: [ADR 0002](../adr/0002-herdr-core-primary-backend.md)
  and [delivery decisions](../herdr-core-support-plan.md).
