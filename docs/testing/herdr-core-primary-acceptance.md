# Herdr-core primary backend acceptance

Issue #23 and PR #46 deliver the accepted
[primary-backend specification](../specs/herdr-core-primary.md). This record
distinguishes executed checks from remaining acceptance. All local checks use
independent Hitty profiles and private hc endpoints. The ordinary installed
core and the original contributor checkout are outside the test scope.

## Integrated runtime and lifecycle

Windows x86_64, November 29, 2026. Runtime/lifecycle checks first passed on
integration `5a37a2d`; the distribution, protocol and lifecycle checks were
repeated successfully with collaboration integrated at `d08ed46`:

| Check | Result |
| --- | --- |
| Runtime discovery, install, selection and failure handling | 8 passed |
| Real pinned hc protocol roundtrip | 1 passed |
| Real hc lifecycle, input and peer messaging | 5 passed |
| Real hc correlated collaboration with controlled Agent events | 1 expanded end-to-end case passed |
| Isolated fake-core lifecycle regressions | 15 passed |
| Protocol negotiation and adapter regressions | 7 passed |
| Settings native Before/After | 19 inspected images |

The real distribution and runtime checks are reproducible with:

```sh
python scripts/herdr-core-runtime-acceptance.py --output <new-evidence-directory>
```

`--archive <path>` can reuse a local official archive; its reviewed SHA-256
remains mandatory. CI passes `--target <cargo-target>` and runs this command
on Windows x86_64, Linux x86_64 and both macOS architectures. Each invocation
extracts the complete fixed 0.1.21 distribution, builds a shim that forces a
unique private core session/config/state, checks executed test counts and
refuses skipped live checks. It also runs the CLI collaboration regression
against that same isolated core, with controlled Agent events. It stops that
private core after testing.
Per-check logs and `result.json` are retained in the requested evidence
directory and uploaded as `herdr-runtime-<target>` by CI.

The initial Windows invocation passed all 14 selected checks and returned
zero from private-core cleanup. Its official archive SHA-256 was
`a8984634c35b58ba82d0aec078d5a5e6004da01d5a25b3daf822ab5e31c7312b`.
The lifecycle suite includes original-identity recovery after daemon restart
and a new-pane selection change, signed Windows exit codes, external-editor
input ownership, Win32 key/Chinese text transport and two peer message/wait
roundtrips. Chinese text transport does not establish native IME composition.

The fake-core suite reproduced and fixed offline history removal and kitty
graphics replies being treated as human input. See the
[lifecycle record](herdr-identity-lifecycle.md) for other failure cases and
the [runtime record](herdr-runtime-settings.md) for installer boundaries,
localized native images and setup isolation.

## Integrated collaboration

The final collaboration branch passed 1,321 core tests (four ignored), 153 CLI
unit tests and all 14 native CLI end-to-end cases. The expanded actual-hc case
also passed through the unified runtime script: 15 selected checks in total,
with successful private-core shutdown. It covers two complete answers larger
than 8 KiB, timeout/resume without resend, missing/oversized replies,
stale/duplicate completion, intervening human input, permission rejection and
resume, core error/clear outcomes, and cancellation during a draft-held send
when the Agent conversation changes. See [the detailed record](herdr-agent-collaboration.md).

That cancellation fixture keeps the draft held until the cancellation response.
Independent review found an uncovered ordering: a replacement can be accepted
locally, then the draft can release before hc receives the asynchronous cancel.
The final hc send predicate checks status but has no Agent session/epoch. This
is a source-derived contract gap, not a live reproduction. It remains a release
blocker; the existing fixture does not prove arbitrary replacement ordering.

This proves the actual hc transport and public Hitty CLI with deterministic
Agent events. Genuine Claude/Codex provider conversations remain a separate
acceptance gate. The final native build and existing localization regression
(four tests) passed after exempting the unchanged `herdr-core` brand name
from the translation test. No product name translation was introduced.

## Locked workspace and online runtime checks

The integrated Windows product source at `d08ed46` passed both required commands:

```sh
cargo check --locked --workspace --all-targets --features updater
cargo test --locked --workspace --features updater
```

The test run completed 3,442 libtest cases, with 15 ignored fixtures, plus all
14 custom CLI end-to-end cases. Opt-in live-hc tests that return early without
their isolated runtime are not counted as live acceptance; the separately
executed official-runtime harness above supplies that evidence.

The first all-platform CI run of `8afa4a9` reached the online runtime check
after passing workspace and updater tests on Windows and macOS ARM64, then
received HTTP 403 from the release CDN. A local reproduction returned CDN
error 1010 for Python's default user agent and HTTP 200 for an explicit Hitty
identifier. The acceptance downloader now identifies itself as
`hitty-runtime-acceptance/1`. An online Windows rerun, without `--archive`,
verified the fixed archive hash, passed all 15 runtime/protocol/lifecycle/
collaboration checks and stopped its private core successfully.

All local build caches, temporary files and generated test artifacts are on
the D drive. The relocated caches were verified before their old paths were
replaced with junctions; the original contributor checkout was not modified.

## Review corrections and repeated Windows acceptance

The four deterministic review findings were corrected at `05a9cc9`: ordinary
CLI wait retains the live title, stale human completion cannot finish a newer
request, an acknowledged initial-attach failure retains the created identity,
and screen-only permission detection cancels the matching pending send while
preserving its actual delivery outcome. See the
[red/green regression record](herdr-primary-review-fixes.md).

Both locked workspace commands above passed on that source: 3,447 libtest
passes, 15 ignored fixtures, and 14 executed native CLI end-to-end cases.
The two new screen-only cases require an isolated hc and are not counted as
live checks from the ordinary workspace invocation. The Windows herdr-engine
suite completed with 22 passes and one explicitly ignored Cmder fixture.

The complete official hc harness passed again at `3b93442`, whose product
implementation is unchanged from `05a9cc9`:

| Check | Executed result |
| --- | --- |
| Official distribution | 8 passed |
| Real protocol | 1 passed |
| Windows lifecycle and peer messages | 5 passed |
| Controlled correlated collaboration | 1 passed |
| Screen-only queued and completed-delivery permission cases | 2 passed |
| Private core shutdown | Exit 0 |

Two harness defects were reproduced before correction. Disabling hc notes
removed sender metadata required by the existing peer fixture; the harness
now retains the runtime default. The new completed-delivery fixture's five
second precondition was shorter than hc's unchanged startup/paste/working
observation sequence; it now uses the existing bounded settle deadline.
Neither correction adds input, weakens delivery assertions or changes hc.
Logs and source identities are in `review-final-runtime-complete` under the
D-drive build evidence root; the linked regression record retains the results.

The independent review of `05a9cc9` confirms those four source corrections.
It found another lifecycle gap: a lost or delayed GUI Spawn reply can omit
the recovery identity and permit duplicate creation on Retry.

## Durable spawn reservation and Milestone B completion

Commits `1bf2514`, `eb7a048`, `fe63092`, `3cad0d3`, and `f2042ec` resolve the
lost/late Spawn-reply lifecycle gap and cross-platform test stability issues
(Linux `ETXTBSY` hard-link copy fallback, macOS nonblocking/peer-closed socket
timeout handling, Windows CP437 console UTF-8 encoding, and Unix stale-socket
cleanup on dead-daemon restart). Final code revision
`f2042ec9ba0d102a11fba433b863daf6db398134` passed all required local checks:

- `cargo fmt --all -- --check` and `cargo check --locked --workspace --all-targets --features updater`: passed.
- `cargo test --locked --workspace --features updater` (Windows): **3,462 passed, 0 failed, 15 ignored**.
- `cargo test --locked -p hitty-cli --test cli_e2e` (Windows): **16 passed, 0 failed** (the 2 screen-only `hc` cases run in the isolated runtime harness below).
- Official `hc 0.1.21` Windows runtime harness (`python scripts/herdr-core-runtime-acceptance.py --archive ... --output D:\gh-prj\hitty-build-20261129\spawn-final-runtime-v4`): `"result": "passed"`, **17 passed** (8 official-distribution, 1 real-core-protocol, 5 real-core-lifecycle, 1 real-core-collaboration, 2 real-core-screen-permission), `core_stop_exit_code: 0`, archive SHA-256 `a8984634c35b58ba82d0aec078d5a5e6004da01d5a25b3daf822ab5e31c7312b`.
- Isolated Windows GUI smoke test (`D:\gh-prj\hitty-build-20261129\spawn-gui-smoke-v4`): `hitty pane ls --all --json` observed `pane 1` `live: true` on `engine: "herdr-core"`, `terminal: "t1"`, `connection: "connected"`; `spawn-reservations.json` recorded `{"1":"Started"}` and `hc-panes.json` recorded `pane: 1, terminal: "t1"`; clean shutdown left zero smoke processes.
- Ubuntu WSL (`rustc 1.97.1`, `TMPDIR=/tmp/hitty-unix-test`): `hitty-core --lib client::pane` (**6 passed, 0 failed**), `hc_runtime` (**7 passed, 0 failed, 1 ignored**), and `herdr_engine` (**27 passed, 0 failed**).

Milestone **B** (Identity and lifecycle) is complete and verified.

## Platform and packaged candidate checkpoints

Release workflow `46268714560` completed successfully on `d9c4169`. All twelve
program assets and `checksums.txt` were downloaded to a fresh D-drive directory
and passed the repository's release-asset verifier for version 0.5.5.
Five downloaded package receipts passed input/output, GUI restart recovery and
CLI wait: Windows installed and portable, Linux x86_64, macOS ARM64 and Intel.
Every package receipt reports the native engine. These results verify that
packaged checkpoint; they do not establish hc acceptance or the later fixes.

CI `46268714589` on the same older source passed workspace and updater tests
on Linux and both macOS architectures before the Unix controlled collaboration
fixture exited before attach. An isolated WSL reproduction identified an early
fixture hook arriving before its pane was registered. The correction at
`d34d760` waits for the fixture's public pane-list entry before reporting its
first hook; two fast-start failures became two passes. The complete Linux
official harness passed distribution 8, protocol 1, lifecycle 1, collaboration
1 and screen permission 2, with private-core shutdown exit 0. All 14 applicable
native CLI cases passed. See the [Unix regression record](herdr-agent-collaboration.md).

On `d8b947b`, CI passed the Linux and both macOS architecture jobs. GitHub
reported that the Windows runner lost communication during workspace tests.
The Windows job was rerun on that revision. On local Windows, the locked
workspace check and updater-enabled workspace tests passed with 3,462 libtest
passes, 15 ignored cases, and 14 exercised native CLI cases. The isolated
runtime harness passed all 17 official hc 0.1.21 checks, including the two
screen-permission scenarios, and stopped its private core successfully.
[CI run](https://github.com/cloudy-liu/hitty/actions/runs/46561903316).

Release workflow `46561903357` built `d8b947b`. The downloaded artifacts passed
`python .github/scripts/verify-release-assets.py <directory> 0.5.5 --checksums`
for all 12 program assets. Five native package receipts passed terminal I/O,
GUI restart and CLI wait across Windows installed and portable, Linux x86_64,
and macOS ARM64 and Intel.
[Release workflow](https://github.com/cloudy-liu/hitty/actions/runs/46561903357).

A local smoke test of the same Windows portable build initially observed a
workspace pane before the daemon registered its terminal. The test now waits
for a live workspace pane in `hitty pane ls --all --json`. In isolated reruns
with both backends, terminal I/O, CLI wait and GUI restart passed. The hc run
retained pane `%1` and terminal `t18` after restart, and stopped its private
core successfully.

## Native application acceptance

The [GUI acceptance record](herdr-gui-acceptance.md) contains 37 inspected
PrintWindow captures and public runtime identity records from immutable
`d08ed46` binaries. Both native and actual hc panes passed the same current
Cmder wrapper sequence: Tab menu, Up/Down history and draft restoration,
suggestions, Ctrl+R, Unicode paste, Shift+Enter, Ctrl+C, tabs/splits/focus,
window resizing and theme changes. Physical Windows IME input produced marked
composition, committed Chinese text and the exact submitted output on both.

The actual online Settings action installed the complete official distribution,
validated its private core and persisted the selection while preserving the
shell. Missing hc produced an interactive native fallback. Interrupting only
the owned hc connect subprocess exposed the input error and recovered the same
pane, terminal, owner, core PID and shell PID; the failed command was not replayed.
The long fallback remediation tail is clipped by the initial Cmder prompt at
the captured width; its native-backend reason remains visible and the complete
reason is present in public JSON. Other platforms and external IME candidate
windows are not established by these Windows captures.

## Explicit skill activation checkpoint, December 3

The maintainer selected user-controlled skill installation and explicit
activation once per participating Agent conversation. Desktop startup no
longer installs the skill. The CLI exports the bundled Markdown through
`hitty --skill`. Qoder uses `/hitty` to activate the installed skill.
The acceptance input after activation remains “看下右边 Qoder 的进度？”
with no user-supplied CLI commands or pane IDs.

The local locked workspace build and updater-enabled workspace test suite
passed, with 3,463 tests passed, zero failed and 15 ignored. Public CLI checks
confirmed that plain and JSON `--skill` output match the source and work
against a nonexistent offline profile without creating that profile.
Launching the preview left the empty Claude and Qoder CN skill locations
untouched.

The independent preview is under
`D:/gh-prj/hitty-build-20261129/preview-pr46-explicit-skill/`.
The existing private Qoder configuration has the explicitly installed skill
and its two references. In the live preview, the user invoked `/hitty` and
Qoder activated it, called `peers --json`, then read another pane with
`capture`. Three live panes reported `herdr-core` as their actual engine.
The received-request/full-answer gates remain open.

Logs are `logs/explicit-skill-workspace-build.log` and
`logs/explicit-skill-workspace-test.log` under the shared build directory.
The preview retains `evidence/build.json` and its local terminal transcript.
The following observations describe the earlier automatic-install candidate.

## Interactive preview with normal user directories, December 3

The interactive preview launcher now uses the normal Windows HOME,
USERPROFILE, APPDATA and LOCALAPPDATA. Provider configuration roots resolve
to the user's normal directories. Hitty settings and layout use the separate
`preview-pr46-explicit-skill/profile-user-home` profile, while the hc wrapper
continues to address its private test core. Existing preview conversations
remain in the earlier profile.

Both new Qoder processes reported `C:/Users/cloudy` for HOME and USERPROFILE
and `C:/Users/cloudy/.qoder` for QODER_CONFIG_DIR. The Qoder skill listing
included every one of the 63 skills in the user's `.agents/skills` directory.
The live Qoder interface displayed 88 total skills and five MCP servers.
The project-local Hitty skill is a junction to the repository's canonical
`skills/hitty` directory, which provides explicit activation and both references.

Qoder receives the preview hooks through its per-run `--settings` file.
Hashes of the existing global Qoder settings, Codex hooks and Claude settings
were identical before and after the preview launch. Raw validation is in
`preview-pr46-explicit-skill/evidence/normal-home-validation.json` under the
shared build directory. The fully private automated Agent fixture retains
its separate purpose and environment.

The maintainer's local `hitty-design-issues.md` also records outstanding
collaboration behavior. The exact-idle hc send guard explains the native-done
rejection. CLI review confirms that rejected requests still receive resume
instructions and that `agents` uses hook state while `peers` additionally
consults screen detection. A missed `working` transition in a polling wait
does not establish that the hook never fired. These observations remain open
for focused reproduction and repair. Screen changes, output silence and hook
installation each provide partial evidence of Agent progress. Complete-answer
acceptance still requires matching the request and Agent conversation.

## App/core workflow checkpoint, December 3

The accepted app/core boundary is recorded in ADR 0002. Peers now expose the
caller's and target's actual runtime, including core identity. Newly created
hc panes receive the CLI path used by their core connection. The explicit
Hitty skill resolves layout and uses that bound core's send/wait/read workflow.
The enhanced ask adapter retains its existing stronger gates. Reported agents
now show the same reconciled status as peers while retaining raw hook state;
ended ask records preserve their reason and omit resume instructions.

The locked offline workspace build and all-target updater check passed.
The final workspace/updater run completed with exit code 0: **3,465 passed,
zero failed, 15 ignored**, across 20 libtest suites. The inherited manifest
check and all four Python manifest tests passed; formatting and smoke-script
syntax checks passed. Logs are `logs/app-core-workspace-{build,check}.log`,
`logs/app-core-workspace-test-final.log` and its saved exit receipt under
`D:/gh-prj/hitty-build-20261129/`.

The extended public application smoke uses official hc 0.1.21 in an isolated
core and profile. A real split resolves the right-hand terminal and checks its
bound CLI. Ordinary core sends from `done` complete two turns and their output
is read through core; a blocked terminal refuses input. GUI restart retains
the original terminal and accepts subsequent CLI input. Reproduce with:

```sh
python scripts/bootstrap-native-smoke.py <hitty-app> <hitty-cli> <evidence> \
  --phase after --no-capture --reconnect --pane-engine herdr-core \
  --hc-bin <session-isolating-hc-wrapper> --core-messaging
```

Two fresh real Qoder conversations used normal HOME and the existing trusted
test project, with per-run hook settings. The right Agent answered 41 + 28
with `MAPLE-D017A1=69`, then reused its conversation to return
`MAPLE-D017A1=271` after multiplying by four and subtracting five. The left
Agent explicitly activated `/hitty`, received only the natural-language
progress query, called peers, loaded the bound core manual and read the right
terminal. It reported the correct label and 271. The target's turn count
remained unchanged; global Qoder/Claude/Codex configuration hashes were equal.

The focused [sanitized receipt](herdr-core-messaging-receipt.json) preserves
the observable results. Raw output and the real-Qoder fixture are under
`app-core-accept-20261203/` in the shared build directory. The native smoke
and genuine-Qoder runs cleaned up their owned terminals; the private core
stopped with exit code 0. Initial fixture attempts are retained separately:
a smoke variable collision prevented its reconnect assertion and a CMD
fixture produced no startup screen. The final native smoke and PowerShell
Qoder fixture passed. These results establish ordinary core messaging and
explicit-skill readback on Windows, not the open complete-answer, Codex input
or atomic conversation-guard acceptance. No runtime/dependency pin changed.

## Earlier automatic-install candidate

Source revision `6e1c00db09614ec80cfab10ff8adae74df244839` adds automatic
installation of the bundled pane skill before local desktop panes start.
It also provides `HITTY_CLI` and places the matching CLI first on the pane's
PATH. The previous isolated test had resolved the installed 0.5.4 CLI, whose
command set lacked `peers`.

The first-turn acceptance input is “看下右边 Qoder 的进度？” in a fresh
conversation. The user supplies no command, pane number or skill setup.

- A new Qoder CLI 1.1.103 conversation automatically activated the Hitty
  skill after that single input. Its first Bash call reached a permission
  prompt for peer discovery. The transcript stops there. Final CLI selection,
  directional discovery and reporting the right pane's random label remain
  unverified in this first-turn scenario.
- The earlier candidate `a574713` passed two visible Qoder turns on official
  hc, returning `PINE-708=83` and `PINE-708=239`. Direct input and capture
  produced those observations. Request `fae69d6c` was rejected at native
  `done`, with no accepted prompt or complete request-bound reply.
- The locked updater-enabled Windows build of `6e1c00d` passed. The final
  local workspace run stopped with 1,878 GUI tests passed, one failed and
  seven ignored. The failure was the existing file-tree test
  `delete_key_reports_each_failed_item_without_losing_selection`, which
  timed out waiting for two notifications. Its code matches `a574713`.
  The isolated rerun passed one test with zero failures. The final full
  workspace result still contains that failure.
- [CI run 46773759879](https://github.com/cloudy-liu/hitty/actions/runs/46773759879)
  passed nine jobs. The macOS ARM64 server job never acquired a hosted
  runner and was cancelled with a runner-capacity annotation. Attempt 2
  reruns that job. Its result is pending.
- [Release run 46773759866](https://github.com/cloudy-liu/hitty/actions/runs/46773759866)
  passed packaging and asset verification. The PR-triggered draft-release
  job was skipped. The twelve downloaded assets and five package receipts
  previously checked locally belong to `a574713`.

Local raw transcripts and logs are under
`D:/gh-prj/hitty-build-20261129/pane-discovery-live/evidence/` and
`D:/gh-prj/hitty-build-20261129/logs/pane-discovery-*.log`.
The test profile's GUI and daemon were absent at the December 2 status check.
These observations establish partial progress toward Milestone C.

## Sequence 1 ordinary prompt reliability checkpoint, December 9

Issue #23 and [the primary backend spec](../specs/herdr-core-primary.md) now
record the 2026-12-08 App alignment scope, prioritizing Sequence 1 daily
coordination stability ahead of Sequence 2 workbench alignment.

Ordinary `hitty prompt` coordination now reports truthful delivery and wait
outcomes without masking incomplete or unobserved turns:

- Unstarted `hc` deliveries (`started: false`) exit `1` (`not_started`) even
  without `--wait`.
- `Session::prompt` deserializes pre-send `Terminal.turn` in `hc.rs` so
  baseline turns are preserved when `terminal.send` omits `turn` and advances
  during send mark `started: true`.
- `wait_prompt` requires a settled `idle`/`done` status with `reason: "status"`
  and observed startup (`saw_working`, `started: true`, or advanced turn);
  non-settled, cleared, unknown, and `unobserved_start` outcomes exit `1`, and
  wait transport errors preserve `sent: true` with `reason: "wait_failed"`.
- `wait_prompt` keeps waiting while Hitty's own reconciled `standing` status
  (`ScreenReader` + hooks) remains `Working`, preventing premature `idle`
  completion when Qoder CLI v1.1.108 runs its `SessionStart` hook batch lazily
  after initial prompt submission.
- Skill guidance (`SKILL.md`, `references/commands.md`,
  `references/delegation.md`, and `docs/cli/agent-skill.mdx`) documents launch
  readiness verification and truthful `prompt` outcomes.

Verification on the current `feat/agent-ask` working tree passed without
weakened assertions:

- `hitty-core` `daemon::hc` unit suite: **15 passed, 0 failed**.
- `hitty-cli` unit suite: **166 passed, 0 failed**.
- `cli_e2e` (`prompt_reaches_the_agent_cleanly_and_settles_from_done`): passed on
  official `hc 0.1.21` (two consecutive turns from `done`, plus `CORE_ERROR`,
  `CORE_CLEAR`, and `PERMISSION` handling) and passed on the native backend.
- Offline skill export (`hitty --skill`) matched `skills/hitty/SKILL.md`
  byte-for-byte (5,222 bytes).
- Locked offline workspace and updater suite
  (`cargo test --offline --locked --workspace --features updater`): **3,478
  passed, zero failed, 15 ignored** across 20 libtest suites
  (`target/verification/workspace-updater-final.log`).
- Genuine Qoder CLI v1.1.108 two-turn + read-only progress verification on
  freshly compiled `hitty.exe` and `hitty-server.exe` with isolated official
  `hc 0.1.21` passed (`target/verification/provider/receipt.json`):
  `CEDAR-20261208=69` (turn 1, `done`) -> `CEDAR-20261208=271` (turn 2, `done`),
  followed by read-only `peers` and `capture right --plain` with terminal turn
  unchanged (`2 == 2`) and clean teardown (`core_stop_exit: 0`).

Open items remaining from Sequence 1 and Sequence 2:

- Genuine Codex two-turn ordinary `prompt` verification (blocked by Codex
  official quota protection during this run).
- Enhanced `hitty ask` complete-answer and runtime contract gates.
- Sequence 2 App workbench alignment (GUI background-worker viewer/sidebar
  surfaces and remaining Sequence 2 workstreams).

## Sequence 2 owned background workers checkpoint, December 9

Workstream 1 of Sequence 2 adds owned `herdr-core` background-worker discovery
and view-pane lifecycle across core, server, CLI, and skill documentation
while keeping `CONTROL_VERSION = 8` (negotiated via `feature::HC_WORKERS`,
`"hc-workers-v1"`):

- Passive discovery (`hitty worker ls [--all]`) queries
  `hc::existing_core()` (without starting a dormant `hc` server) and filters
  `terminal.list({"all": true})` strictly to background terminals whose cycle-safe
  `parent` chain traces back to a local primary pane carrying this profile's
  `hitty.owner`; primary panes and foreign `hc` terminals are excluded and
  refused.
- Temporary viewing (`hitty worker show WORKER [--ws WS] [--split %PANE (--h|--v) [--ratio R]] [--activate]`)
  attaches an owned background worker via `DaemonPane::attach_hc_worker` into
  a workspace tab or split without changing `active_tab` unless `--activate` is
  passed (`MachineStore::tab_create_with_focus`), preserving existing GUI
  sync deltas cleanly.
- View parking (`hitty worker park [WORKER|%PANE]`) closes only Hitty's
  display view pane while detaching cleanly in `hc.rs` (`SessionOwnership::Worker`),
  leaving the underlying `hc` worker terminal and PID alive and repeatable via
  `worker show`.
- Explicit termination (`hitty worker end WORKER|%PANE [--force]`) stops and
  removes the owned worker and any attached view panes, while refusing to kill
  workers with live `die_with_parent` descendants unless `--force` is passed.

Verification on the current `feat/agent-ask` working tree passed without
weakened assertions and with zero stray test processes remaining:

- Formatting and whitespace hygiene: `cargo fmt --all -- --check` and
  `git diff --check` exited `0`.
- `hitty-core` lib suite (`--offline --locked -p hitty-core --lib`): **1,295
  passed, zero failed, 4 ignored**.
- `hitty-cli` unit suite (`--offline --locked -p hitty-cli --bin hitty`):
  **172 passed, zero failed** (including worker grammar, `hc-workers-v1`
  capability gating, table/JSON formatting, tab/split resolution, park/end
  verbs).
- Isolated official `hc 0.1.21` `cli_e2e` (`HITTY_CLI_E2E_HC`): both
  `hc_background_workers_list_show_park_and_end_with_ownership_isolation`
  (ownership scoping, foreign refusal, inactive-tab `show` PID/output replay,
  idempotent re-show, `park` keeping live worker and exact PID, `--split --h`
  reattach, dependent-child `--force` guard, and `end --force` leaving
  `foreign` alive) and `prompt_reaches_the_agent_cleanly_and_settles_from_done`
  passed.
- Full native `cli_e2e` (native PTY backend): all **18 tests passed, zero
  failed**.
- Offline skill export (`hitty --skill` on `D:/gh-prj/hitty/target/debug/hitty.exe`)
  matched `skills/hitty/SKILL.md` byte-for-byte (**5,441 bytes**) without
  creating a profile directory.
- Full locked offline workspace + updater suite
  (`cargo test --offline --locked --workspace --features updater`): **3,487
  passed, zero failed, 15 ignored** across 20 libtest suites plus all 18
  native `cli_e2e` tests (`D:/gh-prj/hitty/target/verification/workspace-updater-seq2.log`).

Open items remaining for Sequence 2 and full acceptance:

- GUI temporary background-worker sidebar/viewer affordances with reproducible
  Before/After native captures.
- Remaining Sequence 2 workstreams (named launch workflow, explicit-target
  layout actions, lifetime semantics, worktree workflow).
- Genuine Codex two-turn ordinary `prompt` verification (blocked by Codex
  official quota protection during this run).
- Enhanced `hitty ask` complete-answer and runtime contract gates, plus
  cross-platform CI, packaged release verification, and maintainer acceptance.

## Remaining acceptance

At this integration point, the following are still pending and are not
implied by the passing runtime checks:

- The [genuine-provider record](herdr-real-agent-acceptance.md) retains 43
  sanitized receipts and five inspected native images. One exact correlated
  Codex ask passed; the immediate second ask was safely refused by hc 0.1.21's
  exact-idle predicate. Two successive Claude and Codex asks remain unmet.
  The configured Claude provider returned HTTP 502, some delivered prompts
  stayed unsubmitted in the composer, and same-directory shared Codex routing
  remains incomplete. Distinct-directory attribution passed the observed case.
  A manually obtained large answer is not a successful large-answer ask.
- The [independent Standards/Spec review](herdr-primary-review.md) now covers
  all Milestone B spawn-reservation repairs and verification cleanup through
  `f2042ec` with zero remaining Milestone A/B review defects. The Milestone C
  runtime contract gaps — Codex native `done` vs `hc 0.1.21` exact-idle
  predicate and asynchronous cancellation ordering at the final `hc` delivery
  gate — remain open blockers.
- The `terminal.send` schemas in upstream hc v0.1.22 and upstream master
  `9b1208b` still expose `idle` and `working` as exact predicates and carry no
  target conversation identity. The release remains pinned to 0.1.21.
  [v0.1.22 schema](https://github.com/herdrdev/herdr-core/blob/v0.1.22/schema/hc.openrpc.json)
  and [master snapshot](https://github.com/herdrdev/herdr-core/blob/9b1208b513ec9390d7007a186767121cdbe996fb/schema/hc.openrpc.json).
- Draft PR #46 and Issue #23 track the current-head CI and package results.
  Milestone D real-agent roundtrips remain open.

The candidate workspace version is 0.5.5; release notes remain unreleased.
Maintainer acceptance is pending. Follow the
[release procedure](../maintenance/hitty-release.md) to tag the accepted commit
after review, verify the complete draft and then publish explicitly.
