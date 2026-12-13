# Settings in the sidebar footer

This records `5f69061`. See [Settings in the title bar](settings-titlebar.md)
for the rollback and current placement.

Settings sits outside the scrolling session list. Its muted label shares the
session-title size (13px at a 16px UI base), with a 16px gear and a full-width,
40px-high click target. It reuses the existing Settings action and shortcut.
A hidden sidebar, top tabs or empty home view retains the titlebar gear.
Document headers budget only the visible titlebar tiles.

## Reproduce

Before is `d3cd85f` and After is `5f69061`. Use the capture script from
`5f69061` for this comparison. Both use a 1100 × 700 logical
client at Windows 200% scale, English UI, 16px UI font, 15px terminal font,
disabled cursor blinking and the same terminal directory. Each scene uses
isolated temporary data. PrintWindow and posted input leave the real pointer
untouched; the script stops its own application and daemon.

```powershell
cargo build --offline --locked --features markdown-visual-tests --bin hitty-app --bin hitty
# Capture Before using the baseline binary, then After using this branch:
python scripts/sidebar-settings-native.py --stage before --bin-dir <baseline-bin-dir> --scale 2
python scripts/sidebar-settings-native.py --stage after --bin-dir target/debug --scale 2
python scripts/sidebar-settings-native.py --stage after --bin-dir target/debug --scale 2 --many-tabs
```

The fixture checks the 2200 × 1400 physical client size and opens Settings
from the light/dark footer, collapsed sidebar and top tabs. The long-list
scene counts 32 real panes, scrolls both ways and opens Settings at the end.

## Evidence

| Before · light | After · light |
| --- | --- |
| <a href="images/sidebar-settings/before/sidebar-light.png"><img src="images/sidebar-settings/before/sidebar-light.png" width="360" alt="Before: titlebar gear"></a> | <a href="images/sidebar-settings/after/sidebar-light.png"><img src="images/sidebar-settings/after/sidebar-light.png" width="360" alt="After: quiet Settings footer"></a> |

| Before · dark | After · dark |
| --- | --- |
| <a href="images/sidebar-settings/before/sidebar-dark.png"><img src="images/sidebar-settings/before/sidebar-dark.png" width="360" alt="Before: dark titlebar gear"></a> | <a href="images/sidebar-settings/after/sidebar-dark.png"><img src="images/sidebar-settings/after/sidebar-dark.png" width="360" alt="After: dark Settings footer"></a> |

| 32 sessions · list at the top | 32 sessions · list at the bottom |
| --- | --- |
| <a href="images/sidebar-settings/after/many-tabs-top.png"><img src="images/sidebar-settings/after/many-tabs-top.png" width="360" alt="Sessions 01–10 above Settings"></a> | <a href="images/sidebar-settings/after/many-tabs-bottom.png"><img src="images/sidebar-settings/after/many-tabs-bottom.png" width="360" alt="Session 32 fully visible above Settings"></a> |

Fallback captures: [collapsed sidebar](images/sidebar-settings/after/collapsed.png),
[top tabs](images/sidebar-settings/after/top-tabs.png).
Settings opened from every entry point; the light routes share the same view:
[light Settings](images/sidebar-settings/after/sidebar-light-settings.png),
[dark Settings](images/sidebar-settings/after/sidebar-dark-settings.png).

## Validation

The four existing `titlebar_action_tests` cover font scaling (16px/24px),
all tab layouts, focus restoration, clicks and shortcuts. The long-list check
uses a 180px sidebar in a 400px-tall window, scrolls 32 sessions and filters
out every row while keeping Settings fixed and clickable.

```powershell
cargo fmt --all -- --check
cargo test --offline --locked --workspace --features updater titlebar_action_tests -- --test-threads=4
python -m py_compile scripts/sidebar-settings-native.py
```

The full workspace/updater run at `d5567e7` passed 3397 tests, with 0 failures
and 14 ignored checks. Full contributor checks are in [README.md](README.md).
The cleanup re-ran the four UI tests and native captures; footer pixels were
identical in light, dark and both ends of the 32-session list.
Local build/test logs are under `target/sidebar-settings-*.log`.
Native visual acceptance covers Windows; CI supplies other platform checks.
