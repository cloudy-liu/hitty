# Markdown Outline reading position

Comparison baseline: `4acdea0f10ad8111b48bb807af0ba30f8e350353`.

The previous Markdown Outline offered navigation but no indication of the
section being read. It now highlights the current heading with the existing
application selected-row background and semibold text.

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

The first pair shows the initial reading position in light appearance; the
second shows the end of a large document in dark appearance.

| Before | After |
| --- | --- |
| <a href="images/outline-reading/before-light-small-top.png"><img src="images/outline-reading/before-light-small-top.png" width="360" alt="Before: Markdown reading has no active Outline heading"></a> | <a href="images/outline-reading/after-light-small-top.png"><img src="images/outline-reading/after-light-small-top.png" width="360" alt="After: the current section is highlighted"></a> |
| <a href="images/outline-reading/before-dark-large-end.png"><img src="images/outline-reading/before-dark-large-end.png" width="360" alt="Before: the Outline stays near the beginning at the document end"></a> | <a href="images/outline-reading/after-dark-large-end.png"><img src="images/outline-reading/after-dark-large-end.png" width="360" alt="After: the final heading is highlighted and visible in Outline"></a> |

The same capture series also records clicking a heading, scrolling and
returning to the document start. Document-edge captures use the public
scrollbar, because posted keyboard events depend on native window activation.
The dark large-document capture also asserts that the final Outline row has
the selected background. macOS and Linux native appearance have not been
inspected locally.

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
