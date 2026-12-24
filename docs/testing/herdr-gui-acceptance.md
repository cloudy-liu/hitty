# Herdr-core native GUI acceptance

Windows x86_64, November 29, 2026, Asia/Shanghai. The current prepared Cmder
wrapper passed the same native-window input sequence with the built-in and
herdr-core backends. Actual online Settings installation, visible fallback,
and recovery from a real hc transport interruption also passed.

All captures use the immutable application built from
`d08ed46734d53e3f347eee0fbcad6100c59d4bdb`. Integration `36e5a47` was merged
before this record; subsequent changes through that integration are acceptance
scripts and documentation. The application SHA-256 is
`7f358a702864dec1444fb34bffc99586a73e2129ee0ac4cd7d38ef57c65ba660`.
Each run's JSON contains the source revision, build command and binary hashes.

## Input and layout comparison

The opt-in `terminal-startup` fixture dispatches production GPUI `KeyDown`
events for text and shortcuts, calls `TerminalView::paste` for paste, and uses
the production theme handler. It does not write command bytes directly to the
PTY. Native window resizing exercises the platform resize callback.
Every screenshot checkpoint also runs public `hitty pane ls --all --json`:
all hc panes report actual engine `herdr-core`, a terminal address, owner and
connected state. Native runs report `native`.

| Interaction | Built-in | herdr-core | Observed result |
| --- | --- | --- | --- |
| Current startup wrapper | Pass | Pass | Isolated alias returns `73421` |
| Tab menu | Pass | Pass | Select a file and execute its content |
| Up/Down history | Pass | Pass | Down restores the unfinished draft |
| Ghost suggestion | Pass | Pass | Right accepts it; execution adds a new output |
| Ctrl+R | Pass | Pass | Select and execute the matching earlier command |
| Unicode paste | Pass | Pass | Exact `GUI_PASTE_中文_73196` output |
| Real Chinese IME | Pass | Pass | Composition, candidate commit, exact command output |
| Shift+Enter | Pass | Pass | Two-line draft retained without submission |
| Ctrl+C | Pass | Pass | Draft cancelled; neither line executes |
| Tabs, split and focus | Pass | Pass | Two tabs, three panes, Alt+Left and Ctrl+Tab+Enter |
| Window resize | Pass | Pass | Split panes change to 33 columns by 26 rows |
| Light theme | Pass | Pass | Existing panes redraw in the selected appearance |

The two runs copy the same prepared `cmd.exe /k` wrapper and verify all eight
vendor source hashes. Only the copied wrapper root and stock fallback path are
rewritten. Per-run Cmder histories, caches and logs are isolated. Prompt editor,
completion and history search are enabled; per-pane history is disabled, as in
the selected user setup. This preserves the installed Cmder source and user Lua.

All 37 saved PNGs were inspected. Captures are actual unmodified PrintWindow
images. The matching input scenes use a 2200 x 1400 client viewport at 200%
display scale, dark appearance, English UI and a steady cursor. The resize and
light-theme scenes both use a 1774 x 1187 client viewport. Settings uses
2400 x 1640 at the same scale. Final input captures repeat the same sequence
with a neutral hover position to avoid highlighting the close button.

| Built-in Tab completion | herdr-core Tab completion |
| --- | --- |
| ![Built-in completion](images/herdr-gui-input/native/02-tab-menu.png) | ![herdr-core completion](images/herdr-gui-input/herdr-core/02-tab-menu.png) |

| Built-in light theme after resize | herdr-core light theme after resize |
| --- | --- |
| ![Built-in light split](images/herdr-gui-input/native/11-light-theme.png) | ![herdr-core light split](images/herdr-gui-input/herdr-core/11-light-theme.png) |

Full checkpoint records:
[built-in](images/herdr-gui-input/native/native-events.json) and
[herdr-core](images/herdr-gui-input/herdr-core/native-events.json).
Final results:
[built-in](images/herdr-gui-input/native/summary.json) and
[herdr-core](images/herdr-gui-input/herdr-core/summary.json).

## Real IME composition

The normal Windows computer-use bridge failed before input: the native pipe
was unavailable (`os error 2`), and LCU input failed with `Transport closed`.
A specifically authorized fallback used Windows `SendInput` physical scan
codes only after checking the owned fixture marker, PID, HWND, executable and
foreground window. Foreground ownership is checked before every key batch.

The installed Simplified Chinese layout `0x8040804` received physical
`zhongwen` keys. Recorded marked text progressed from `z` to `zhong'wen`.
Space confirmed the real candidate `中文`; Enter submitted the command and
produced exactly `GUI_IME_中文_73196` on both backends. The helper restores the
prior layout, IME open state, foreground window and pointer. Unicode injection
and synthetic `WM_IME` messages are not used for this check.

| Built-in composing | herdr-core composing |
| --- | --- |
| ![Built-in IME composition](images/herdr-gui-input/native/ime-01-composing.png) | ![herdr-core IME composition](images/herdr-gui-input/herdr-core/ime-01-composing.png) |

| Built-in committed output | herdr-core committed output |
| --- | --- |
| ![Built-in IME output](images/herdr-gui-input/native/ime-03-output.png) | ![herdr-core IME output](images/herdr-gui-input/herdr-core/ime-03-output.png) |

PrintWindow records the native application's underlined composition and final
output. It does not capture the external Windows candidate popup. This is one
installed Chinese IME on Windows; other IMEs and Linux/macOS composition were
not exercised by this fixture.

## Real disconnect, recovery and fallback

A narrow transport gate forwards the real hc unchanged except when the fixture
temporarily prevents new `connect` calls. The driver verifies the exact process
chain from its GUI to its daemon, gate and real `hc connect` child before
terminating only that transport child. The private core remains alive.

Typing a command during reconnect displays:

> [Hitty: pane 1 input delivery failed: hc pane is reconnecting; delivery may be partial; input was not retried]

Recovery retains pane `%1`, terminal `t1`, the owner, core PID `28432` and shell
PID `19232`. A fresh command then returns `GUI_AFTER_RECONNECT`. The failed
command's file side effect remains absent after recovery, proving no replay in
this case. The exact identities and process ancestry are in the
[disconnect result](images/herdr-gui-input/disconnect/summary.json).

| Disconnected input | Same terminal after recovery |
| --- | --- |
| ![Input delivery error](images/herdr-gui-input/disconnect/03-input-error.png) | ![Recovered terminal](images/herdr-gui-input/disconnect/04-reconnected.png) |

Selecting hc with an intentionally absent executable produces a visible native
fallback and an interactive shell. Public diagnostics report `engine: native`
and the complete reason. At this viewport, the long remediation tail of the
fallback notice is clipped/overwritten by the initial Cmder prompt; the visible
portion identifies the native fallback and missing hc. The full reason remains
available in [the public record](images/herdr-gui-input/fallback/native-events.json).

![Visible native fallback and successful command](images/herdr-gui-input/fallback/02-fallback-interactive.png)

## Online Install and enable

The native Settings action downloaded the actual official 0.1.21 archive,
completed verification, installed all seven expected distribution files and
persisted the herdr-core selection. Shell program `powershell.exe` and arguments
`-NoLogo -NoProfile` were preserved. The installed files include the executable,
ConPTY DLL, OpenConsole executable, license and three third-party notices; their
SHA-256 values are retained in the [installation result](images/herdr-gui-input/online/online-install.json).

Each run has its own Hitty profile, `XDG_CONFIG_HOME`, `XDG_STATE_HOME` and unique
Windows named pipe. The pinned upstream configuration schema is tag `v0.1.21`,
commit `1b0393f80c35b1dae34f37934d33d0144a8fc8d7`. This config socket survives
Hitty clearing inherited `HC_*` variables. Passive discovery creates no core
state; explicit enablement validates the private core, which reports version
0.1.21 and zero terminals. Inspection and cleanup use the same private config
and state. No fake downloader was used.

| Before: runtime absent | After: installed and enabled |
| --- | --- |
| ![Online install before](images/herdr-gui-input/online/01-online-missing.png) | ![Online install after](images/herdr-gui-input/online/03-online-enabled.png) |

The [intermediate capture](images/herdr-gui-input/online/02-online-installing.png)
shows the download state and Cancel action.

## Reproduction and validation

Build immutable binaries with the locked dependency graph:

```sh
cargo build --locked -j 4 --features markdown-visual-tests --bin hitty-app --bin hitty --bin hitty-server
```

Place the three binaries and required ConPTY files together. Run the script on
Windows with a prepared copy of the current Cmder wrapper, using a new scratch
directory for every invocation. `--native-ime` requires an installed Simplified
Chinese IME and temporarily focuses only the verified fixture window. Run the
two IME invocations sequentially.

```sh
python scripts/herdr-gui-acceptance.py --app <immutable>/hitty-app.exe --cli <immutable>/hitty.exe --hc <hc.exe> --cmder <prepared-cmder> --scratch <new-root> --output <evidence/native> --engine native --native-ime
python scripts/herdr-gui-acceptance.py --app <immutable>/hitty-app.exe --cli <immutable>/hitty.exe --hc <hc.exe> --cmder <prepared-cmder> --scratch <new-root> --output <evidence/herdr-core> --engine herdr-core --native-ime
python scripts/herdr-gui-acceptance.py --app <immutable>/hitty-app.exe --cli <immutable>/hitty.exe --hc <hc.exe> --cmder <prepared-cmder> --scratch <new-root> --output <evidence/disconnect> --engine herdr-core --disconnect
python scripts/herdr-gui-acceptance.py --app <immutable>/hitty-app.exe --cli <immutable>/hitty.exe --hc <hc.exe> --cmder <prepared-cmder> --scratch <new-root> --output <evidence/fallback> --engine herdr-core --fallback
python scripts/herdr-gui-acceptance.py --app <immutable>/hitty-app.exe --scratch <new-root> --output <evidence/online> --online-install
```

This run kept build output, scratch, logs and `TEMP`/`TMP`/`TMPDIR` on D:.
Immutable binaries are under `D:/gh-prj/hitty-gui-binaries-20261129-d08ed46`.
Final scratch roots are `D:/gh-prj/hitty-gui-native-20261129-final3`,
`hitty-gui-hc-20261129-final3`, `hitty-gui-disconnect-20261129-02`,
`hitty-gui-fallback-20261129-01` and `hitty-gui-online-20261129-final`, all
under `D:/gh-prj`. Their fixture processes and private cores were stopped by
the harness cleanup. Logs are under `D:/gh-prj/hitty-build-20261129/logs`:
`gui-native-final3.log`, `gui-hc-final3.log`, `gui-disconnect2.log`,
`gui-fallback.log`, `gui-online-final.log`, `gui-final-build-d08ed46.log`,
`gui-cli-runtime-json.log` and `gui-i18n.log`. Successful GUI scripts are silent;
the committed JSON is their result record.

The acceptance work exposed missing actual-runtime fields in both public pane
JSON listing scopes. The new regression reproduced `null`, then passed with
the fix; the existing 14-case CLI end-to-end suite also passed. The existing
four localization tests passed after allowing the unchanged `herdr-core`
product name. The locked workspace/updater checks passed on the same product
source; see [the integration record](herdr-core-primary-acceptance.md).

Fixture corrections were separate from product fixes: exported terminal text
now omits wide-character spacer cells and retains combining characters;
Ctrl+Tab is followed by Enter to confirm the existing switcher; and assertions
normalize line wrapping in the input-error notice. None changes terminal input
semantics. These fresh Windows results do not establish genuine provider-Agent
acceptance or interactive acceptance on the other release platforms.
