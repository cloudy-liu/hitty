# Herdr-core primary review fixes

Date: November 29, 2026. This record covers the four deterministic findings
from the [independent review](herdr-primary-review.md), including the later
screen-only permission reproduction. It does not close the separate core
cancellation-ordering or genuine-provider acceptance blockers.

Full-workspace source tested:
`05a9cc9fb7983e329fd6830248e5c8dc46c4e609`, based on integration
`b6a6a63f601a4dd35796e01b2cd8954fc8387bc9`. That source stayed unchanged during
the final Windows workspace checks. The first subsequent harness correction is
`ca3749b19459a4bff23bffec08c95be17e72f826`; it preserves the same application
source. The completed-delivery fixture correction is
`3b9344253a1e94e5008ccd0af15961317cf0d197`. Neither later commit changes
application behavior. Work ran in `D:/gh-prj/hitty-review-fix-20261129`, using
build and temporary data under `D:/gh-prj/hitty-build-20261129` (the evidence
root below).

## Corrections and regression evidence

| Finding | Correction | Failing-then-passing evidence |
| --- | --- | --- |
| Ordinary `wait` omitted OSC titles for hooked Agents. | Read the current pane title on every poll and pass it to the screen reader alongside hook state. | A stale Codex Done hook plus an `Action Required` title previously timed out with exit 124. The new CLI regression agrees with `peers` on Waiting; all 155 CLI unit tests passed. |
| A delayed Stop for a plain human prompt could finish a newer ask. | Retain the current session/prompt identity and reject a differing known prompt before mutating pane state or publishing idle. | The public CLI fixture previously returned `uncorrelated_reply` for the newer ask. The extended collaboration case now waits for the newer request's actual answer. |
| A failed first hc attach lost the pane identity needed for GUI Retry and close. | Negotiate typed spawn failures carrying the retained pane ID. Preserve that ID in the GUI retry/session state, and kill it on tab close, split close or a late result after close. Legacy clients keep their existing string error response. | Daemon recovery previously lacked a typed retained ID. GPUI retry previously saved no ID, and close emitted only the late-result kill. Two daemon lifecycle cases now prove recovery reuses the original terminal and close prevents resurrection; six pending-spawn GPUI cases passed. |
| A screen-only Waiting observation left a queued send alive. | Negotiate a request/session-scoped screen-block operation, persist the blocked observation, and signal the matching pending worker's cancellation. Preserve the original worker's confirmed delivery outcome. | With a held human draft and no permission hook, the old code submitted the ask after `wait --request` returned exit 3. The regression now outlasts the private ten-second draft guard with only the original draft bytes recorded and ends with confirmed cancellation. A separate completed-delivery case verifies that a later screen blocker does not turn delivered input into a safe-to-resend result. |

The screen operation does not fabricate a hook, rewrite native Agent status,
publish idle, force a send or resend. Confirmed cancellation ends an undelivered
request as rejected; delivered and uncertain outcomes remain authoritative.

The daemon lifecycle regressions use the controlled hc fixture through public
spawn/kill/restore operations. The GPUI close case uses an isolated subprocess
and observes public Kill requests for tab close, split close and late results.
The screen and stale-Stop cases use the public Hitty CLI and actual hc transport
with controlled Agent programs. These are not genuine Claude/Codex acceptance.

Focused logs are under `D:/gh-prj/hitty-build-20261129/logs/`:

- `review-wait-title-{red,green}.log`.
- `review-stale-human-stop-{red,green}.log`.
- `review-retained-identity-{red,green}.log`,
  `review-retained-lifecycle-green.log`.
- `review-gui-retained-identity-{red,green}.log`,
  `review-gui-retained-close-{red,green}.log`.
- `review-pending-permission-{red,green}.log`.

## Final validation

Windows x86-64, Rust/Cargo 1.97.1 and Python 3.13.16:

- `cargo check --locked --workspace --all-targets --features updater`: passed.
- `cargo test --locked --workspace --features updater`: passed, 3,447 standard
  libtest passes and 15 ignored. This includes 1,874 GUI, 32 updater, 155 CLI,
  1,337 core, 7 runtime-manager, 1 server, 4 server CLI, 8 client-library,
  22 herdr-engine, 4 pane-input and 3 scrollback tests.
- The native CLI harness completed its 14 applicable cases. Its two screen
  regressions require actual hc and were deferred to the runtime harness below.
  Default libtest totals also include existing actual-core gates that return
  early without an isolated hc wrapper; those totals alone are not real-core
  evidence.
- `cargo fmt --all -- --check` and `git diff --check`: passed.
- `python scripts/sync-agent-detection.py --check`: passed, all 15 manifests
  retain pin `ee5bfb5041bb3e4a49d591c72308aae3c81ecdde`.
- `python -m unittest discover -s scripts -p 'test_sync_agent_detection.py'`:
  4 passed. Runtime-acceptance script Python syntax check passed.

The workspace check/test logs are
`logs/review-final-workspace-{check,tests}.log` beneath the evidence root.
`context/review-final-workspace-summary.json` records the parsed counts and
the distinction between ordinary test totals and actual-core execution.

The first official-core run, `review-final-runtime/`, passed distribution
8/8 and protocol 1/1, then failed the peer-message lifecycle case (four other
lifecycle cases passed). The screen/collaboration stages had not run. The
private core stopped successfully. An unchanged-source focused repeat failed
the same way; `logs/review-peer-message-repeat.log` and
`context/review-peer-message-repeat.json` retain that result.

The cause was the harness's new `notes=false` configuration. The existing
`hc_peer.ps1` fixture requires both the message and the sender address in its
line input; disabling notes removed that address. Restoring only default notes
made the exact test pass, including its original send and child-wait assertions.
No additional Enter was sent. The diagnostic evidence is
`logs/review-peer-message-notes-default.log` and
`context/review-peer-message-notes-default.json`; its private core also stopped
successfully. Commit `ca3749b` keeps default notes and sets only `draft_wait=10`.

The fresh `ca3749b` run, `review-final-runtime-notes-default/`, passed distribution
8/8, protocol 1/1, lifecycle 5/5, collaboration 1/1 and the queued-screen-cancel
case. The new completed-delivery screen case then hit its five-second
precondition timeout while delivery was still pending. An exact unchanged
repeat confirmed it; `logs/review-completed-delivery-repeat-red.log` and
`context/review-completed-delivery-repeat-red.json` retain that failure. Both
private cores stopped successfully.

The pinned core's normal send path waits five seconds after typing for Working;
this screen-only fixture deliberately emits no such transition. Its test
deadline therefore expired before the ordinary send response. The fixture now
uses the existing `SETTLE_WITHIN` bound (60 seconds), while still requiring the
original worker's delivered result and recorded CR before painting the blocker.
It adds no input or fabricated completion event. Both real-core screen cases
passed after this change, with default notes enabled, and the private core
stopped successfully. Evidence:
`logs/review-screen-permission-settle-green.log` and
`context/review-screen-permission-settle-green.json`. Commit `3b93442` pins the
correction.

The final full harness run on `3b93442` passed with official hc 0.1.21,
Windows x86-64 archive SHA-256
`a8984634c35b58ba82d0aec078d5a5e6004da01d5a25b3daf822ab5e31c7312b`.
Command: `python scripts/herdr-core-runtime-acceptance.py --output D:/gh-prj/hitty-build-20261129/review-final-runtime-complete --archive D:/gh-prj/hitty-build-20261129/tmp-core/hitty-hc-contract-mc2p_kgv/release.zip`.
The supplied archive was rechecked against the reviewed checksum, and the run
created a fresh private core/session/config/state.

| Final runtime stage | Executed passes | Exit code |
| --- | ---: | ---: |
| Official distribution/runtime manager | 8 | 0 |
| Actual core protocol roundtrip | 1 | 0 |
| Actual core Windows lifecycle | 5 | 0 |
| Public CLI collaboration | 1 | 0 |
| Screen-only permission regressions | 2 | 0 |
| Private core shutdown | — | 0 |

All five stages satisfied the harness's exact completed-case checks without
skip markers. Result and per-stage logs are retained under
`review-final-runtime-complete/`, with the exact source recorded in
`source-verification.json`; the complete console log is
`logs/review-final-runtime-complete.log`. The two earlier failed runs remain
separate evidence. `cargo fmt --all -- --check` passed again after the test
deadline correction. Application behavior is unchanged after the full workspace
check/test pin, so the subsequent checks target the two harness corrections.

## Remaining acceptance limits

The separate 25 ms cancellation-transit/final-gate race remains open. hc 0.1.21
checks idle at delivery but does not provide the required final Agent
session/epoch gate. This change closes the missing screen-cancellation path;
it does not prove ordering against arbitrary external draft release or native
status writers. The guarded send remains `if=idle`, `force=false`.

Genuine-provider acceptance, including Codex native Done versus hc exact idle,
remains incomplete. Platform and product acceptance are tracked in the
[aggregate record](herdr-core-primary-acceptance.md). A follow-up review also
identified a separate lost/late GUI Spawn-reply duplicate risk (GUI timeout
versus hc timeout and EOF retry); a different isolated fix owns that work.
The retained-error identity correction here does not close that transport gap.
There are no intended visual layout changes in this fix; native image
acceptance was not rerun for this behavior-only delta. Dependency versions,
Git pins and CI actions are unchanged. The only `daemon/hc.rs` edit is the
previously approved rustfmt fix.
