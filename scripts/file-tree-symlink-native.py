"""Capture the production Files panel with ordinary entries and directory links."""

import argparse
import hashlib
import json
from pathlib import Path
import runpy
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]
wait_for = runpy.run_path(str(ROOT / "scripts/bootstrap-native-smoke.py"))["wait_for"]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--stage", choices=("before", "after"), required=True)
    parser.add_argument("--fixture", type=Path, required=True)
    parser.add_argument("--output", type=Path, help="override the evidence directory")
    args = parser.parse_args()
    binary = args.binary.resolve(strict=True)
    fixture = args.fixture.resolve()
    fixture.mkdir(parents=True, exist_ok=True)
    (fixture / "shared").mkdir(exist_ok=True)
    (fixture / "shared/example.txt").write_text("Shared content\n", encoding="utf-8")
    (fixture / "README.md").write_text(
        "# File links\n\nThe Files panel contains a physical folder and a link to it.\n",
        encoding="utf-8")
    (fixture / "settings.json").write_text('{"theme": "system"}\n', encoding="utf-8")
    link = fixture / "shared-link"
    if not link.exists():
        # Junctions exercise the same is_symlink path without administrator rights.
        subprocess.run(["cmd", "/c", "mklink", "/J", str(link), str(fixture / "shared")],
                       check=True, capture_output=True, creationflags=subprocess.CREATE_NO_WINDOW)
    output = (args.output or ROOT / "docs/testing/images/file-tree-symlinks" / args.stage).resolve()
    output.mkdir(parents=True, exist_ok=True)
    for dark in (False, True):
        theme = "dark" if dark else "light"
        profile = Path(tempfile.mkdtemp(prefix="hitty-tree-links-"))
        result = profile / "ready.json"
        options = {
            "root": str(fixture), "files": ["README.md"], "output": str(result),
            "width": 1000, "height": 640, "right_panel": True, "panel_mode": "files",
            "panel_width": 260, "dark": dark, "preview": False, "hover_at": [1, 1],
            "hold_seconds": 90,
        }
        settings = profile / "options.json"
        settings.write_text(json.dumps(options), encoding="utf-8")
        with (profile / "app.log").open("wb") as log:
            process = subprocess.Popen(
                [str(binary), "--config-dir", str(profile), "--document-visual", str(settings)],
                stdout=log, stderr=log, creationflags=subprocess.CREATE_NO_WINDOW)
            try:
                def ready():
                    if process.poll() is not None:
                        raise RuntimeError((profile / "app.log").read_text(errors="replace"))
                    return json.loads(result.read_text()) if result.exists() else None

                metadata = wait_for(ready, "native Files panel")
                scale = metadata["scale_factor"]

                def capture(name, point):
                    target = output / f"{theme}-{name}.png"
                    report = subprocess.run([
                        "powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File",
                        str(ROOT / "scripts/capture-native-window.ps1"), "-ProcId", str(process.pid),
                        "-Out", str(target), "-MoveTo",
                        ",".join(str(round(p * scale)) for p in point), "-SettleMs", "1500",
                    ], check=True, capture_output=True, text=True, timeout=30).stdout.strip()
                    panel = output / f"{theme}-{name}-panel.png"
                    # Keep native pixels, using the same System.Drawing as PrintWindow.
                    subprocess.run(["powershell", "-NoProfile", "-Command", (
                        "Add-Type -AssemblyName System.Drawing; "
                        f"$image = [System.Drawing.Bitmap]::FromFile('{target}'); "
                        f"$box = New-Object System.Drawing.Rectangle ($image.Width - {round(300 * scale)}), 0, "
                        f"{round(300 * scale)}, {round(320 * scale)}; "
                        "$panel = $image.Clone($box, $image.PixelFormat); $image.Dispose(); "
                        f"$panel.Save('{panel}'); $panel.Dispose()"
                    )], check=True, capture_output=True, text=True, timeout=15)
                    return report

                metadata.update(stage=args.stage, binary_sha256=hashlib.sha256(binary.read_bytes()).hexdigest(),
                                fixture=str(fixture), link_kind="Windows junction", options=options)
                metadata["capture"] = capture("tree", (1, 1))
                if args.stage == "after":
                    metadata["tooltip_capture"] = capture("tooltip", (800, 150))
                (output / f"{theme}.json").write_text(json.dumps(metadata, indent=2) + "\n",
                                                      encoding="utf-8", newline="\n")
                print(f"Captured {args.stage} {theme}: {output}", flush=True)
            finally:
                if process.poll() is None:
                    process.terminate()
                    process.wait(timeout=15)


if __name__ == "__main__":
    main()
