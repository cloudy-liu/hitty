# Settings dialog

Open Settings from the title bar. The workspace stays visible behind the
dialog. Select Terminal, then click the backdrop. Reopen Settings and use the
close button. Both paths restored the original terminal capture byte for byte.

## Windows evidence

The baseline is `5321210`. Both builds used isolated profiles, the same
terminal directory, a 1100 × 700 logical client at 200% display scale, and
16px UI text. To reproduce, run `scripts/sidebar-settings-native.py` with
`--stage before` or `--stage after`, the matching `--bin-dir` and a temporary
`--output-root`. The pairs below use the two expanded sidebar scenes.

| Before · One Light | After · One Light |
| --- | --- |
| <a href="images/settings-modal/before/sidebar-light-settings.png"><img src="images/settings-modal/before/sidebar-light-settings.png" width="360" alt="One Light settings cover the workspace"></a> | <a href="images/settings-modal/after/sidebar-light-settings.png"><img src="images/settings-modal/after/sidebar-light-settings.png" width="360" alt="One Light settings in a centered dialog"></a> |

| Before · One Dark Pro | After · One Dark Pro |
| --- | --- |
| <a href="images/settings-modal/before/sidebar-dark-settings.png"><img src="images/settings-modal/before/sidebar-dark-settings.png" width="360" alt="One Dark Pro settings cover the workspace"></a> | <a href="images/settings-modal/after/sidebar-dark-settings.png"><img src="images/settings-modal/after/sidebar-dark-settings.png" width="360" alt="One Dark Pro settings in a centered dialog"></a> |
