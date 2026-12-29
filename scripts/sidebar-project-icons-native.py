"""Capture real project groups in isolated Windows Hitty workspaces at 175% DPI.

Run once with --stage before and once with --stage after, each time passing
--bin-dir with the respective locked build of hitty.exe and hitty-app.exe.
Pass --codex-bin pointing to the real Codex CLI (tested with 0.180.0) to
include en-light-codex. Its read-only session waits on a loopback request.
No model response, tool invocation or simulated Hitty agent event is needed.
"""

import argparse
import http.server
import json
import os
from pathlib import Path
import runpy
import shutil
import subprocess
import tempfile
import threading
import time

ROOT = Path(__file__).resolve().parents[1]
wait_for = runpy.run_path(str(ROOT / "scripts/bootstrap-native-smoke.py"))["wait_for"]

SCENES = (
    "en-light", "en-dark-hover", "zh-CN-light-collapsed", "zh-CN-dark",
    "en-light-narrow", "en-dark-folder", "zh-CN-light-hidden",
)
UPGRADE_SCENES = ("en-dark-v058", "en-dark-manual")
CODEX_SCENE = "en-light-codex"
PROMPT = "Review the Git changes"


class LocalReview(http.server.BaseHTTPRequestHandler):
    """Keep a genuine Codex turn in flight without sending it to a cloud model."""

    def log_message(self, *args):
        pass

    def do_POST(self):
        payload = self.rfile.read(int(self.headers["Content-Length"]))
        if self.path == "/v1/responses" and PROMPT.encode() in payload:
            self.server.pending.set()
        self.server.release.wait(90)


def scene(args, profile, name, provider=None):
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
    if provider:
        projects["hitty"][0] = PROMPT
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
    if name in UPGRADE_SCENES:
        config["sidebar_project_icons"] = "folder"
        config["sidebar_group_arrows"] = False
        if name == "en-dark-manual":
            config["sidebar_project_icon_mode"] = "folder"
    if provider:
        home = profile / ".codex"
        home.mkdir()
        temp = profile / "temp"
        temp.mkdir()
        (home / "config.toml").write_text(
            'model = "local-review"\nmodel_provider = "local"\ncheck_for_update_on_startup = false\nshow_tooltips = false\n'
            'cli_auth_credentials_store = "file"\n[tui]\nstatus_line = ["model-name", "git-branch"]\n[analytics]\nenabled = false\n'
            '[model_providers.local]\nname = "Local"\n'
            f'base_url = "http://127.0.0.1:{provider.server_port}/v1"\nwire_api = "responses"\n'
            f'[projects.{json.dumps(str(folder))}]\ntrust_level = "trusted"\n', encoding="utf-8")
        config["env"] = dict(TEMP=str(temp), TMP=str(temp), CODEX_HOME=str(home),
                             LOCAL_CODEX=str(args.codex_bin.resolve(strict=True)))
    (profile / "config.json").write_text(json.dumps(config), encoding="utf-8")
    (profile / "window.json").write_text(
        '{"x":80,"y":80,"width":1100,"height":700}', encoding="utf-8")
    env = {k: v for k, v in os.environ.items() if k != "HITTY" and not k.startswith("HITTY_")}
    env.update(HITTY_CONFIG_DIR=str(profile), HITTY_DATA_DIR=str(profile / "data"))

    if provider:
        env = {k: v for k, v in env.items() if not k.startswith(("CODEX", "OPENAI", "ANTHROPIC", "CLAUDE", "HC_"))}
        env.update(config["env"])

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
                   "-MoveTo", ",".join(str(round(v * args.scale)) for v in point), "-SettleMs", "900"]
        if click:
            command.append("-Click")
        result = subprocess.run(command, check=True, capture_output=True, text=True, timeout=30)
        print(name + suffix, result.stdout.strip(), flush=True)
        if f"client={round(1100 * args.scale)}x{round(700 * args.scale)} " not in result.stdout:
            raise RuntimeError(f"Expected a 1100 × 700 client at {args.scale:.0%} display scaling")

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
            if provider:
                cli("send", address, '"%LOCAL_CODEX%" --no-daemon -a never --sandbox read-only', "--enter")
                def screen():
                    return cli("capture", address, "--plain", "--scrollback").stdout

                wait_for(lambda: "Ask Codex" in screen(), "Codex composer")
                cli("send", address, PROMPT)
                wait_for(lambda: PROMPT in screen(), "review prompt")
                cli("send", address, "--enter")
                wait_for(provider.pending.is_set, "local Codex request")
                wait_for(lambda: any(a["agent"] == "Codex" and a["pane_id"] == pane["pane"]
                                     for a in json.loads(cli("agents", "--json").stdout)["agents"]),
                         "Hitty detects Codex")
                wait_for(lambda: "Working (" in screen(), "Codex working indicator")
                # Let the sidebar sample the changing timer before PrintWindow.
                time.sleep(3)
                if str(Path.home()).lower() in screen().lower():
                    raise RuntimeError("Refusing to capture a visible user path")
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
    parser.add_argument("--scene", choices=(*SCENES, *UPGRADE_SCENES, CODEX_SCENE), action="append", help="Repeat to capture a subset")
    parser.add_argument("--scale", type=float, default=1.75, help="Display scale, e.g. 2 for 200%")
    parser.add_argument("--codex-bin", type=Path)
    args = parser.parse_args()
    args.bin_dir = args.bin_dir.resolve(strict=True)
    if CODEX_SCENE in (args.scene or []) and not args.codex_bin:
        parser.error("en-light-codex requires --codex-bin")
    scenes = (*SCENES, CODEX_SCENE) if args.codex_bin else SCENES
    for name in args.scene or scenes:
        with tempfile.TemporaryDirectory(prefix="hitty-icons-") as temp:
            if name != CODEX_SCENE:
                scene(args, Path(temp), name)
                continue
            with http.server.ThreadingHTTPServer(("127.0.0.1", 0), LocalReview) as provider:
                provider.pending = threading.Event()
                provider.release = threading.Event()
                threading.Thread(target=provider.serve_forever, daemon=True).start()
                try:
                    scene(args, Path(temp), name, provider)
                finally:
                    provider.release.set()
                    provider.shutdown()


if __name__ == "__main__":
    main()
