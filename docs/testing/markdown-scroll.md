# Markdown scroll performance

Baseline: `ecb21dc` on top of the Outline reading-position change in
[#83](https://github.com/cloudy-liu/hitty/pull/83). That commit adds the
measurement harness without changing production scrolling. This comparison
therefore includes a fully populated, working reading-position Outline on
both sides.

## Diagnosis and changes

Three application costs were reproduced in the native window:

- Documents below 32 KiB laid out every block on every scroll. The threshold
  is now 8 KiB; short documents retain their ordinary scrolling behavior.
- Markdown Outline constructed every heading row every frame and repeatedly
  traversed the document to resolve heading anchors. It now caches immutable
  `(heading, block index)` entries per parsed source, finds the current block
  by binary search, and renders only visible Outline rows. It measures the
  rows once on creation and remeasures when the UI font scale changes.
- A filled, opaque document rendered the covered terminal underneath. It
  now keeps the session running without laying out or painting the covered
  terminal. Docked documents and closing the document restore terminal paint.

The selected row, filename, indentation, click navigation, minimal reveal and
manual Outline scrolling retain the behavior accepted in #83. Source and
document ownership still guard asynchronous results. Dependency versions,
pinned Git revisions, Cargo.lock and CI actions are unchanged.

## Measurement

`scripts/markdown-scroll-native.py` drives the production Markdown preview in
the native application with isolated configuration and generated fixture
files. It waits for parsing, diagrams and the populated Outline, then sends
55 downward and 55 upward pixel wheel events. The first ten frames are
warmup; each run retains 100 timed frames and all 110 frame records.

Each case runs three times with Outline closed and three times with Outline
open. Summary median and p95 are the medians of the three run statistics;
worst frame is the maximum over the runs. Both binaries use the locked dev
profile, including the existing optimized GPUI/component dependencies, a
1380 × 850 logical viewport, 200% Windows display scale, 210 px sidebar and
310 px Outline. No builds or tests run concurrently with these comparisons.

The timer covers native input dispatch and synchronous layout, prepaint and
paint CPU work. It excludes GPU execution and presentation, so these numbers
are not FPS or end-to-end input latency. The harness asserts that the real
scroll offset moves and that the painted virtual block follows the logical
position; opening Outline also requires a nonzero parsed heading count.

<!-- scroll-results-start -->
| Document | Outline | Median before → after (ms) | Speedup | p95 before → after (ms) |
| --- | --- | ---: | ---: | ---: |
| medium-prose | Closed | 26.53 → 5.89 | 4.50× | 30.55 → 6.91 |
| medium-prose | Open | 29.43 → 8.21 | 3.58× | 33.31 → 9.57 |
| medium-diagrams | Closed | 24.91 → 4.96 | 5.02× | 30.53 → 8.54 |
| medium-diagrams | Open | 25.39 → 6.17 | 4.11× | 31.00 → 9.83 |
| large-navigation | Closed | 10.72 → 7.69 | 1.39× | 14.83 → 11.70 |
| large-navigation | Open | 15.55 → 10.07 | 1.55× | 19.46 → 13.31 |
| long-outline | Closed | 16.07 → 13.47 | 1.19× | 19.27 → 16.36 |
| long-outline | Open | 96.06 → 15.83 | 6.07× | 104.78 → 18.44 |

These application-only changes improve this matrix by 1.19–6.07×; the 10× target is not reached by the delivered branch.
<!-- scroll-results-end -->

The large-navigation fixture includes an isolated first-visit stall of about
2.7 seconds in both versions. Median and p95 do not describe that stall. The
component creates code-language highlighters lazily on the UI thread; the
current application changes do not eliminate that separate cold path.
A separate three-run probe with `profile.dev.package.tree-sitter.opt-level=3`
still measured a worst frame of about 2.75 seconds in both panel modes.
That probe does not explain the stall as a parser build-profile problem;
its [records](records/markdown-scroll-2026-12-11/parser-profile-probe/) are
retained for further investigation. The production build configuration is
unchanged.

## Reproduction

Build the baseline in a detached worktree at `ecb21dc`, and preserve its
binary before building the changed branch. Both builds use:

```powershell
cargo build --locked --features markdown-visual-tests --bin hitty-app
python scripts/markdown-scroll-native.py path/to/before.exe docs/testing/records/markdown-scroll-2026-12-11 --phase before --repeats 3
python scripts/markdown-scroll-native.py path/to/after.exe docs/testing/records/markdown-scroll-2026-12-11 --phase after --repeats 3
```

Per-run JSON records source and binary SHA-256, viewport, scale, actual
virtualization mode, heading count, frame timings and offsets. The generated
sources cover 25,222-byte prose with 49 headings, 27,950-byte diagrams, the
tracked 101,027-byte navigation fixture, and 378,745-byte prose with 721 headings. Full records
are in [the measurement directory](records/markdown-scroll-2026-12-11/).

## Native visual acceptance

The existing Outline capture script drives identical native states with
posted input messages and PrintWindow. Captures use 1380 × 760 logical
pixels, 200% display scale, the same sources and panel widths, and pointer
exclusion. The light series crosses the new virtualization threshold, while
the dark series is virtualized in both versions. Both sides already include
#83's highlight. Anchor jumps in the light series now use the virtual list's
inner reading viewport, matching the existing large-document behavior.

| Before | After |
| --- | --- |
| <a href="images/markdown-scroll/before-light-small-top.png"><img src="images/markdown-scroll/before-light-small-top.png" width="360" alt="Before: initial reading position and Outline in light appearance"></a> | <a href="images/markdown-scroll/after-light-small-top.png"><img src="images/markdown-scroll/after-light-small-top.png" width="360" alt="After: preserved initial Outline selection and spacing"></a> |
| <a href="images/markdown-scroll/before-dark-large-end.png"><img src="images/markdown-scroll/before-dark-large-end.png" width="360" alt="Before: final section selected in the large document"></a> | <a href="images/markdown-scroll/after-dark-large-end.png"><img src="images/markdown-scroll/after-dark-large-end.png" width="360" alt="After: the virtual Outline reveals and selects the same final section"></a> |

Each series also records clicking a heading, wheel scrolling, and returning
to the start. The dark final row must pass the existing selected-background
pixel assertion. Windows images are inspected locally; macOS and Linux
appearance are not locally accepted by these captures.

## Validation

<!-- scroll-validation-start -->
| Check | Result |
| --- | --- |
| Application suite with updater, serialized | 1,926 passed; 0 failed; 7 existing ignored |
| Final Markdown regression run | 86 passed; 0 failed; 3 existing ignored |
| Final updater tests | 32 passed; 0 failed; 1 existing ignored |
| Baseline workspace with updater in #83 | 3,415 passed; 0 failed; 14 existing ignored |
| Locked native build and actual scroll verification | Passed; 48 runs, 4,800 timed frames |
| Windows Before/After visual acceptance | Both appearances inspected; final-row pixel assertion passed |
| Formatting and whitespace | `cargo fmt --all -- --check`; `git diff --check` |

The application suite exercises the final virtual Outline implementation; the subsequent Markdown rerun covers the final spacing adjustment and stronger manual-scroll assertion. The covered-terminal regression checks filling, docking and closing a document while retaining the same pane. Logs and checked binary, source and image hashes are retained in [verification.json](records/markdown-scroll-2026-12-11/verification.json).
<!-- scroll-validation-end -->

## Component experiment and the 10× target

The locked Markdown component still clones its full parsed block vector
twice while rendering a virtual list. An isolated experiment changes that
internal vector to `Arc<Vec<BlockNode>>`, with copy-on-write mutation only
during parsing. Three runs of the same long-Outline scenario measured
96.06 ms before and 8.54 ms with application changes plus shared blocks,
approximately 11.2×. This is a specific scenario, not a promise that every
document is ten times faster.

The experiment is not included in the production dependency pin. Integrating
it requires an explicit maintainer request under `AGENTS.md`'s dependency
policy and validation of the exact component revision. The application-only
results above are the behavior delivered by this branch.

The [source patch](records/markdown-scroll-2026-12-11/component-experiment/shared-markdown-blocks.patch),
[three-run summary](records/markdown-scroll-2026-12-11/component-experiment/shared-confirmation-summary.json)
and [86 passing Markdown integration tests](records/markdown-scroll-2026-12-11/component-experiment/markdown-integration-tests.log)
are retained for reviewing that separate decision. The patch also includes
a copy-on-write snapshot regression test in the component; the retained test
run exercises Hitty's integration tests rather than the component's unit suite.
The exported patch has zero context; apply it to the recorded component
baseline with `git apply --unidiff-zero`.
