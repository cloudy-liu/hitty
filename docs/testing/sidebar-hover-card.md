# Sidebar hover card

Baseline: `f4068f3`.

Hovering any left-sidebar session row now opens a read-only overview card
anchored 8 px to the right of the sidebar instead of a cursor tooltip. Top tab
strip mode is unchanged and keeps its existing tooltips.

- **Timing:** opens after 400 ms, switches immediately between rows (60 ms
  bridge delay with a 250 ms grace period inside the sidebar), and dismisses
  immediately on leaving the sidebar, clicking, right-clicking, scrolling,
  dragging, or hovering the row's close button.
- **Header:** full session title (grapheme-capped at 240, wraps) with the
  compact activity age (`now`, `3m`, `2d`, `11/16`) aligned flush right.
- **Facts:** project/group mark and name, remote host (SSH/WSL/remote
  workspaces only), SSH disconnect warning when disconnected, Git branch with
  colored `+N −M` counts (plus `· Worktree` for linked worktrees), runtime
  (agent or shell), live agent status (reusing `SidebarStatus::resolve`), and
  session composition when there are multiple panes or documents.
- **Footer (when present):** home-abbreviated working directory (remote context
  for SSH panes so local paths never leak) and the latest agent message or
  prompt (skipped when equal to the title, truncated at 110 graphemes).
- **Layout & occlusion:** card width is clamped to 180–340 px with definite
  width and wrapping text so unbroken branches and paths stay inside the card
  borders. On Windows, `HtmlPreview` registers the card bounds as an extra
  occlusion clip region alongside tooltips so native WebView2 pages do not
  paint over the card.

## Windows native evidence

Both Before (`f4068f3` with overlaid `src/agent_pane_visual.rs`) and After
builds were compiled with `--locked --features updater,markdown-visual-tests
--bin hitty-app` and captured with `scripts/capture-native-window.ps1`
(`PrintWindow`) using isolated profiles at 200% display scaling without moving
the real desktop cursor.

All five scenes passed the single-line activity row height check (row heights
unchanged at `48.0`). Note that the After `sidebar-hover-card-*` captures show
`8m` while the Before captures show `3m` because roughly five minutes elapsed
between runs against the shared `activity_reference_secs` clock.

<table>
  <thead>
    <tr>
      <th>Before</th>
      <th>After</th>
    </tr>
  </thead>
  <tbody>
    <tr>
      <td><a href="images/sidebar-hover-card/before-light.png"><img src="images/sidebar-hover-card/before-light.png" width="360" alt="Sidebar hover card light before"></a></td>
      <td><a href="images/sidebar-hover-card/after-light.png"><img src="images/sidebar-hover-card/after-light.png" width="360" alt="Sidebar hover card light after"></a></td>
    </tr>
    <tr>
      <td><a href="images/sidebar-hover-card/before-dark.png"><img src="images/sidebar-hover-card/before-dark.png" width="360" alt="Sidebar hover card dark before"></a></td>
      <td><a href="images/sidebar-hover-card/after-dark.png"><img src="images/sidebar-hover-card/after-dark.png" width="360" alt="Sidebar hover card dark after"></a></td>
    </tr>
    <tr>
      <td><a href="images/sidebar-hover-card/before-zh.png"><img src="images/sidebar-hover-card/before-zh.png" width="360" alt="Sidebar hover card Chinese before"></a></td>
      <td><a href="images/sidebar-hover-card/after-zh.png"><img src="images/sidebar-hover-card/after-zh.png" width="360" alt="Sidebar hover card Chinese after"></a></td>
    </tr>
    <tr>
      <td><a href="images/sidebar-hover-card/before-activity-light.png"><img src="images/sidebar-hover-card/before-activity-light.png" width="360" alt="Session activity hover light before"></a></td>
      <td><a href="images/sidebar-hover-card/after-activity-light.png"><img src="images/sidebar-hover-card/after-activity-light.png" width="360" alt="Session activity hover light after"></a></td>
    </tr>
    <tr>
      <td><a href="images/sidebar-hover-card/before-activity-dark.png"><img src="images/sidebar-hover-card/before-activity-dark.png" width="360" alt="Session activity hover dark before"></a></td>
      <td><a href="images/sidebar-hover-card/after-activity-dark.png"><img src="images/sidebar-hover-card/after-activity-dark.png" width="360" alt="Session activity hover dark after"></a></td>
    </tr>
  </tbody>
</table>

Dismissal capture (pointer moved outside the sidebar to `(680, 400)` logical):
[after-light-dismissed.png](images/sidebar-hover-card/after-light-dismissed.png).

## Reproduce

```powershell
# Before (baseline f4068f3 with overlaid visual fixture)
git worktree add --detach ../hitty-before-hover-card f4068f3
Copy-Item src/agent_pane_visual.rs ../hitty-before-hover-card/src/agent_pane_visual.rs
cargo build --manifest-path ../hitty-before-hover-card/Cargo.toml --locked --features updater,markdown-visual-tests --bin hitty-app
python scripts/agent-pane-native-visual.py capture ../hitty-before-hover-card/target/debug/hitty-app.exe target/sidebar-hover-card-captures --repository ../hitty-before-hover-card --phase before --scale 2 --only session-activity-hover-light session-activity-hover-dark sidebar-hover-card-light sidebar-hover-card-dark sidebar-hover-card-zh

# After
cargo build --locked --features updater,markdown-visual-tests --bin hitty-app
python scripts/agent-pane-native-visual.py capture target/debug/hitty-app.exe target/sidebar-hover-card-captures --phase after --scale 2 --only session-activity-hover-light session-activity-hover-dark sidebar-hover-card-light sidebar-hover-card-dark sidebar-hover-card-zh
```

## Validation

- `cargo fmt --all -- --check`: passed.
- `git diff --check`: passed.
- `cargo check --locked --workspace --all-targets --features updater`: passed.
- `cargo test --locked --workspace --features updater -- --test-threads=4`:
  `3,486 passed; 0 failed; 14 ignored` across 20 test binaries:
  - `hitty-app`: 1,959 passed, 7 ignored (includes 4 unit tests and 1 GPUI
    lifecycle test in `sidebar_hover_card`)
  - `hitty-updater`: 32 passed, 1 ignored
  - `hitty` (CLI): 138 passed
  - `hitty-core` (lib): 1,318 passed, 5 ignored
  - `hitty-server`: 1 passed
  - Integration tests: `crash_reporting` (9), `cli` (4), `client_lib` (8),
    `herdr_engine` (10 passed, 1 ignored), `pane_send_input` (4),
    `scrollback_restore` (3)
- WebView2 native tooltip/card occlusion check (`scripts/html-tooltip-native.py`):
  - `unclipped` at 800×480 passed (confirmed native HTML child covers the
    tooltip at `Point { x: 475.5px, y: 62.75px }`).
  - `fixed` at 1100×480 passed (`RC: 0`,
    `NATIVE_TOOLTIP_FOOTPRINT=Bounds { origin: Point { x: 711px, y: 60px }, size: Size { 129px × 5.5px } }`,
    `NATIVE_TOOLTIP_REGION_RESTORED`).
  - At 800×480 with the real desktop cursor left untouched at `(1145, 499)`,
    Windows re-dispatched a physical `WM_MOUSEMOVE` into the centered right
    panel after `SetWindowRgn`, dismissing the simulated tooltip before the
    check; running the same `fixed` stage at 1100×480 kept the window clear of
    the cursor without moving it.

Not verified: macOS and Linux native rendering were not captured locally.
