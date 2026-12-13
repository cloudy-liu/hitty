# Hitty v0.5.6

Inspect Markdown images in a full-viewport zoom viewer, follow your reading position in Outline, scroll large documents faster, and find Settings back in the title bar.

## Highlights

- Double-click standalone Markdown images or use the corner expand button on Markdown and HTML images to open a full-viewport lightbox with wheel zoom, drag pan, double-click 2x toggle, keyboard controls, and a floating zoom pill (cloudy-liu/hitty#88).
- Follow your place while reading long Markdown previews as **Outline** highlights the current section and scrolls it into view automatically (cloudy-liu/hitty#83).
- Scroll medium and long Markdown previews smoothly with virtualized blocks, shared parsed documents, deferred code highlighting, and off-UI-thread Mermaid diagram rendering (cloudy-liu/hitty#84, cloudy-liu/hitty#87).

## Changes

### Added

- Open Markdown and HTML images in a full-viewport zoom lightbox via double-click or the hover expand button, keeping small icons and badges clean while re-rasterizing zoomed SVGs off the UI thread (cloudy-liu/hitty#88).
- Highlight the active reading section in Markdown **Outline** and reveal changed entries automatically without disrupting manual Outline browsing (cloudy-liu/hitty#83).

### Changed

- Return the **Settings** gear button to the upper-right title bar and reserve space for it in document layouts (cloudy-liu/hitty#85).
- Simplify Markdown **Outline** rows to show indented heading titles without generated level labels, and skip painting terminals covered by opaque documents (cloudy-liu/hitty#84).
- Share parsed Markdown blocks and indexed headings between the preview and **Outline**, defer off-screen code highlighting, and render Mermaid diagrams on background workers (cloudy-liu/hitty#87).

### Fixed

- Preserve minimal Windows crash reports for unhandled native exceptions, stack overflows, and first-launch panics before normal startup completes, without enabling runtime logging (cloudy-liu/hitty#86).

## Known limitations

- Windows native crash reporting records best-effort local exception details and cannot capture forced termination, fail-fast aborts, or severe memory corruption (cloudy-liu/hitty#86).
- Windows packages are unsigned. macOS packages use ad hoc signatures and are not notarized. Operating-system download protection may require a first-launch exception.
- Linux opens HTML as source. Herdr-core is optional and installed separately.

**Full changelog** [v0.5.5...v0.5.6](https://github.com/cloudy-liu/hitty/compare/v0.5.5...v0.5.6)
