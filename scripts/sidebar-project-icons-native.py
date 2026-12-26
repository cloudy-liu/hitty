"""Capture real project groups in isolated Windows Hitty workspaces at 175% DPI.

Run once with --stage before and once with --stage after, each time passing
--bin-dir with the respective locked build of hitty.exe and hitty-app.exe.
"""

import argparse
import json
import os
from pathlib import Path
import runpy
import shutil
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]
wait_for = runpy.run_path(str(ROOT / "scripts/bootstrap-native-smoke.py"))["wait_for"]

SCENES = (
    "en-light", "en-dark-hover", "zh-CN-light-collapsed", "zh-CN-dark",
    "en-light-narrow", "en-dark-folder", "zh-CN-light-hidden",
)


def scene(args, profile, name):
    output = args.output_root / args.stage
    output.mkdir(parents=True, exist_ok=True)
    zh = name.startswith("zh-CN-")
    language = "zh-CN" if zh else "en"
    light = "-light" in name
    projects = {
        "hitty": ["Windows 灵动岛与通知交互" if zh else "Windows Dynamic Island alerts",
                  "Review PR Progress", "侧边栏图标与折叠优化" if zh else "Refine sidebar icons and folding"],
        "notion-kit": ["Review Current Code Changes", "同步 Notion 数据库" if zh else "Sync Notion databases"],
        "web-studio": ["更新组件文档" if zh else "Update component docs", "首页布局调整" if zh else "Adjust homepage layout"],
        "微信读书": ["导出读书笔记" if zh else "Export reading notes"],
        "playground": ["试验" if zh else "Experiments"],
    }
    # Git branch labels keep the random profile path out of expanded rows.
    collapsed = ("web-studio", "微信读书", "playground")
    for project in collapsed:
        (profile / project).mkdir()
    for project in ("hitty", "notion-kit"):
        subprocess.run(["git", "init", "-q", "-b", "main", str(profile / project)],
                       check=True, creationflags=subprocess.CREATE_NO_WINDOW)
    folder = profile / "hitty"
    (folder / "assets").mkdir()
    shutil.copyfile(ROOT / "assets/logo.svg", folder / "assets/logo.svg")
    config = {
        "theme_preset": "one_light" if light else "one_dark_pro",
        "theme_follow_system": False, "gui_language": language, "cursor_blink": False,
        "sidebar_grouping": "repo-or-directory", "tab_bar_position": "left",
        "sidebar_width": 240 if name.endswith("-narrow") else 390,
        "sidebar_pinned_groups": [str(folder)],
        "sidebar_collapsed_groups": [str(profile / project) for project in collapsed],
        "check_for_updates": False, "auto_download_updates": False,
        "install_cli_on_path": False, "show_tray_icon": False,
        "shell": {"program": os.environ["ComSpec"], "args": ["/d", "/k", "prompt hitty$G$S"]},
    }
    # Give both builds the same old config so the new build exercises migration.
    if name.endswith(("-folder", "-hidden")):
        config["sidebar_group_folders"] = name.endswith("-folder")
        config["sidebar_group_arrows"] = False
    (profile / "config.json").write_text(json.dumps(config), encoding="utf-8")
    (profile / "window.json").write_text(
        '{"x":80,"y":80,"width":1100,"height":700}', encoding="utf-8")
    env = {k: v for k, v in os.environ.items() if k != "HITTY" and not k.startswith("HITTY_")}
    env.update(HITTY_CONFIG_DIR=str(profile), HITTY_DATA_DIR=str(profile / "data"))

    def cli(*command, check=True):
        return subprocess.run([args.bin_dir / "hitty.exe", *command], env=env, check=check,
                              capture_output=True, text=True, encoding="utf-8", timeout=30,
                              creationflags=subprocess.CREATE_NO_WINDOW)

    def panes():
        result = cli("pane", "ls", "--json", check=False)
        return json.loads(result.stdout)["panes"] if result.returncode == 0 else None

    def capture(point, suffix="", click=False):
        # Intermediate clicks stay in the disposable profile.
        destination = (profile if click else output) / f"{name}{suffix}.png"
        command = ["powershell.exe", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File",
                   str(ROOT / "scripts/capture-native-window.ps1"),
                   "-ProcId", str(process.pid), "-Out", str(destination),
                   "-MoveTo", ",".join(str(round(v * 1.75)) for v in point), "-SettleMs", "900"]
        if click:
            command.append("-Click")
        result = subprocess.run(command, check=True, capture_output=True, text=True, timeout=30)
        print(name + suffix, result.stdout.strip(), flush=True)
        if "client=1925x1225" not in result.stdout:
            raise RuntimeError("Expected a 1100 × 700 client at 175% display scaling")

    with (profile / "app.log").open("wb") as log:
        process = subprocess.Popen([args.bin_dir / "hitty-app.exe", "--config-dir", profile],
                                   env=env, cwd=folder, stdout=log, stderr=log,
                                   creationflags=subprocess.CREATE_NO_WINDOW)
        try:
            pane = wait_for(panes, "isolated terminal")[0]
            workspace = str(pane["workspace"])
            cli("ws", "rename", workspace, "Hitty")
            first = json.loads(cli("tab", "ls", workspace, "--json").stdout)["tabs"][0]
            cli("tab", "rename", first["id"], projects["hitty"].pop(0))
            for project, titles in projects.items():
                for title in titles:
                    created = cli("tab", "new", workspace, "--cwd", str(profile / project), "--json")
                    cli("tab", "rename", json.loads(created.stdout)["tab"], title)
            address = "%" + str(pane["pane"])
            cli("send", address, "cls", "--enter")
            wait_for(lambda: "hitty>" in cli("capture", address, "--plain").stdout, "clean prompt")
            capture((120, 166), "-selected", click=True)
            if name.endswith("-collapsed"):
                capture((80, 129), "-fold", click=True)
            capture(point=(80, 129) if name.endswith("-hover") else (700, 420))
        finally:
            if process.poll() is None:
                process.terminate()
                process.wait(timeout=15)
            cli("server", "stop", check=False)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--stage", choices=("before", "after"), required=True)
    parser.add_argument("--bin-dir", type=Path, required=True)
    parser.add_argument("--output-root", type=Path, default=ROOT / "docs/testing/images/sidebar-project-icons")
    parser.add_argument("--scene", choices=SCENES, action="append", help="Repeat to capture a subset")
    args = parser.parse_args()
    args.bin_dir = args.bin_dir.resolve(strict=True)
    for name in args.scene or SCENES:
        with tempfile.TemporaryDirectory(prefix="hitty-icons-") as temp:
            scene(args, Path(temp), name)


if __name__ == "__main__":
    main()
