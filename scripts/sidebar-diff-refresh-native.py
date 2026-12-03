"""Verify sidebar Diff refresh through a native window and isolated Git worktree.

Build with --features markdown-visual-tests. Git runs without a console window:
activating a console would trigger the application's focus refresh and hide the bug.
"""

import argparse
import ctypes
import json
import os
from pathlib import Path
import subprocess
import tempfile
import time


ROOT = Path(__file__).resolve().parents[1]
FLAGS = subprocess.CREATE_NO_WINDOW


def run(*args, **kwargs):
    return subprocess.run(args, check=True, capture_output=True, text=True,
                          creationflags=FLAGS, timeout=30, **kwargs).stdout.strip()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--phase", choices=("before", "after"), required=True)
    parser.add_argument("--worktree", action="store_true")
    parser.add_argument("--sessions", action="store_true", help="use the existing six-session fixture")
    args = parser.parse_args()
    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=True)
    fixture = Path(tempfile.mkdtemp(prefix="hitty-diff-refresh-"))
    repo = fixture / ("main" if args.worktree else "repo")
    repo.mkdir()

    def git(*arguments):
        return run("git", "-c", "commit.gpgsign=false", "-c", "core.hooksPath=",
                   "-c", "core.autocrlf=false", "-C", str(repo), *arguments)

    git("init", "-b", "main")
    git("config", "user.name", "Hitty fixture")
    git("config", "user.email", "fixture@hitty.example.invalid")
    (repo / "README.md").write_text("# Diff refresh fixture\n\nInitial content.\n", encoding="utf-8")
    (repo / "notes.txt").write_text("Initial note.\n", encoding="utf-8")
    git("add", ".")
    git("commit", "-m", "test: initialize sidebar diff fixture")
    if args.worktree:
        git("worktree", "add", "-b", "feat/refresh", str(fixture / "repo"))
        repo = fixture / "repo"
    (repo / "archive").mkdir()
    (repo / "README.md").write_text(
        "# Diff refresh fixture\n\nUpdated content.\nAdditional content.\n", encoding="utf-8")
    options = dict(root=str(repo), files=["README.md"], output=str(fixture / "ready.json"),
                   preview=True, width=1000, height=700, dark=True, sidebar_width=310,
                   right_panel=False, readme=args.sessions, hold_seconds=600)
    (fixture / "options.json").write_text(json.dumps(options), encoding="utf-8")
    prefix = args.phase + ("-worktree" if args.worktree else "") + ("-sessions" if args.sessions else "")
    records = {}
    with (fixture / "app.log").open("wb") as log:
        app = subprocess.Popen([str(args.binary.resolve()), "--config-dir", str(fixture / "config"),
                                "--document-visual", str(fixture / "options.json")],
                               stdout=log, stderr=log, creationflags=FLAGS)
        try:
            deadline = time.monotonic() + 30
            while not (fixture / "ready.json").exists():
                assert app.poll() is None, "native fixture exited before becoming ready"
                assert time.monotonic() < deadline, "native fixture did not become ready"
                time.sleep(0.1)
            scale = json.loads((fixture / "ready.json").read_text())["scale_factor"]
            user = ctypes.windll.user32

            @ctypes.WINFUNCTYPE(ctypes.c_bool, ctypes.c_void_p, ctypes.c_void_p)
            def show(hwnd, _):
                owner = ctypes.c_ulong()
                user.GetWindowThreadProcessId(hwnd, ctypes.byref(owner))
                title = ctypes.create_unicode_buffer(256)
                user.GetWindowTextW(hwnd, title, 256)
                if owner.value == app.pid and "acceptance" in title.value:
                    user.ShowWindow(hwnd, 4)  # Show without activating the fixture.
                return True

            user.EnumWindows(show, 0)

            def capture(scene, delay=500, click=None):
                path = (fixture if click else output) / f"{prefix}-{scene}.png"
                move = "1,1" if click is None else f"{int(click[0] * scale)},{int(click[1] * scale)}"
                run("powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File",
                    str(ROOT / "scripts/capture-native-window.ps1"), "-ProcId", str(app.pid),
                    "-Out", str(path), "-MoveTo", move, "-SettleMs", str(delay),
                    *(["-Click"] if click else []))
                return path

            def badge(path):
                # Inspect only the row's reserved Diff area, avoiding agent status colors.
                script = """
Add-Type -AssemblyName System.Drawing
$bitmap = [Drawing.Bitmap]::FromFile($env:HITTY_CAPTURE_IMAGE)
$scale = [double]::Parse($env:HITTY_CAPTURE_SCALE, [Globalization.CultureInfo]::InvariantCulture)
if ($bitmap.Width -lt 900*$scale) { throw 'Fixture is minimized; invalid capture' }
$red=0; $green=0; $pixels=[Collections.Generic.List[int]]::new()
for ($y=[int](170*$scale); $y -lt [int](195*$scale); $y++) {
  for ($x=[int](255*$scale); $x -lt [int](305*$scale); $x++) {
    $p=$bitmap.GetPixel($x,$y); $pixels.Add($p.ToArgb())
    if ($p.R -gt 140 -and $p.R -gt $p.G*1.25 -and $p.R -gt $p.B*1.25) { $red++ }
    if ($p.G -gt 130 -and $p.G -gt $p.R*1.1 -and $p.G -gt $p.B*1.25) { $green++ }
  }
}
$bitmap.Dispose()
$hash=[Security.Cryptography.SHA256]::Create().ComputeHash([Text.Encoding]::UTF8.GetBytes(($pixels -join ',')))
@{red=$red;green=$green;hash=[Convert]::ToBase64String($hash)} | ConvertTo-Json -Compress
"""
                env = dict(os.environ, HITTY_CAPTURE_IMAGE=str(path), HITTY_CAPTURE_SCALE=str(scale))
                return json.loads(run("powershell", "-NoProfile", "-Command", script, env=env))

            def observe(scene, predicate):
                deadline = time.monotonic() + 10
                while True:
                    value = badge(capture(scene))
                    if predicate(value):
                        records[scene] = value
                        return value
                    assert time.monotonic() < deadline, f"{scene}: sidebar did not update: {value}"

            # Close the document: sidebar refresh must work with just a quiet terminal.
            capture("close-document", click=(445, 20))
            colored = lambda value: value["red"] > 0 and value["green"] > 0
            clear = lambda value: value["red"] == 0 and value["green"] == 0
            dirty = observe("dirty", colored)
            git("add", "README.md")
            git("commit", "-m", "test: commit all changes externally")
            assert git("status", "--porcelain") == ""
            if args.phase == "before":
                value = badge(capture("committed", delay=5000))
                assert colored(value), "baseline did not reproduce stale sidebar counts"
                records["committed"] = value
            else:
                observe("committed", clear)
                (repo / "README.md").write_text("# Diff refresh fixture\n\nPartial commit.\nAdditional content.\n", encoding="utf-8")
                (repo / "notes.txt").write_text("Remaining note.\n", encoding="utf-8")
                git("add", "README.md")
                partial = observe("partial-dirty", colored)
                git("commit", "-m", "test: commit only README")
                assert git("diff", "--numstat", "HEAD") == "1\t1\tnotes.txt"
                observe("partial-committed", lambda value: colored(value) and value["hash"] != partial["hash"])
                git("add", "notes.txt")
                git("commit", "-m", "test: commit remaining changes")
                observe("clean", clear)
            records.update(fixture=str(fixture), scale=scale, phase=args.phase,
                           worktree=args.worktree, sessions=args.sessions, dirty=dirty)
            (output / (prefix + "-result.json")).write_text(
                json.dumps(records, indent=2) + "\n", encoding="utf-8", newline="\n")
            print(json.dumps(records), flush=True)
        finally:
            app.terminate()
            app.wait(timeout=15)


if __name__ == "__main__":
    main()
