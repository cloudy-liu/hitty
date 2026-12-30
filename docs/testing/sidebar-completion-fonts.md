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

## Displayed font sizes

The first revision (11c13f0) showed the stored adjustment. The updated
controls show the title size in logical pixels with the same default settings.

| Before | After |
| --- | --- |
| <a href="images/sidebar-completion-fonts/offset-settings-light.png"><img width="360" src="images/sidebar-completion-fonts/offset-settings-light.png" alt="offset-settings-light"></a> | <a href="images/sidebar-completion-fonts/after-settings-light.png"><img width="360" src="images/sidebar-completion-fonts/after-settings-light.png" alt="after-settings-light"></a> |

[After increasing the project size and decreasing the session size](images/sidebar-completion-fonts/adjusted-settings-light.png)

## Enlarged text

The additional [dark](images/sidebar-completion-fonts/large-dark.sidebar.png)
and [narrow](images/sidebar-completion-fonts/large-narrow.sidebar.png)
captures use +4 px for group headings and +6 px for sessions. Visible rows
grow from 48 to 60 logical pixels. Adding activity timestamps leaves the
measured heights unchanged. In an isolated settings window, increasing the
project size and decreasing the session size changed the displayed sizes
from (13, 13) to (14, 13) and then (14, 12). Resetting each restored
(13, 12) and then (13, 13). The saved offsets remain compatible with the
previous controls.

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
