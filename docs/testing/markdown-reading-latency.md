# Markdown reading latency on Windows

> These results cover the first SVG change at `255b987`. See the
> [component fork follow-up](markdown-reader-fork.md) for the current build.

## First visit to a diagram

The 101,027-byte navigation fixture stalls when an inline Mermaid diagram
first needs a high-resolution bitmap. On the main branch, removing the code
languages still gave a 2,662 ms peak. Keeping the diagrams and replacing
the rest of the body with prose gave 2,599 ms. Removing the diagrams while
keeping the table and code gave 54 ms. Each diagnostic ran once.

The viewer now reserves space from the SVG viewBox, requests a bounded
raster during prepaint and keeps its previous resolution during zoom.
A first visit can show a loading label. The worker still needs time to
produce the pixels. Rapid zoom changes can delay the final sharp raster.

## Results

The baseline is `3920378` with the first-draw timer backported. The two
builds used the locked development profile with native visual tests enabled.
Each run opened a fresh process with its own config and project at 1380 × 850
logical pixels and 200% display scale. The order was before/after,
after/before, before/after. [Run records](records/markdown-reading-latency/runs.json)
include hashes, offsets and individual peaks. Compilation had finished before this series.
A single-threaded workspace test run shared the machine during some
samples, so small differences are inconclusive.

All values are milliseconds. Each cell is the median of three runs. The
ratio divides baseline time by changed time. First draw starts with a local
file-open request in the running app and ends after the first explicit
CPU draw with parsed text. It excludes process startup and can precede
the Outline and diagrams. The native harness dispatches 55 wheel events
down and 55 up, each moving 120 logical pixels. It checks the painted
block against the actual scroll offset. Directional medians and peaks
include all 110 frames, including the legacy warmup. They cover event
handling and GPUI drawing on the UI thread, excluding background work,
GPU execution and presentation.

| Outline | Metric | Before | After | Ratio |
| --- | --- | ---: | ---: | ---: |
| Closed | Open to first text draw | 791.83 | 841.40 | 0.94x |
| Closed | Down, median frame | 7.46 | 9.77 | 0.76x |
| Closed | Up, median frame | 7.14 | 9.09 | 0.79x |
| Closed | Peak frame | 2712.57 | 18.51 | 146.51x |
| Open | Open to first text draw | 769.13 | 874.61 | 0.88x |
| Open | Down, median frame | 9.14 | 11.06 | 0.83x |
| Open | Up, median frame | 10.47 | 11.65 | 0.90x |
| Open | Peak frame | 2779.95 | 17.96 | 154.81x |

Only the peak frame in this workload reached 100x. First draw and both
directional medians were slower with either panel setting. The benchmark drives a
burst of input without waiting for asynchronous completions between frames.
The final harness also waits for every requested diagram raster after the
burst and reports that additional wait separately. Three diagrams produced
rasters in each navigation run. The median extra wait for those jobs was
2740 ms with Outline closed and 2405 ms with it open.
This measures the remaining wait for all jobs, including offscreen
diagrams. See the [eight-case verification run](records/markdown-reading-latency/verification.json).

## Reproduce

Use the first-draw changes in `src/document_visual.rs` on both builds.
On the baseline omit the post-scroll raster wait and its two JSON fields,
which depend on the new viewer. Keep the binaries separate and run this
branch's Python script against each one.

```powershell
cargo build --locked --features markdown-visual-tests --bin hitty-app
python scripts/markdown-scroll-native.py path/to/before.exe results --phase before --case large-navigation --repeats 3
python scripts/markdown-scroll-native.py path/to/after.exe results --phase after --case large-navigation --repeats 3
```

## Native appearance

The Windows capture used the isolated document fixture from
`scripts/outline-reading-native.py` and `scripts/capture-native-window.ps1`.
The same 1380 × 760 logical viewport at 200% scale, Outline, and four-node
flowchart were used on both binaries. The PNG hashes matched within each
theme after the diagram loaded. This verifies the settled layout.

| Before | After |
| --- | --- |
| <a href="images/markdown-reading-latency/before-light-diagram.png"><img width="360" alt="light before" src="images/markdown-reading-latency/before-light-diagram.png"></a> | <a href="images/markdown-reading-latency/after-light-diagram.png"><img width="360" alt="light after" src="images/markdown-reading-latency/after-light-diagram.png"></a> |
| <a href="images/markdown-reading-latency/before-dark-diagram.png"><img width="360" alt="dark before" src="images/markdown-reading-latency/before-dark-diagram.png"></a> | <a href="images/markdown-reading-latency/after-dark-diagram.png"><img width="360" alt="dark after" src="images/markdown-reading-latency/after-dark-diagram.png"></a> |
