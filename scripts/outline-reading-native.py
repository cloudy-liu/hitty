"""Capture Markdown reading-position highlighting in an isolated native window.

Build with --features markdown-visual-tests. PrintWindow and posted window
messages leave the real pointer and the user's Hitty configuration alone.
"""

import argparse
import ctypes
import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile
import time


ROOT = Path(__file__).resolve().parents[1]
FLAGS = subprocess.CREATE_NO_WINDOW


def check_final_heading_highlight(path, hovered, scale):
    # Sample the empty right-hand padding in the final two Outline rows.
    script = """
Add-Type -AssemblyName System.Drawing
$rest = [Drawing.Bitmap]::FromFile($env:HITTY_OUTLINE_IMAGE)
$hover = [Drawing.Bitmap]::FromFile($env:HITTY_OUTLINE_HOVER_IMAGE)
$x = $rest.Width - [int]$env:HITTY_OUTLINE_RIGHT_INSET
$y = $rest.Height - [int]$env:HITTY_OUTLINE_BOTTOM_INSET
$previousY = $y - [int]$env:HITTY_OUTLINE_ROW_STEP
@{
    current = $rest.GetPixel($x, $y).Name
    resting = $rest.GetPixel($x, $previousY).Name
    hovered = $hover.GetPixel($x, $previousY).Name
} | ConvertTo-Json -Compress
$rest.Dispose()
$hover.Dispose()
"""
    pixels = json.loads(subprocess.check_output([
        "powershell", "-NoProfile", "-Command", script,
    ], env=dict(os.environ, HITTY_OUTLINE_IMAGE=str(path),
                HITTY_OUTLINE_HOVER_IMAGE=str(hovered),
                HITTY_OUTLINE_RIGHT_INSET=str(round(27 * scale)),
                HITTY_OUTLINE_BOTTOM_INSET=str(round(15 * scale)),
                HITTY_OUTLINE_ROW_STEP=str(round(33 * scale))), text=True,
        creationflags=FLAGS, timeout=15))
    assert pixels["current"] == pixels["hovered"] != pixels["resting"], (
        f"the final heading must share the hover background: {pixels}")
    return pixels


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--phase", choices=("before", "after"), required=True)
    parser.add_argument("--dark", action="store_true")
    parser.add_argument("--large", action="store_true")
    args = parser.parse_args()
    binary = args.binary.resolve(strict=True)
    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=True)
    fixture = Path(tempfile.mkdtemp(prefix="hitty-outline-reading-"))
    project = fixture / "project"
    project.mkdir()
    content = "# Markdown reading\n\nThe Outline tracks the section being read.\n\n"
    for section in range(1, 37):
        content += f"## Section {section:02}: Reading position\n\n"
        if section != 36:
            content += ("Read through this section. Its heading stays highlighted while "
                        "the document moves through paragraphs and code.\n\n") * (12 if args.large else 4)
            content += ("```rust\nfn reading_position() {\n"
                        "    // Keep the current section visible in the Outline.\n"
                        "    outline.follow(document.viewport());\n}\n```\n\n")
    (project / "README.md").write_text(content, encoding="utf-8", newline="\n")
    assert (len(content.encode()) >= 32 * 1024) == args.large
    options = dict(root=str(project), files=["README.md"],
                   output=str(fixture / "ready.json"), preview=True,
                   width=1380, height=760, dark=args.dark, right_panel=True,
                   panel_mode="outline", panel_width=310, sidebar_width=210,
                   hover_at=[1, 1], hold_seconds=600)
    (fixture / "options.json").write_text(json.dumps(options), encoding="utf-8")
    prefix = f"{args.phase}-{'dark' if args.dark else 'light'}-{'large' if args.large else 'small'}"
    user = ctypes.windll.user32
    user.SetProcessDPIAware()
    user.PostMessageW.argtypes = (ctypes.c_void_p, ctypes.c_uint,
                                 ctypes.c_size_t, ctypes.c_ssize_t)
    user.ClientToScreen.argtypes = (ctypes.c_void_p, ctypes.c_void_p)
    captures = {}
    with (fixture / "app.log").open("wb") as log:
        app = subprocess.Popen([str(binary), "--config-dir", str(fixture / "config"),
                                "--document-visual", str(fixture / "options.json")],
                               stdout=log, stderr=log, creationflags=FLAGS)
        try:
            deadline = time.monotonic() + 45
            while not (fixture / "ready.json").is_file():
                assert app.poll() is None, (fixture / "app.log").read_text(errors="replace")
                assert time.monotonic() < deadline, "native document fixture did not settle"
                time.sleep(0.1)
            evidence = json.loads((fixture / "ready.json").read_text())
            scale = evidence["scale_factor"]
            windows = []

            @ctypes.WINFUNCTYPE(ctypes.c_bool, ctypes.c_void_p, ctypes.c_void_p)
            def find_window(hwnd, _):
                owner = ctypes.c_ulong()
                user.GetWindowThreadProcessId(hwnd, ctypes.byref(owner))
                title = ctypes.create_unicode_buffer(256)
                user.GetWindowTextW(hwnd, title, 256)
                if owner.value == app.pid and "acceptance" in title.value:
                    windows.append(hwnd)
                    user.ShowWindow(hwnd, 4)
                return True

            user.EnumWindows(find_window, 0)
            assert len(windows) == 1, windows
            hwnd = windows[0]

            def capture(scene, click=None, *, hover=None):
                point = click or hover
                path = (fixture if point else output) / f"{prefix}-{scene}.png"
                move = f"{int(point[0] * scale)},{int(point[1] * scale)}" if point else "1,1"
                result = subprocess.run([
                    "powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File",
                    str(ROOT / "scripts/capture-native-window.ps1"), "-ProcId", str(app.pid),
                    "-Out", str(path), "-MoveTo", move, "-SettleMs", "700",
                    *(["-Click"] if click else []),
                ], check=True, capture_output=True, text=True, creationflags=FLAGS, timeout=25)
                if point is None:
                    captures[scene] = dict(image=path.name,
                                          sha256=hashlib.sha256(path.read_bytes()).hexdigest(),
                                          capture=result.stdout.strip())
                return path

            def wheel(delta, x=700, y=280):
                # WM_MOUSEWHEEL takes a screen position, unlike posted pointer moves.
                point = (ctypes.c_long * 2)(int(x * scale), int(y * scale))
                user.ClientToScreen(hwnd, ctypes.byref(point))
                position = (point[1] << 16) | (point[0] & 0xffff)
                user.PostMessageW(hwnd, 0x20A, (delta & 0xffff) << 16, position)
                time.sleep(0.3)

            capture("top")
            # The Outline title, file label and rows have a fixed fixture viewport.
            capture("navigate", click=(1200, 275))
            capture("clicked-section")
            wheel(-240)
            capture("reading")
            # Posted keyboard events depend on native activation. The document
            # scrollbar reaches the same edges without taking desktop focus.
            capture("scroll-to-end", click=(1061, 758))
            end = capture("end")
            if args.phase == "after" and args.dark and args.large:
                hovered = capture("previous-heading-hovered", hover=(options["width"] - 27, options["height"] - 48))
                evidence["final_heading_backgrounds"] = check_final_heading_highlight(
                    end, hovered, scale)
            # The hover comparison can outlast the scrollbar fade. Wake it
            # before clicking the track on both builds, without taking focus.
            wheel(120)
            capture("scroll-to-home", click=(1061, 66))
            capture("home")
            evidence.update(phase=args.phase, large=args.large, fixture=str(fixture),
                            source_sha256=hashlib.sha256(content.encode()).hexdigest(),
                            binary_sha256=hashlib.sha256(binary.read_bytes()).hexdigest(),
                            captures=captures)
            (output / f"{prefix}.json").write_text(
                json.dumps(evidence, indent=2) + "\n", encoding="utf-8", newline="\n")
            print(json.dumps(evidence), flush=True)
        finally:
            app.terminate()
            app.wait(timeout=15)


if __name__ == "__main__":
    main()
