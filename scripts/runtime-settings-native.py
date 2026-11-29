"""Exercise runtime Settings in a native Windows fixture with isolated data.

Requires a markdown-visual-tests build and an explicit hc shim which injects a
unique HC_SESSION after Hitty clears inherited hc session variables. The shim
must also isolate hc configuration/state. This script never restarts a core.
"""

import argparse
import ctypes
from ctypes import wintypes
import json
import os
from pathlib import Path
import subprocess
import tempfile
import time
import uuid

ROOT = Path(__file__).resolve().parents[1]
USER32 = ctypes.WinDLL("user32", use_last_error=True)
USER32.SetProcessDPIAware()
USER32.PostMessageW.argtypes = [wintypes.HWND, wintypes.UINT, wintypes.WPARAM, wintypes.LPARAM]


def wait_for(predicate, description, seconds=45):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        result = predicate()
        if result:
            return result
        time.sleep(0.1)
    raise AssertionError(f"Timed out: {description}")


def window_for(pid):
    matches = []
    callback = ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)

    @callback
    def visit(hwnd, _):
        owner = wintypes.DWORD()
        USER32.GetWindowThreadProcessId(hwnd, ctypes.byref(owner))
        rect = wintypes.RECT()
        if owner.value == pid and USER32.IsWindowVisible(hwnd) and USER32.GetClientRect(hwnd, ctypes.byref(rect)):
            matches.append(((rect.right - rect.left) * (rect.bottom - rect.top), hwnd))
        return True

    USER32.EnumWindows(visit, 0)
    return max(matches)[1] if matches else None


def key(hwnd, code):
    scan = USER32.MapVirtualKeyW(code, 0)
    USER32.PostMessageW(hwnd, 0x100, code, 1 | (scan << 16))
    USER32.PostMessageW(hwnd, 0x101, code, 1 | (scan << 16) | (3 << 30))
    time.sleep(0.25)


def text(hwnd, value):
    for character in value:
        USER32.PostMessageW(hwnd, 0x102, ord(character), 1)
    time.sleep(0.5)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--app", type=Path, required=True)
    parser.add_argument("--isolated-hc", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--scale", type=float, default=2)
    args = parser.parse_args()
    args.output.mkdir(parents=True, exist_ok=True)
    profile = Path(tempfile.mkdtemp(prefix="hitty-runtime-settings-"))
    env = {k: v for k, v in os.environ.items() if k != "HITTY" and not k.startswith("HITTY_")}
    env.update(HITTY_HC_BIN=str(args.isolated_hc.resolve()), HITTY_CONFIG_DIR=str(profile))
    for variable in ["HC_SESSION", "HC_SOCKET", "HC_TERMINAL_ID"]:
        env.pop(variable, None)
    config_path = profile / "config.json"
    config_path.write_text(json.dumps({"pane_engine": "native", "gui_language": "en",
                                      "shell": {"program": "powershell.exe", "args": ["-NoLogo"]},
                                      "check_for_updates": False, "install_cli_on_path": False}), encoding="utf-8")
    options = profile / "options.json"
    done_image = profile / "fixture.png"
    options.write_text(json.dumps({"output": str(done_image), "settings": True,
                                   "settings_section": "terminal", "language": "en",
                                   "height": 820, "hold_seconds": 180}), encoding="utf-8")
    records = []

    def hc(*argv):
        result = subprocess.run([str(args.isolated_hc.resolve()), *argv], capture_output=True,
                                text=True, encoding="utf-8", errors="replace", check=True,
                                timeout=30, creationflags=subprocess.CREATE_NO_WINDOW)
        return json.loads(result.stdout)

    terminal = hc("run", "--bg", "--json", "--name", f"runtime-settings-{uuid.uuid4().hex[:8]}",
                  "--no-parent", "--no-notify", "--", "powershell.exe", "-NoLogo", "-NoProfile", "-NoExit",
                  "-Command", "Write-Output HITTY_RUNTIME_SETTINGS_SENTINEL")["address"]
    before = hc("get", terminal)

    def start():
        done_image.with_suffix(".done").unlink(missing_ok=True)
        log = profile / f"ui-{len(records)}.log"
        with log.open("wb") as stream:
            process = subprocess.Popen([str(args.app.resolve()), "--config-dir", str(profile),
                                        "--agent-pane-visual", str(options)], env=env, stdout=stream,
                                       stderr=stream, creationflags=subprocess.CREATE_NO_WINDOW)
        wait_for(lambda: "NATIVE_AGENT_PANES_READY" in log.read_text(encoding="utf-8", errors="replace"), "native Settings")
        return process, wait_for(lambda: window_for(process.pid), "Settings window")

    def stop(process):
        done_image.with_suffix(".done").write_text("captured", encoding="utf-8")
        try:
            process.wait(timeout=15)
        except subprocess.TimeoutExpired:
            process.terminate()
            process.wait(timeout=15)

    def capture(process, name, click=None):
        point = click or (1140, 70)
        command = ["powershell.exe", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File",
                   str(ROOT / "scripts/capture-native-window.ps1"), "-ProcId", str(process.pid),
                   "-Out", str(args.output / f"{name}.png"), "-MoveTo",
                   f"{int(point[0] * args.scale)},{int(point[1] * args.scale)}", "-SettleMs", "800"]
        if click:
            command.append("-Click")
        result = subprocess.run(command, capture_output=True, text=True, check=True, timeout=30)
        records.append({"scene": name, "capture": result.stdout.strip()})

    def selection():
        return json.loads(config_path.read_text(encoding="utf-8")).get("pane_engine")

    process = None
    try:
        process, hwnd = start()
        capture(process, "native-available")
        capture(process, "native-enabled", click=(960, 142))
        wait_for(lambda: selection() == "herdr-core", "persisted herdr-core selection")
        capture(process, "native-selected")
        stop(process)
        process, hwnd = start()
        capture(process, "native-persisted")
        # The search input is the first tab stop. The action button follows it.
        capture(process, "native-search-focus", click=(100, 87))
        key(hwnd, 0x09)
        capture(process, "native-keyboard-focus")
        key(hwnd, 0x0D)
        wait_for(lambda: selection() == "native", "keyboard selection of built-in", seconds=5)
        capture(process, "native-builtin")
        capture(process, "native-search-input", click=(100, 87))
        text(hwnd, "hc")
        capture(process, "native-search-hc")
        stop(process)
        env["HITTY_HC_BIN"] = str(profile / "missing-hc.exe")
        process, hwnd = start()
        capture(process, "native-missing")
        stop(process)
        fake = profile / "runtime-peer.exe"
        subprocess.run(["rustc", str(ROOT / "crates/hitty-core/tests/fixtures/runtime_hc.rs"),
                        "-o", str(fake)], check=True, timeout=60)
        fake.with_suffix(".version").write_text("0.1.14", encoding="utf-8")
        env["HITTY_HC_BIN"] = str(fake)
        process, hwnd = start()
        capture(process, "native-incompatible")
        stop(process)
        fake.with_suffix(".version").write_text("0.1.21", encoding="utf-8")
        fake.with_suffix(".hello").write_text(json.dumps({"jsonrpc": "2.0", "id": 0, "result": {
            "version": "0.1.15", "generation": 1, "framed": True,
            "methods": ["terminal.run", "terminal.attach", "terminal.get", "terminal.list", "terminal.kill",
                        "terminal.rm", "terminal.send", "terminal.wait", "events.subscribe"]}}), encoding="utf-8")
        process, hwnd = start()
        capture(process, "native-live-incompatible", click=(960, 142))
        assert selection() == "native"
        stop(process)
        env["HITTY_HC_BIN"] = str(args.isolated_hc.resolve())
        env["HITTY_PANE_ENGINE"] = "native"
        process, hwnd = start()
        capture(process, "native-override")
        after = hc("get", terminal)
        assert after["state"] == "live", after
        assert after["pid"] == before["pid"], (before, after)
        saved = json.loads(config_path.read_text(encoding="utf-8"))
        assert saved["shell"] == {"program": "powershell.exe", "args": ["-NoLogo"]}, saved["shell"]
        metadata = {"profile": str(profile), "app": str(args.app.resolve()),
                    "isolated_hc": str(args.isolated_hc.resolve()), "scale": args.scale,
                    "logical_viewport": [1200, 820], "terminal_before": before,
                    "terminal_after": after, "persisted_engine": selection(),
                    "preserved_shell": saved["shell"], "records": records}
        (args.output / "native-acceptance.json").write_text(json.dumps(metadata, indent=2) + "\n", encoding="utf-8")
        print(json.dumps(metadata, indent=2))
    finally:
        if process and process.poll() is None:
            stop(process)
        hc("kill", terminal)
        hc("rm", terminal)


if __name__ == "__main__":
    main()
