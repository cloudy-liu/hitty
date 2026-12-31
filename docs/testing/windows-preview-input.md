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

Inspect `summary.json`, `native-events.json` and the PrintWindow captures
under each engine directory. They may contain local paths. Review them
before sharing. These checks drive GPUI input events. They do not cover
physical key layouts, IME composition or third-party Agent shortcuts.
