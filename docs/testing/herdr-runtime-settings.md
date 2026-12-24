# Runtime and Settings acceptance

Task A of issue #23, recorded on 2026-11-29. This verifies runtime setup and
the Settings controls on Windows. Broader pane lifecycle, collaboration and
release acceptance are recorded separately.

## Behavior verified

The public `RuntimeManager` setup boundary passed eight tests, including the
opt-in test using the actual official Windows 0.1.21 archive:

- Passive discovery reports missing or incompatible installations without
  starting a core or creating a profile.
- Compatible installations are reused. Enablement validates the live core's
  version, protocol generation, framing and required methods before saving.
- A current binary cannot enable an older running shared core.
- Corrupt, interrupted and cancelled downloads leave no published runtime or
  changed engine preference.
- The verified archive installs the executable, both ConPTY components and
  license notices. Subsequent discovery and installation reuse that copy.
- Successful enablement and switching to built-in preserve the shell setting.
  A failed configuration write leaves the in-memory selection unchanged.

The tests use an external fake `hc connect` peer for incompatibility cases,
and a supplied official archive for extraction. They do not contact the user's
default core. The archive SHA-256 is
`a8984634c35b58ba82d0aec078d5a5e6004da01d5a25b3daf822ab5e31c7312b`.

The native application run used a temporary Hitty profile and an explicit shim
that injects a unique hc session and private config/state directories. Clicking
**Enable herdr-core** persisted the choice; reopening Settings retained it.
Tab from the search input reached **Use built-in**, and Enter persisted native.
Searching `hc` highlighted both runtime rows with the action still visible.
The saved shell stayed `powershell.exe -NoLogo` throughout.

A live terminal created by a separate client in that isolated core remained
`live`, with the same address `t3` and shell PID `26648`, before and after the
selection changes. This proves setup does not restart the shared core or its
unrelated terminals; recovery of Hitty-owned panes belongs to task B. The
fixture killed and removed only its own terminal afterward.

The same run captured missing runtime, incompatible binary, incompatible live
core and environment-override states. The incompatible live-core action left
the saved selection native. See the exact observed state in
[native-acceptance.json](images/herdr-runtime-settings/native-acceptance.json).

## Native images

All 19 saved PNGs were inspected. Runtime controls, localized text, long-path
wrapping, keyboard focus and failure text are readable without overlap. These
are actual GPUI window captures from `capture-native-window.ps1` using
PrintWindow, with no pointer painted into the images.

Each Before/After pair uses Terminal settings, the same light theme, default
shell settings, 1200 × 820 logical viewport and 200% display scale. Before is
`4c8ff56` with only fixture language/Terminal routing added; After is the runtime
implementation based on that revision. The metadata includes binary hashes.

| Language | Before | After |
| --- | --- | --- |
| English | ![English before](images/herdr-runtime-settings/before-runtime-settings-en.png) | ![English after](images/herdr-runtime-settings/after-runtime-settings-en.png) |
| Chinese | ![Chinese before](images/herdr-runtime-settings/before-runtime-settings-zh.png) | ![Chinese after](images/herdr-runtime-settings/after-runtime-settings-zh.png) |
| Japanese | ![Japanese before](images/herdr-runtime-settings/before-runtime-settings-ja.png) | ![Japanese after](images/herdr-runtime-settings/after-runtime-settings-ja.png) |

| Native interaction | Evidence |
| --- | --- |
| Persisted selection after reopening | ![Persisted engine](images/herdr-runtime-settings/native-persisted.png) |
| Keyboard focus on built-in action | ![Keyboard focus](images/herdr-runtime-settings/native-keyboard-focus.png) |
| Settings search | ![Search matches](images/herdr-runtime-settings/native-search-hc.png) |
| Missing runtime | ![Install action](images/herdr-runtime-settings/native-missing.png) |
| Incompatible installed binary | ![Incompatible installation](images/herdr-runtime-settings/native-incompatible.png) |
| Incompatible running core | ![Live-core failure](images/herdr-runtime-settings/native-live-incompatible.png) |
| Environment override | ![Override disclosure](images/herdr-runtime-settings/native-override.png) |

## Reproduction and checks

Run from the runtime worktree. Supply the reviewed archive explicitly so the
installer test cannot silently skip:

```powershell
$env:HITTY_TEST_HC_ARCHIVE = "$env:TEMP/hitty-hc-0.1.21-windows.zip"
cargo test --locked -p hitty-core --test hc_runtime -- --include-ignored
cargo test --locked -p hitty-core --lib core::config::tests
cargo build --locked --features markdown-visual-tests --bin hitty-app
python scripts/runtime-settings-native.py --app target/debug/hitty-app.exe --isolated-hc D:/gh-prj/hitty-runtime-accept-af6aba95/hc-isolated.exe --output docs/testing/images/herdr-runtime-settings --scale 2
python scripts/agent-pane-native-visual.py capture target/debug/hitty-app.exe docs/testing/images/herdr-runtime-settings --phase after --scale 2 --only runtime-settings-en runtime-settings-zh runtime-settings-ja
```

The isolated shim path is an acceptance fixture, not a production installation.
It must remove `HC_SOCKET` and `HC_TERMINAL_ID`, then inject a fresh `HC_SESSION`
and private hc config/state after Hitty clears inherited session variables.
Never substitute an ordinary installed `hc` for that shim in the native test.

Pre-integration checks: runtime tests **8 passed**; existing config tests
**59 passed**; locked native fixture build **passed**; all native actions above
**passed**. Formatting-only cleanup followed the captures. No dependency
version, Cargo lockfile, Git revision pin or CI action pin changed.

After merging integration `1f89c74` (including its workspace release version
0.5.5), runtime tests passed **8/8**, config tests **59/59**, and the fake-core
adapter tests **7/7**. The locked native fixture build also passed. The
installed-core unit test was explicitly skipped so the check could not connect
to a default core. Rust formatting, Python script compilation and
`git diff --check` also passed. Build and test logs are in
`C:/Users/cloudy/.codex/tmp/hitty-herdr-20261129/runtime-merged-*.log`.

Windows native visual acceptance is verified. Linux/macOS runtime execution,
the macOS signature check and native appearance on those systems remain for
platform acceptance. The portable archive test can be run there with the
matching official archive in `HITTY_TEST_HC_ARCHIVE`. Network failure injection
was exercised at the downloader boundary; an actual disrupted internet
download and the entire missing-runtime GUI download flow were not claimed as
live-service passes.
