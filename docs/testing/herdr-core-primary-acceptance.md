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

## Remaining acceptance

At this integration point, the following are still pending and are not
implied by the passing runtime checks:

- Genuine Claude/Codex complete-answer conversations and shared Codex server
  routing. The live Codex `done` state is refused by hc 0.1.21's exact-idle
  predicate; two successive autonomous asks have not passed. The configured
  Claude provider returned HTTP 502 after delivery, so the retained request
  also does not establish a successful answer roundtrip. Neither outcome is
  counted as an acceptance pass.
- The [independent Standards/Spec review](herdr-primary-review.md) completed
  at `e230b72`. Four implementation findings, including a subsequent public-CLI
  reproduction of missing screen-only permission cancellation, are being fixed;
  their regressions and final-delta review remain pending. The session-cancel
  ordering contract described above is still unresolved.
- Final-source cross-platform runtime results and all 12 packaged program
  assets plus checksums. The earlier seam CI and packaging runs do not prove
  acceptance of this completed feature.

The candidate workspace version is 0.5.5; release notes remain unreleased.
The maintainer plans to review on November 30, 2026. Follow the
[release procedure](../maintenance/hitty-release.md): tag the accepted commit
after review, verify the complete draft and then publish explicitly.
