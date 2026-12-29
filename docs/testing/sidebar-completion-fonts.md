# Sidebar completion and font sizes

Windows PrintWindow captures at 200% display scale. The sidebar fixture uses
a 760 × 550 logical window. The focused Codex pane and a background pane both
report Done. The focused result stays visible in muted green while the
background result stays bright. The narrow layout keeps both check marks.

The baseline uses f4068f3 with the completed Codex fixture added. Both builds
use the same fixture, theme, viewport, language and default font settings.

| Before | After |
| --- | --- |
| <a href="images/sidebar-completion-fonts/before-sidebar-status-dark.sidebar.png"><img width="360" src="images/sidebar-completion-fonts/before-sidebar-status-dark.sidebar.png" alt="before-sidebar-status-dark.sidebar"></a> | <a href="images/sidebar-completion-fonts/after-sidebar-status-dark.sidebar.png"><img width="360" src="images/sidebar-completion-fonts/after-sidebar-status-dark.sidebar.png" alt="after-sidebar-status-dark.sidebar"></a> |
| <a href="images/sidebar-completion-fonts/before-sidebar-status-light.sidebar.png"><img width="360" src="images/sidebar-completion-fonts/before-sidebar-status-light.sidebar.png" alt="before-sidebar-status-light.sidebar"></a> | <a href="images/sidebar-completion-fonts/after-sidebar-status-light.sidebar.png"><img width="360" src="images/sidebar-completion-fonts/after-sidebar-status-light.sidebar.png" alt="after-sidebar-status-light.sidebar"></a> |
| <a href="images/sidebar-completion-fonts/before-sidebar-status-narrow.sidebar.png"><img width="360" src="images/sidebar-completion-fonts/before-sidebar-status-narrow.sidebar.png" alt="before-sidebar-status-narrow.sidebar"></a> | <a href="images/sidebar-completion-fonts/after-sidebar-status-narrow.sidebar.png"><img width="360" src="images/sidebar-completion-fonts/after-sidebar-status-narrow.sidebar.png" alt="after-sidebar-status-narrow.sidebar"></a> |
| <a href="images/sidebar-completion-fonts/before-settings-light.png"><img width="360" src="images/sidebar-completion-fonts/before-settings-light.png" alt="before-settings-light"></a> | <a href="images/sidebar-completion-fonts/after-settings-light.png"><img width="360" src="images/sidebar-completion-fonts/after-settings-light.png" alt="after-settings-light"></a> |

## Enlarged text

The additional [dark](images/sidebar-completion-fonts/large-dark.sidebar.png)
and [narrow](images/sidebar-completion-fonts/large-narrow.sidebar.png)
captures use +4 px for group headings and +6 px for sessions. Visible rows
grow from 48 to 60 logical pixels. Adding activity timestamps leaves the
measured heights unchanged. In an isolated settings window, increasing the
project size and decreasing the session size saved +1 and −1 independently.
Resetting each returned just that value to zero.

## Reproduction

Build each revision with the visual fixture enabled. Run the capture command
with the corresponding executable and phase, keeping the output directory
the same so the activity reference time is reused.

```powershell
cargo build --locked --features markdown-visual-tests --bin hitty-app
$env:HITTY_VISUAL_COMPLETED = '1'
python scripts/agent-pane-native-visual.py capture target/debug/hitty-app.exe target/sidebar-shots --scale 2 --phase after --only sidebar-status-dark sidebar-status-light sidebar-status-narrow settings-light
$env:HITTY_VISUAL_LARGE_SIDEBAR = '1'
python scripts/agent-pane-native-visual.py capture target/debug/hitty-app.exe target/sidebar-large --scale 2 --phase after --only sidebar-status-dark sidebar-status-narrow
```
