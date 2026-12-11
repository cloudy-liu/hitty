# Markdown Outline titles

Baseline: `93aaac89ce8d865d445fe156a406a04ae07d4e92`.

Markdown Outline rows added an `H1`–`H6` label before each title even though
indentation already communicates the heading hierarchy. The synthetic label
and its gap are removed. Rows now show the document's title text, retain
depth-based indentation, and give long titles more horizontal space.

Current-heading highlighting, click navigation, automatic reveal and manual
Outline scrolling use the same handlers and state.

## Native Before/After

The existing `scripts/outline-reading-native.py` drives both binaries with
identical generated Markdown, isolated configuration, a 1380 × 760 logical
viewport, 200% Windows display scale, a 210 px sidebar and a 310 px Outline.
PrintWindow captures exclude the pointer. The light pair shows the first
heading; the dark pair shows the final heading in a large document.

| Before | After |
| --- | --- |
| <a href="images/outline-titles/before-light-small-top.png"><img src="images/outline-titles/before-light-small-top.png" width="360" alt="Before: H1 and H2 labels precede the Outline titles"></a> | <a href="images/outline-titles/after-light-small-top.png"><img src="images/outline-titles/after-light-small-top.png" width="360" alt="After: the Outline shows only indented heading titles"></a> |
| <a href="images/outline-titles/before-dark-large-end.png"><img src="images/outline-titles/before-dark-large-end.png" width="360" alt="Before: the active final heading includes an H2 label"></a> | <a href="images/outline-titles/after-dark-large-end.png"><img src="images/outline-titles/after-dark-large-end.png" width="360" alt="After: the final heading stays highlighted with its title alone"></a> |

## Validation

```powershell
cargo fmt --all -- --check
cargo build --locked --features markdown-visual-tests --bin hitty-app
cargo test --locked -p hitty --features updater markdown_outline_ -- --test-threads=1
```

All three Outline regressions passed with no failures. The locked build and
format check passed, and both Windows image pairs were inspected. The final
heading's selected-background assertion also passed.

Final results, source/binary/image hashes and native capture metadata are
recorded in [verification.json](images/outline-titles/verification.json).
The regression run exercises Outline clicks, wheel scrolling, Home/End,
nested duplicate headings, reflow, document switching and manual panel
scrolling. The dark final-heading capture also checks the selected-row
background. This follow-up changes only row content; the performance
measurements in `markdown-scroll.md` remain the measurements at `93aaac8`.
