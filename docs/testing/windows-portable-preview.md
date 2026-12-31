# Windows portable Preview

The Windows portable Preview workflow runs for pushes and pull requests
targeting `integration/herdr-core`. It uploads an Actions artifact for 14
days. Download the artifact, unpack it, then extract the inner ZIP into a
new writable directory. Keep the entire folder together. No installer,
global CLI install or separate Core download is required to run it.

To build locally on Windows x64 with the normal Hitty build prerequisites
and Python 3, run the following from the repository root.

```powershell
python scripts/build-windows-preview.py --preview 02
```

Use the ZIP, JSON manifest and SHA-256 file in `target`. A revision ending
in `-local` includes uncommitted changes. Verify the ZIP before extraction
with `Get-FileHash -Algorithm SHA256 <zip>`. Compare the result with the
first field in the accompanying `.sha256` file.

Run `python scripts/verify-windows-preview.py <zip>` to verify the digest
and manifest, start two private sessions and check that the first still
accepts commands with its original Core PID after the second exits.

## Acceptance

1. Keep Stable open. Extract the Preview twice, including a directory with
   spaces and Chinese characters. Launch both copies with `Hitty-Preview.exe`.
2. Check the wide title bar and tray tooltip against the manifest. Narrow
   windows use a shorter Preview indicator.
3. In each root, run `.\app\hitty.exe pane ls --all --json`. Check that
   the new pane uses herdr-core and is connected. Send different echo
   commands in each copy and check the output stays in the intended pane.
4. Check that each `data/runtime-config/herdr-core/config.toml` uses a
   distinct pipe. Confirm the server PID belongs to the bundled binary
   in the same extraction before testing shutdown.
5. Close a window, reopen it and check the session survived. Save any
   important work. Choose Quit from that copy's tray menu and confirm.
   Verify the other copy and Stable still accept input and the first
   copy has no remaining app, daemon or Core processes.
6. Repeat with the other copy. Do not move or delete a running extraction.

Preview reuses the user's shell and Agent login environment. Commands
can still write to real files. Use disposable projects for these checks.
