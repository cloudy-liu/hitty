# Pinned group header badge

Pinned groups already sort to the top of the sidebar and sit above the pinned
divider. Group headers no longer repeat that state with a static
`pin-filled.svg` badge next to the project title, matching the Codex app's
pattern where pinned rows carry no permanent pin icon.

Hovering a group header still reveals the pin/unpin action button on the
trailing action strip (`sidebar-group-actions`), alongside New Tab and More.
Previously a hovered pinned header showed both the static badge and the action
button. The right-click context menu still offers Pin/Unpin, and the tab count
next to the group name is unchanged for pinned and unpinned groups alike.

## Evidence

Windows PrintWindow captures at 200% display scale. The sidebar fixture uses an
1100 × 700 logical window with `hitty` pinned and three other groups unpinned.
Both builds use the same fixture, themes, viewport, language, and settings.

| Before | After |
| --- | --- |
| <a href="images/sidebar-pinned-badge/before/zh-CN-dark.png"><img width="360" src="images/sidebar-pinned-badge/before/zh-CN-dark.png" alt="before-zh-CN-dark"></a> | <a href="images/sidebar-pinned-badge/after/zh-CN-dark.png"><img width="360" src="images/sidebar-pinned-badge/after/zh-CN-dark.png" alt="after-zh-CN-dark"></a> |
| <a href="images/sidebar-pinned-badge/before/en-light.png"><img width="360" src="images/sidebar-pinned-badge/before/en-light.png" alt="before-en-light"></a> | <a href="images/sidebar-pinned-badge/after/en-light.png"><img width="360" src="images/sidebar-pinned-badge/after/en-light.png" alt="after-en-light"></a> |
| <a href="images/sidebar-pinned-badge/before/en-dark-hover.png"><img width="360" src="images/sidebar-pinned-badge/before/en-dark-hover.png" alt="before-en-dark-hover"></a> | <a href="images/sidebar-pinned-badge/after/en-dark-hover.png"><img width="360" src="images/sidebar-pinned-badge/after/en-dark-hover.png" alt="after-en-dark-hover"></a> |

`zh-CN-dark` and `en-light` move the pointer away from the sidebar (non-hover).
`en-dark-hover` keeps the pointer on the pinned `hitty` group header: the
unpin button appears on the right with no duplicate pin badge beside the title.

## Validation

Windows locked builds and tests passed:

- `cargo build --locked --bin hitty-app --bin hitty --bin hitty-server`
- `cargo test --locked --workspace` (3,451 passed, 13 ignored, 0 failed)
- `cargo test --locked --features updater --bin hitty-updater` (32 passed, 1 ignored, 0 failed)
- `cargo fmt --all -- --check`
- `bash .github/scripts/check-host-boundary.sh` (`host boundary clean: 130 files in src/ui src/terminal, no direct fs/git calls`)

## Reproduction

Build each revision with `--locked`, keep each revision's `hitty-app.exe`,
`hitty.exe`, and `hitty-server.exe` in its own `--bin-dir` folder, then run
on a 200% scale display with isolated user data:

```powershell
cargo build --locked --bin hitty-app --bin hitty --bin hitty-server
python scripts/sidebar-project-icons-native.py --stage before --bin-dir <before-bin-dir> --output-root docs/testing/images/sidebar-pinned-badge --scale 2 --scene en-light --scene en-dark-hover --scene zh-CN-dark
python scripts/sidebar-project-icons-native.py --stage after --bin-dir <after-bin-dir> --output-root docs/testing/images/sidebar-pinned-badge --scale 2 --scene en-light --scene en-dark-hover --scene zh-CN-dark
cargo test --locked --workspace
cargo test --locked --features updater --bin hitty-updater
bash .github/scripts/check-host-boundary.sh
```
