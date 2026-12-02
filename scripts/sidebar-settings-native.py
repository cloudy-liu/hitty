"""Capture Settings placement with isolated Windows data and PrintWindow."""

import argparse
import json
import os
from pathlib import Path
import runpy
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]
wait_for = runpy.run_path(str(ROOT / "scripts/bootstrap-native-smoke.py"))["wait_for"]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--stage", choices=("before", "after"), required=True)
    parser.add_argument("--bin-dir", type=Path, required=True)
    parser.add_argument("--scale", type=float, default=2.)
    parser.add_argument("--many-tabs", action="store_true", help="capture a scrolling 32-session sidebar")
    args = parser.parse_args()
    output = ROOT / "docs/testing/images/sidebar-settings" / args.stage
    output.mkdir(parents=True, exist_ok=True)
    binary = (args.bin_dir / "hitty-app.exe").resolve(strict=True)
    executable = (args.bin_dir / "hitty.exe").resolve(strict=True)
    folder = Path(tempfile.gettempdir()) / "hitty-settings-fixture" / "hitty"
    folder.mkdir(parents=True, exist_ok=True)

    scenes = [("many-tabs", "one_light", "left")] if args.many_tabs else [
        ("sidebar-light", "one_light", "left"),
        ("sidebar-dark", "one_dark_pro", "left"),
        ("collapsed", "one_light", "left"),
        ("top-tabs", "one_light", "top"),
    ]
    for scene, theme, position in scenes:
        profile = Path(tempfile.mkdtemp(prefix="hitty-settings-"))
        config = {
            "theme_preset": theme, "theme_follow_system": False, "gui_language": "en",
            "font_size": 15, "ui_font_size": 16, "cursor_blink": False,
            "sidebar_grouping": "repo-or-directory", "tab_bar_position": position,
            "check_for_updates": False, "auto_download_updates": False,
            "install_cli_on_path": False, "show_tray_icon": False,
            "shell": {"program": os.environ["ComSpec"], "args": []},
        }
        (profile / "config.json").write_text(json.dumps(config), encoding="utf-8")
        (profile / "window.json").write_text(
            '{"x":80,"y":80,"width":1100,"height":700}', encoding="utf-8")
        env = {k: v for k, v in os.environ.items() if k != "HITTY" and not k.startswith("HITTY_")}
        env.update(HITTY_CONFIG_DIR=str(profile), HITTY_DATA_DIR=str(profile / "data"))

        def cli(*command, check=True):
            return subprocess.run([str(executable), *command], env=env, check=check,
                                  capture_output=True, text=True, encoding="utf-8",
                                  errors="replace", timeout=30,
                                  creationflags=subprocess.CREATE_NO_WINDOW)

        def panes():
            result = cli("pane", "ls", "--json", check=False)
            return json.loads(result.stdout)["panes"] if result.returncode == 0 else None

        def capture(name, point=(700, 420), click=False):
            command = ["powershell.exe", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File",
                       str(ROOT / "scripts/capture-native-window.ps1"),
                       "-ProcId", str(process.pid), "-Out", str(output / f"{name}.png"),
                       "-MoveTo", ",".join(str(round(v * args.scale)) for v in point),
                       "-SettleMs", "1000"]
            if click:
                command.append("-Click")
            result = subprocess.run(command, check=True, capture_output=True, text=True, timeout=30)
            expected = f"client={round(1100 * args.scale)}x{round(700 * args.scale)}"
            assert expected in result.stdout, result.stdout
            print(f"{args.stage}/{name}: {result.stdout.strip()}", flush=True)

        with (profile / "app.log").open("wb") as log:
            process = subprocess.Popen([str(binary), "--config-dir", str(profile)], env=env,
                                       cwd=folder, stdout=log, stderr=log,
                                       creationflags=subprocess.CREATE_NO_WINDOW)
            try:
                pane = wait_for(panes, "isolated terminal")[0]
                address = "%" + str(pane["pane"])
                cli("ws", "rename", str(pane["workspace"]), "Hitty")
                cli("send", address, "cls", "--enter")
                wait_for(lambda: str(folder) + ">" in cli("capture", address, "--plain").stdout,
                         "clean terminal prompt")
                if args.many_tabs:
                    workspace = str(pane["workspace"])
                    first = json.loads(cli("tab", "ls", workspace, "--json").stdout)["tabs"][0]
                    cli("tab", "rename", first["id"], "Session 01")
                    for index in range(2, 33):
                        created = json.loads(cli("tab", "new", workspace, "--cwd", str(folder), "--json").stdout)
                        cli("tab", "rename", created["tab"], f"Session {index:02d}")
                    wait_for(lambda: len(panes()) == 32, "32 isolated sessions")
                    for name, direction in [("many-tabs-top", ["-Up"]), ("many-tabs-bottom", [])]:
                        subprocess.run([
                            "powershell.exe", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File",
                            str(ROOT / "scripts/post-mouse-wheel.ps1"), "-ProcId", str(process.pid),
                            "-X", str(round(100 * args.scale)), "-Y", str(round(380 * args.scale)),
                            "-Notches", "100", "-DelayMs", "10", *direction,
                        ], check=True, capture_output=True, timeout=30)
                        capture(name)
                    capture("many-tabs-settings", (100, 678), click=True)
                    capture("many-tabs-settings")
                    continue
                if scene == "collapsed":
                    capture("collapse-click", (201, 15), click=True)
                capture(scene)
                if args.stage == "after":
                    target = (100, 678) if scene.startswith("sidebar-") else (982, 15)
                    capture(f"{scene}-settings", target, click=True)
                    # Keep screenshots free of pointer hover over the close control.
                    capture(f"{scene}-settings")
            finally:
                if process.poll() is None:
                    process.terminate()
                    process.wait(timeout=15)
                cli("server", "stop", check=False)


if __name__ == "__main__":
    main()
