# Settings in the sidebar footer

Settings uses a full-width, left-aligned gear-and-label button at the bottom
of the session sidebar, matching the supplied design reference. The footer
sits outside the scrolling and filtered session list. Its low-frequency
label uses the session-title size (13px at a 16px UI base), a 16px gear and
the existing muted foreground, with a 40px-high click target. It reuses the
Settings action and shortcut tooltip, with English, Chinese and Japanese
labels. A hidden sidebar, top tabs, or an empty home view keeps the titlebar
gear available. The footer and titlebar gear never appear together.
The titlebar and document headers budget the actual visible tile count, so
the remaining controls stay put when documents switch between dock and fill.

The user requested direct native implementation and a PR after supplying
the reference, replacing the initial HTML prototype request.

## Reproduce native evidence

The Before build is `d3cd85f` (the accepted main branch before this change).
Both stages use a 1100 × 700 logical client, Windows 200% display scaling,
the same isolated terminal directory, English UI, 16px UI font, 15px terminal
font, and disabled cursor blinking. Each scene starts with fresh temporary
configuration and data. The script cleans up its own application and daemon.
It posts input directly to the window and captures with PrintWindow without
moving the real pointer.

```powershell
cargo build --offline --locked --features markdown-visual-tests --bin hitty-app --bin hitty
python scripts/sidebar-settings-native.py --stage before --bin-dir target/debug --scale 2
# Build this branch with the same command, then:
python scripts/sidebar-settings-native.py --stage after --bin-dir target/debug --scale 2
```

The script checks the actual physical client size (2200 × 1400). After
captures also exercise the footer or fallback gear to open Settings.

| Scene | Before | After |
| --- | --- | --- |
| Light sidebar | ![Before: titlebar gear](images/sidebar-settings/before/sidebar-light.png) | ![After: footer Settings](images/sidebar-settings/after/sidebar-light.png) |
| Dark sidebar | ![Before: dark titlebar gear](images/sidebar-settings/before/sidebar-dark.png) | ![After: dark footer Settings](images/sidebar-settings/after/sidebar-dark.png) |
| Collapsed sidebar | ![Before: collapsed sidebar](images/sidebar-settings/before/collapsed.png) | ![After: fallback gear](images/sidebar-settings/after/collapsed.png) |
| Top tabs | ![Before: top tabs](images/sidebar-settings/before/top-tabs.png) | ![After: top tabs fallback gear](images/sidebar-settings/after/top-tabs.png) |

Settings opened through the light footer, dark footer, collapsed-sidebar
gear and top-tabs gear respectively:

![Light footer opens Settings](images/sidebar-settings/after/sidebar-light-settings.png)
![Dark footer opens Settings](images/sidebar-settings/after/sidebar-dark-settings.png)
![Collapsed-sidebar gear opens Settings](images/sidebar-settings/after/collapsed-settings.png)
![Top-tabs gear opens Settings](images/sidebar-settings/after/top-tabs-settings.png)

## Many sessions

With 32 real sessions, only the session list scrolls. The workspace header,
search and Settings footer stay fixed. Scrolling to the end leaves Session 32
fully visible above Settings; the footer also opens Settings from that state.

```powershell
python scripts/sidebar-settings-native.py --stage after --bin-dir target/debug --scale 2 --many-tabs
```

The fixture creates and counts 32 isolated panes, posts upward and downward
wheel events through `scripts/post-mouse-wheel.ps1`, and captures the actual
window at both ends of the list using PrintWindow.

| List at the top | List at the bottom |
| --- | --- |
| <a href="images/sidebar-settings/after/many-tabs-top.png"><img src="images/sidebar-settings/after/many-tabs-top.png" width="360" alt="Sessions 01–10 and the fixed Settings footer"></a> | <a href="images/sidebar-settings/after/many-tabs-bottom.png"><img src="images/sidebar-settings/after/many-tabs-bottom.png" width="360" alt="Session 32 fully visible above the fixed Settings footer"></a> |

[Settings opened from the overflowing list](images/sidebar-settings/after/many-tabs-settings.png).

## Quieter Settings typography

The previous footer used a 14px label and an 18px gear. The refined label
shares the session-title typography token (0.8125rem) and uses a 16px gear,
so this low-frequency action carries less visual weight. The muted color
and full-width, 40px-high click target retain their existing behavior.

The Before captures below come from `91d6e83`; After uses the same native
fixture, viewport, display scale, theme and UI settings.

| Before · 14px label / 18px gear | After · 13px label / 16px gear |
| --- | --- |
| <a href="images/sidebar-settings/quiet-before/sidebar-light.png"><img src="images/sidebar-settings/quiet-before/sidebar-light.png" width="360" alt="Before: larger light footer label and gear"></a> | <a href="images/sidebar-settings/after/sidebar-light.png"><img src="images/sidebar-settings/after/sidebar-light.png" width="360" alt="After: quieter light Settings footer"></a> |
| <a href="images/sidebar-settings/quiet-before/sidebar-dark.png"><img src="images/sidebar-settings/quiet-before/sidebar-dark.png" width="360" alt="Before: larger dark footer label and gear"></a> | <a href="images/sidebar-settings/after/sidebar-dark.png"><img src="images/sidebar-settings/after/sidebar-dark.png" width="360" alt="After: quieter dark Settings footer"></a> |

The matching 32-session Before captures are retained under `quiet-before/`
as `many-tabs-top.png` and `many-tabs-bottom.png`.

## Automated coverage

The existing titlebar action tests cover home focus, keyboard access, the
command palette and all tab layouts at 16px and 24px UI font sizes, with the
right panel both open and closed. They now assert that exactly one Settings
navigation entry is visible, that the footer stays within the sidebar, and
that its content is left-aligned.

A focused GPUI check uses 32 sessions in a 180px sidebar and a 400px-tall
window, scrolls to the end, filters out every session, then opens Settings
through both the footer and the keyboard shortcut. Document checks retain
coverage for Settings access while a document fills the central area.

Validation commands (Git for Windows' `usr/bin` is on the test process PATH):

```powershell
cargo fmt --all -- --check
cargo check --offline --locked --workspace --all-targets --features updater
cargo test --offline --locked --workspace --features updater -- --test-threads=4
python scripts/sync-agent-detection.py --check
python -m unittest discover -s scripts -p 'test_sync_agent_detection.py'
python -m py_compile scripts/sidebar-settings-native.py scripts/tooltip-density-native.py
```

The original locked workspace/updater run at `d5567e7` passed 3397 tests with
0 failures and 14 ignored checks. This includes 1909 application tests, 1288 core tests,
32 updater tests, 138 CLI tests and the workspace integration suites.
Local build and workspace-test logs are retained under
`target/sidebar-settings-check.log` and `target/sidebar-settings-tests.log`.

The typography refinement passed a locked native application build and the
four existing `titlebar_action_tests`, including 16px/24px UI font settings,
the 180px sidebar, scrolling, filtering, clicks and keyboard access:

```powershell
cargo test --offline --locked --workspace --features updater titlebar_action_tests -- --test-threads=4
```

The standard and 32-session native fixtures were repeated after the change.
Logs are under `target/sidebar-settings-quiet-build.log` and
`target/sidebar-settings-quiet-tests.log`.

Native visual acceptance covers Windows. The PR's CI checks provide the
remaining platform build and test coverage.
