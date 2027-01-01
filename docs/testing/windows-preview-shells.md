# Windows Preview shell regression checks

Build a test ZIP from the repository root on Windows x64.

```powershell
python scripts/build-windows-preview.py --preview 03
```

Run the public CLI against fresh extractions from the repository root.
The optional Cmder path must point to a trusted installation with the
prepared Hitty wrapper. Its startup scripts execute in a disposable copy.
The copy excludes history and caches. The original installation is read-only.

```powershell
python scripts/windows-preview-shells.py "path/to/preview.zip" --cmder "path/to/cmder"
```

Without the Cmder argument the suite checks CMD and Windows PowerShell
on the bundled Core and an explicit Native override. PowerShell 7 is also
checked when pwsh.exe is on PATH. Each shell must write
a marker in a working directory containing spaces and Chinese characters.
The Core cases deliberately omit `pane_engine` to exercise default handling.
The Cmder case starts cmd.exe with /k and the copied hitty-init.cmd,
checks a profile variable, and calls a temporary DOSKEY alias.
