# Settings in the title bar

Settings is the gear beside Search in the upper-right corner. The rollback
restores the placement used before `5f69061` and reserves space for the gear
in document headers.

## Windows evidence

Before uses `4acdea0` and After uses the rollback. Each PrintWindow capture
uses an isolated profile, a single terminal in the same directory, an
1100 × 700 logical client at 200% display scale, and 16px UI text.

| Before · One Light | After · One Light |
| --- | --- |
| <a href="images/settings-titlebar/before/sidebar-light.png"><img src="images/settings-titlebar/before/sidebar-light.png" width="360" alt="Settings in the lower-left sidebar footer"></a> | <a href="images/settings-titlebar/after/sidebar-light.png"><img src="images/settings-titlebar/after/sidebar-light.png" width="360" alt="Settings gear in the upper-right title bar"></a> |

| Before · One Dark Pro | After · One Dark Pro |
| --- | --- |
| <a href="images/settings-titlebar/before/sidebar-dark.png"><img src="images/settings-titlebar/before/sidebar-dark.png" width="360" alt="Dark theme with Settings in the sidebar footer"></a> | <a href="images/settings-titlebar/after/sidebar-dark.png"><img src="images/settings-titlebar/after/sidebar-dark.png" width="360" alt="Dark theme with Settings in the title bar"></a> |

The upper-right gear opens Settings with the sidebar expanded or collapsed
and with top tabs. The After screenshots match the archived title-bar
captures from before `5f69061` in both themes. The opened Settings captures
also match across the rollback. [Settings opened from the restored gear](images/settings-titlebar/after/sidebar-light-settings.png).

## Reproduce

Build both revisions with the same locked dependencies and keep the Before
executables in `target/settings-titlebar-main-before`. Run the capture script from
the rollback revision.

```powershell
cargo build --offline --locked --features markdown-visual-tests --bin hitty-app --bin hitty
python scripts/sidebar-settings-native.py --stage before --bin-dir target/settings-titlebar-main-before --settings-in-footer --output-root target/settings-titlebar-pr-captures
python scripts/sidebar-settings-native.py --stage after --bin-dir target/debug --output-root target/settings-titlebar-pr-captures
```

Run the existing [contributor checks](README.md), including the title-bar,
document-layout and updater tests in the workspace suite.
