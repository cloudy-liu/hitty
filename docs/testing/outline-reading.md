# Markdown Outline reading position

Comparison baseline: `4acdea0f10ad8111b48bb807af0ba30f8e350353`.

The previous Markdown Outline offered navigation but no indication of the
section being read. The current heading uses the same background as a
hovered heading, with semibold text to identify the reading position.

## Reading behavior

- The reading line is 12 logical pixels below the viewport top, matching
  Markdown anchor navigation, with one pixel of layout-rounding tolerance.
  Before the first heading, the first rendered heading is selected.
- Paragraphs and code retain their preceding heading. At the scrollable
  document's end, the final rendered heading is selected, including a short
  final section. A document that fits without scrolling starts at its first
  heading.
- Ordinary scrolling uses painted heading bounds. Virtualized documents use
  block order for offscreen headings and fresh bounds for visible blocks;
  old offscreen coordinates cannot redirect the highlight.
- Nested headings within one quote/list block use their own bounds, including
  duplicate Unicode heading names with distinct anchors.
- The cached Markdown view reports section changes after layout. The Outline
  follows wheel input, keyboard navigation, scrollbar changes and anchor
  navigation. It only requests a surrounding application update when the
  active heading changes.
- A changed current entry is brought into view by the smallest necessary
  Outline scroll. Manually browsing the Outline does not continuously pull it
  back to the current entry.
- The selected document owns the highlight. Source mode, document switching,
  reflow, panel visibility and the existing choice of right-panel mode retain
  their existing behavior.

## Reproduction and regression checks

```powershell
cargo test --locked --bin hitty-app markdown_outline_ -- --nocapture
cargo test --locked --workspace --features updater
cargo build --locked --features markdown-visual-tests --bin hitty-app
python scripts/outline-reading-native.py target/debug/hitty-app.exe docs/testing/images/outline-reading --phase after
python scripts/outline-reading-native.py target/debug/hitty-app.exe docs/testing/images/outline-reading --phase after --dark --large
```

`markdown_outline_highlights_reading_position_and_reveals_the_current_heading`
exercises ordinary and virtualized documents through Outline clicks, wheel
events and Home/End keys. It also checks that the current entry is visible,
manual Outline scrolling is respected, and navigation preserves the current
session. Against the baseline it fails on the missing initial highlight;
the implementation makes it pass.

`markdown_outline_tracks_nested_duplicate_headings_after_reflow_and_tab_switches`
checks distinct Unicode anchors inside a shared block in both document sizes,
wheel scrolling, window resizing, document switches and source/preview mode.

## Actual native captures

Captured through `scripts/capture-native-window.ps1` (PrintWindow), with
isolated user data and posted input messages. The real pointer is untouched.
Both versions use the same generated source, 1380 × 760 logical viewport,
200% Windows display scale, 310 px Outline, 210 px sidebar and pointer position
`(1, 1)`. Small documents use the ordinary scroller; large documents cross the
32 KiB virtualization threshold. JSON files beside the captures record the
binary, source and image hashes and native capture dimensions.

These original captures show the introduction of the current-heading
highlight. The first pair is in light appearance at the initial reading
position. The second is in dark appearance at the end of a large document.

| Before | After |
| --- | --- |
| <a href="images/outline-reading/before-light-small-top.png"><img src="images/outline-reading/before-light-small-top.png" width="360" alt="Before: Markdown reading has no active Outline heading"></a> | <a href="images/outline-reading/after-light-small-top.png"><img src="images/outline-reading/after-light-small-top.png" width="360" alt="After: the current section is highlighted"></a> |
| <a href="images/outline-reading/before-dark-large-end.png"><img src="images/outline-reading/before-dark-large-end.png" width="360" alt="Before: the Outline stays near the beginning at the document end"></a> | <a href="images/outline-reading/after-dark-large-end.png"><img src="images/outline-reading/after-dark-large-end.png" width="360" alt="After: the final heading is highlighted and visible in Outline"></a> |

The same capture series also records clicking a heading, scrolling and
returning to the document start. Document-edge captures use the public
scrollbar, because posted keyboard events depend on native window activation.
macOS and Linux native appearance have not been inspected locally.

## Hover background comparison

The original reading-position highlight used the popover cursor fill.
This comparison starts from the preceding PR head, `488e46f`. Both sides
use the same Markdown, a 1380 ? 760 logical viewport, 200% Windows scale,
a 310 px Outline, and a 210 px sidebar. The native harness also compares
the dark final heading's fill with the preceding row's actual hover fill.

| Before | After |
| --- | --- |
| <a href="images/outline-reading/after-light-small-top.png"><img src="images/outline-reading/after-light-small-top.png" width="360" alt="Light appearance with the previous current-heading fill"></a> | <a href="images/outline-reading/hover-light-small-top.png"><img src="images/outline-reading/hover-light-small-top.png" width="360" alt="Light appearance with the current heading using the hover fill"></a> |
| <a href="images/outline-reading/after-dark-large-end.png"><img src="images/outline-reading/after-dark-large-end.png" width="360" alt="Dark appearance with the previous fill on the final heading"></a> | <a href="images/outline-reading/hover-dark-large-end.png"><img src="images/outline-reading/hover-dark-large-end.png" width="360" alt="Dark appearance with the final heading using the hover fill"></a> |

The [capture record](images/outline-reading/hover-verification.json) contains
the binary and image hashes and the pixel comparison.

## Validation — 2026-12-11

| Check | Result |
| --- | --- |
| Locked workspace tests with updater, serialized | 3,415 passed; 0 failed; 14 existing ignored |
| Final application and updater rerun after document-end adjustment | 1,957 passed; 0 failed; 8 existing ignored |
| Native locked application build | Passed with `markdown-visual-tests` |
| Windows native visual acceptance | Both appearances inspected; final-heading pixel assertion passed |
| Formatting and whitespace | `cargo fmt --all -- --check` and `git diff --check` passed |

The first parallel workspace run failed the existing file-tree deletion
confirmation test at its persisted configuration assertion. That test passed
alone, and the complete workspace passed with serialized tests. No file-tree
implementation was changed. Logs are retained in
[`records/outline-reading-2026-12-11`](records/outline-reading-2026-12-11/);
capture hashes and aggregate results are in
[`verification.json`](images/outline-reading/verification.json).
