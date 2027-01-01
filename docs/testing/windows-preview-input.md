# Windows Preview input checks

Use a Windows desktop with Python 3.10 or later and a trusted Cmder
installation prepared with Hitty's startup wrapper. Build a clean
portable ZIP first. Build the test-only GUI separately from the same
revision. Never distribute the instrumented executable.

```powershell
python scripts/build-windows-preview.py --preview 04
cargo build --release --locked --features portable-preview,markdown-visual-tests --bin hitty-app
python scripts/windows-preview-input.py --archive "path/to/preview.zip" --app target/release/hitty-app.exe --cmder "path/to/cmder" --output target/input-results
```

Choose a new output directory for each run. Omit `--engine` for both
engines or specify `--engine native` or `--engine herdr-core` to isolate
a failure. Each run extracts the ZIP and copies Cmder to a temporary
directory. Only the extracted GUI is replaced. The bundled CLI reports
the pane engine and connection at each checkpoint.

With the prompt editor on, Shift+Enter must keep the draft editable.
Ctrl+C must cancel without running either line. Enter must execute each
line once, both after Shift+Enter and after pasting CRLF-separated text.
The test checks files after a subsequent command finishes, then checks
the terminal for the Chinese text echoed by the shell.

A foreground Python console program enables Kitty disambiguation and
bracketed paste. It must receive the exact sequence for Shift+Enter,
one delimited paste and a final printable sentinel before the shell
regains control. This checks application-visible VT input on Windows.

On an idle desktop, add --native-ime to test an installed Simplified
Chinese Pinyin IME. This temporarily focuses the verified fixture and
sends physical scan codes. Leave the keyboard alone during the test.
The check records marked text, confirms the first candidate with Space
and checks the submitted Chinese command output. It requires the first
candidate for zhongwen to be 中文. The default path uses no physical keys.

Inspect `summary.json`, `native-events.json` and the PrintWindow captures
under each engine directory. They may contain local paths. Review them
before sharing. One installed IME and a controlled VT probe do not
cover other layouts or third-party Agent shortcuts.
