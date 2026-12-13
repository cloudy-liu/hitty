# Markdown reading with the Hitty component fork

## Dependency decision

Keep Hitty on the [maintenance fork](https://github.com/cloudy-liu/gpui-component/commit/0756593f125882783edfff98c31ff2751209f11e).
The change starts at the exact previous pin, `e7663b39` on
`fix/tooltip-density`. It adds one commit and keeps the existing GPUI
revision, crate versions, renderer extensions and input behavior.
The fork's default branch at `1505b148` lacks changes from the pin.

On 2026-12-12 the [official project](https://github.com/longbridge/gpui-kit)
had moved to gpui-kit. The common ancestor was `063e55bb`. Comparing
the pin with [official main](https://github.com/longbridge/gpui-kit/tree/1bc793c775fe7be41c5c796076630fc7ee3aae85)
gave 55 fork-only and 1,533 upstream-only commits. A Git merge simulation
reported 38 conflicted paths including selection, tables and text input.
Moving from component 0.5.2 and GPUI 0.2.2 to 0.13.0 and 0.3.0 needs its
own compatibility work. The official reader also
[measures the full list](https://github.com/longbridge/gpui-kit/blob/1bc793c775fe7be41c5c796076630fc7ee3aae85/crates/base/src/text/state.rs#L261).

The fork shares immutable block snapshots across draws, as in
[upstream #2798](https://github.com/longbridge/gpui-kit/pull/2798).
It records heading text and item positions during slug assignment.
Outline now consumes this index, eliminating a second parser and repeated
scans for anchors. Large previews can show plain fenced code while a
worker prepares the styles. Replacing a document discards pending
completion work. The list still measures all items on initial layout
to preserve scroll range, navigation and selection geometry.
[Upstream #2741](https://github.com/longbridge/gpui-kit/pull/2741) addresses
full replacements. Hitty already sends the initial load to a background
parser. Replacement after edits and diagram processing remains a separate
path that needs revision and anchor tests before changing its timing.

## Native timings

All builds were Windows development binaries with `markdown-visual-tests`.
These numbers do not establish release performance. The first two large
cases rotate the build order across three rounds. Both medium cases compare Before and Fork in three
rounds, reversing the order in round two. Each process used a fresh config and project
at 1380 × 850 logical pixels and 200% display scale. Compilation finished
before timing. Serial workspace tests shared the machine for part of the
series. Small differences can reflect system load.

* **Before** uses `3920378` with the first text draw timer backported.
* **Shared** is a diagnostic build of the reader changes including async
  SVG, with the original development profile and a local component path.
  It retains the unused direct parser dependencies and extra timing logs.
* **Fork** uses the committed Git dependency and lockfile. Its development
  profile also optimizes `markdown` and `tiny-skia` at level 3. Release
  settings are unchanged.

All values below are milliseconds, lower is better. Each row shows
medians across runs. First draw covers file open in a running window
through the first CPU draw of parsed text. It can precede highlighting
and diagrams. Down and up are median CPU times for 55 wheel events each,
including dispatch and drawing. Peak covers all 110 frames. GPU execution,
display presentation and worker time are excluded. Wait measures extra
time after scrolling until all requested rasters are ready, including
offscreen diagrams. Before renders synchronously so no wait is recorded.

[Individual runs and hashes](records/markdown-reading-latency/fork-runs.json)

| Document | Outline | Build | First draw | Down | Up | Peak | Raster wait |
| --- | --- | --- | ---: | ---: | ---: | ---: | ---: |
| long-outline | Closed | Before | 1352.51 | 12.73 | 12.87 | 20.19 | — |
| long-outline | Closed | Shared | 1237.64 | 6.65 | 7.23 | 11.26 | 0.01 |
| long-outline | Closed | Fork | 563.95 | 6.69 | 6.47 | 12.09 | 0.02 |
| long-outline | Open | Before | 1343.64 | 15.93 | 15.48 | 23.83 | — |
| long-outline | Open | Shared | 1313.45 | 8.53 | 8.49 | 15.93 | 0.02 |
| long-outline | Open | Fork | 636.94 | 9.24 | 8.24 | 17.34 | 0.01 |
| large-navigation | Closed | Before | 821.68 | 9.34 | 7.65 | 3213.52 | — |
| large-navigation | Closed | Shared | 548.91 | 6.66 | 7.19 | 17.36 | 2707.01 |
| large-navigation | Closed | Fork | 424.50 | 7.44 | 6.82 | 14.70 | 158.38 |
| large-navigation | Open | Before | 864.23 | 10.14 | 11.31 | 2958.07 | — |
| large-navigation | Open | Shared | 573.04 | 8.53 | 9.05 | 14.39 | 2759.48 |
| large-navigation | Open | Fork | 368.40 | 8.40 | 7.57 | 14.49 | 68.96 |
| medium-prose | Closed | Before | 65.79 | 5.61 | 5.70 | 9.66 | — |
| medium-prose | Closed | Fork | 71.95 | 5.31 | 5.17 | 9.18 | 0.01 |
| medium-prose | Open | Before | 101.20 | 7.49 | 7.41 | 11.38 | — |
| medium-prose | Open | Fork | 90.66 | 7.27 | 7.75 | 14.12 | 0.01 |
| medium-diagrams | Closed | Before | 97.91 | 5.57 | 4.02 | 233.19 | — |
| medium-diagrams | Closed | Fork | 80.33 | 5.57 | 4.74 | 12.25 | 36.23 |
| medium-diagrams | Open | Before | 116.16 | 5.55 | 6.42 | 230.56 | — |
| medium-diagrams | Open | Fork | 86.03 | 6.43 | 5.73 | 11.40 | 41.45 |

The 721-heading case cuts down and up frame times even with the original
development settings. With Outline closed, first draw changes from 1,353
to 1,238 ms in the diagnostic run and to 564 ms with the new profile.
Most of that opening gain depends on optimized development dependencies.

On the 101,027-byte mixed document, the peak drops by over 200x for both
panel states. The original profile still spends about 2.7 seconds waiting
for outstanding rasters in the diagnostic run. Optimizing tiny-skia in
development reduces the remaining wait to 158 ms closed and 69 ms open.
The wait starts after the last scroll event.
Neither first draw nor normal scrolling reaches a 100x improvement.

The medium fixtures have mixed results. For 25,222 bytes of prose with
Outline closed, first draw rises from 65.79 to 71.95 ms. With Outline open,
the median up frame increases from 7.41 to 7.75 ms. For 27,950 bytes with
diagrams, up with Outline closed rises from 4.02 to 4.74 ms and down with
Outline open rises from 5.55 to 6.43 ms. These runs show no general
steady-state win on medium documents. Recheck them in a release build
before treating this as a broad reader improvement.

## Reproduction

Use the [baseline timer instructions](markdown-reading-latency.md#reproduce).
Keep the executables separate. For the diagnostic comparison leave the
two new development profile entries out. Use each binary once per round
with the same script. Rotate Before, Shared, Fork by one position each
round. The script runs each document with Outline closed and open.

```powershell
cargo build --locked --features markdown-visual-tests --bin hitty-app
python scripts/markdown-scroll-native.py path/to/fork.exe results/1 --phase fork --case long-outline --repeats 1
python scripts/markdown-scroll-native.py path/to/fork.exe results/navigation/1 --phase fork --case large-navigation --repeats 1
cargo test --locked --workspace --features updater -- --test-threads=1
python scripts/outline-reading-native.py path/to/fork.exe captures --phase after
python scripts/outline-reading-native.py path/to/fork.exe captures --phase after --dark --large
```

## Behavior and appearance

The locked workspace run including updater passed 3,424 tests with
14 ignored and no failures. It covered Markdown anchors, reflow, theme
changes, selection, diagram zoom, drag, keyboard navigation and tabs.
The isolated component text suite passed 80 tests with the Hitty GPUI
revision and Tree-sitter grammars, including snapshot isolation, selection,
nested headings, virtual tables and replacement during highlighting.
The component gallery was outside this test run.

Windows PrintWindow captured both builds at 1380 × 760 logical pixels
and 200% display scale. The dark test checks the last heading against
the hover color. That extra step could let the scrollbar fade before
the home click on either build. Both runs now wake the track with a
wheel event before clicking. All ten PNG pairs matched across top,
section click, reading, end and return to top in the two themes.
The settled light and dark diagram PNGs
match the [original diagram captures](markdown-reading-latency.md#native-appearance).
The images below show the settled code colors and active heading.

| Before | After |
| --- | --- |
| <a href="images/markdown-reading-latency/before-light-small-top.png"><img width="360" alt="light small top before" src="images/markdown-reading-latency/before-light-small-top.png"></a> | <a href="images/markdown-reading-latency/after-light-small-top.png"><img width="360" alt="light small top after" src="images/markdown-reading-latency/after-light-small-top.png"></a> |
| <a href="images/markdown-reading-latency/before-dark-large-reading.png"><img width="360" alt="dark large reading before" src="images/markdown-reading-latency/before-dark-large-reading.png"></a> | <a href="images/markdown-reading-latency/after-dark-large-reading.png"><img width="360" alt="dark large reading after" src="images/markdown-reading-latency/after-dark-large-reading.png"></a> |
