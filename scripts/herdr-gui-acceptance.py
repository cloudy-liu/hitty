"""Native keyboard/paste parity and online Settings installation on Windows.

Build with --locked --features markdown-visual-tests. Supply immutable app/CLI
binaries and the current prepared Cmder wrapper. Every run owns its Hitty
profile, Cmder history, hc config/state, and a unique Windows named pipe.
"""
import argparse
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import shutil
import signal
import subprocess
import uuid

ROOT = Path(__file__).resolve().parents[1]
spec = importlib.util.spec_from_file_location("settings_native", ROOT / "scripts/runtime-settings-native.py")
native = importlib.util.module_from_spec(spec)
spec.loader.exec_module(native)


def write_json(path, value):
    path.write_bytes((json.dumps(value, ensure_ascii=False, indent=2) + "\n").encode("utf-8"))


def build_record(app):
    receipt = app.parent / "hashes.json"
    result = json.loads(receipt.read_text(encoding="utf-8-sig")) if receipt.exists() else {}
    result["app"] = str(app)
    result["app_sha256"] = hashlib.sha256(app.read_bytes()).hexdigest()
    return result


def clean_environment():
    env = {key: value for key, value in os.environ.items()
           if not key.upper().startswith(("HITTY", "HC_", "CMDER_", "CLINK_", "LIB_", "PRINT_"))
           and key.upper() not in ("ALIASES", "USER_ALIASES", "FAST_INIT", "DEBUG_OUTPUT",
                                   "VERBOSE_OUTPUT", "GIT_INSTALL_ROOT")}
    env["PATH"] = ";".join(part for part in env["PATH"].split(";")
                             if "hitty-agent-bin" not in part.lower())
    return env


def isolated_environment(root, hc):
    profile = root / "profile"
    config = root / "core-config"
    state = root / "core-state"
    for directory in (profile, config / "herdr-core", state):
        directory.mkdir(parents=True)
    # v0.1.21 Paths::from_env reads this config even when Hitty removes HC_*.
    # TOML literal strings retain the Windows pipe backslashes verbatim.
    pipe = rf"\\.\pipe\hitty-gui-{uuid.uuid4().hex}.sock"
    (config / "herdr-core/config.toml").write_text(f"socket = '{pipe}'\n", encoding="utf-8")
    env = clean_environment() | {"HITTY_CONFIG_DIR": str(profile),
                                "HITTY_DATA_DIR": str(profile / "data"),
                                "HITTY_HC_BIN": str(hc),
                                "XDG_CONFIG_HOME": str(config), "XDG_STATE_HOME": str(state)}
    assert not any(key.upper().startswith("HC_") for key in env)
    write_json(root / "isolation.json", {"pipe": pipe, "config": str(config), "state": str(state),
                                         "profile": str(profile), "source_tag": "v0.1.21",
                                         "source_commit": "1b0393f80c35b1dae34f37934d33d0144a8fc8d7"})
    return profile, env


def run_json(executable, argv, env, timeout=30):
    run = subprocess.run([str(executable), *argv], env=env, capture_output=True,
                         text=True, encoding="utf-8", errors="replace", timeout=timeout,
                         creationflags=subprocess.CREATE_NO_WINDOW)
    if run.returncode:
        raise AssertionError(f"{argv}: exit {run.returncode}: {run.stderr}")
    return json.loads(run.stdout)


def capture(process, output, name, scale, click=None):
    point = click or (600, 15)
    command = ["powershell.exe", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File",
               str(ROOT / "scripts/capture-native-window.ps1"), "-ProcId", str(process.pid),
               "-Out", str(output / f"{name}.png"), "-MoveTo",
               f"{int(point[0] * scale)},{int(point[1] * scale)}", "-SettleMs", "400"]
    if click:
        command.append("-Click")
    run = subprocess.run(command, capture_output=True, text=True, check=True, timeout=30)
    return {"scene": name, "capture": run.stdout.strip()}


def prepare_cmder(source, destination):
    shutil.copytree(source, destination,
                    ignore=shutil.ignore_patterns("*history*", "*.log", "cache", "prepare-*"))
    wrapper = destination / "config/hitty-startup"
    settings = json.loads((wrapper / "settings.json").read_text(encoding="utf-8"))
    hashes = {name: hashlib.sha256((destination / "vendor" / name).read_bytes()).hexdigest()
              for name in settings["sources"]}
    assert hashes == settings["sources"], "Cmder vendor source changed"
    settings["cmder"] = str(destination)
    write_json(wrapper / "settings.json", settings)
    launcher = wrapper / "hitty-init.cmd"
    old = str(source / "vendor/init.bat").encode()
    data = launcher.read_bytes()
    assert data.count(old) == 1, "prepared wrapper must reference its own stock fallback"
    launcher.write_bytes(data.replace(old, str(destination / "vendor/init.bat").encode()))
    (wrapper / "cache").mkdir()
    return launcher, hashes


class Driver:
    def __init__(self, app, cli, root, output, env, fallback=False):
        self.app, self.cli, self.root, self.output, self.env = app, cli, root, output, env
        self.control = root / "control"
        self.control.mkdir()
        self.sequence = 0
        self.records = []
        self.process = None
        self.state = None
        self.fallback = fallback

    def start(self, cwd):
        options = self.root / "options.json"
        write_json(options, {"cwd": str(cwd), "output": str(self.root / "result.json"),
                             "samples": 1, "gui_control": str(self.control), "hold_seconds": 1200})
        log = self.root / "native.log"
        with log.open("wb") as stream:
            self.process = subprocess.Popen([str(self.app), "--config-dir", self.env["HITTY_CONFIG_DIR"],
                                             "--terminal-startup", str(options)], env=self.env,
                                            stdout=stream, stderr=stream,
                                            creationflags=subprocess.CREATE_NO_WINDOW)
        native.wait_for(lambda: (self.control / "ready").exists(), "GUI prompt ready", seconds=60)
        self.hwnd = native.wait_for(lambda: native.window_for(self.process.pid), "native window")
        self.request("snapshot")

    def request(self, event, value=None):
        request = {"event": event}
        if value is not None:
            request["value"] = value
        path = self.control / f"{self.sequence}.request.json"
        temporary = path.with_suffix(".tmp")
        write_json(temporary, request)
        temporary.rename(path)
        response = self.control / f"{self.sequence}.response.json"
        native.wait_for(response.exists, f"GUI event {self.sequence}: {event}", seconds=15)
        self.state = json.loads(response.read_text(encoding="utf-8"))
        self.sequence += 1
        return self.state

    def pane(self):
        return next(pane for pane in self.state["panes"] if pane["pane_id"] == self.state["focused"])

    def wait(self, predicate, description, seconds=15):
        return native.wait_for(lambda: (self.request("snapshot"), predicate())[1], description, seconds)

    def command(self, value, expected):
        before = self.pane()["prompt_seq"]
        self.request("text", value)
        self.request("key", "enter")
        self.wait(lambda: self.pane()["at_prompt"] and self.pane()["prompt_seq"] > before
                  and expected in [line.strip() for line in self.pane()["screen"].splitlines()], value)

    def checkpoint(self, name, connection="connected"):
        self.request("snapshot")
        record = capture(self.process, self.output, name, self.state["display_scale"])
        record["gui"] = self.state
        record["diagnostics"] = run_json(self.cli, ["pane", "ls", "--all", "--json"], self.env)
        expected = json.loads((Path(self.env["HITTY_CONFIG_DIR"]) / "config.json").read_text())["pane_engine"]
        if self.fallback:
            expected = "native"
        for pane in record["diagnostics"]["panes"]:
            assert pane["runtime"]["engine"] == expected, pane
            if self.fallback:
                assert pane["runtime"].get("fallback_reason"), pane
            if expected == "herdr-core":
                assert pane["runtime"].get("terminal") and pane["runtime"].get("owner"), pane
                assert pane["runtime"].get("connection") == connection, pane
        self.records.append(record)
        write_json(self.output / "native-events.json", self.records)
        return record

    def close(self):
        if self.process and self.process.poll() is None:
            try:
                self.request("quit")
                self.process.wait(timeout=15)
            except Exception:
                self.process.terminate()
                self.process.wait(timeout=15)
        # These commands can address only the uniquely owned Hitty profile.
        try:
            rows = run_json(self.cli, ["pane", "ls", "--all", "--json"], self.env)
            for pane in rows.get("panes", []):
                pane_id = pane.get("pane")
                if pane_id is not None:
                    run_json(self.cli, ["pane", "close", f"%{pane_id}", "--json"], self.env)
        finally:
            subprocess.run([str(self.app), "--config-dir", self.env["HITTY_CONFIG_DIR"], "--stop-daemon"],
                           env=self.env, capture_output=True, timeout=30,
                           creationflags=subprocess.CREATE_NO_WINDOW)
            if (Path(self.env["XDG_STATE_HOME"]) / "herdr-core/default").exists():
                run_json(self.env["HITTY_HC_BIN"], ["server", "stop", "--json"], self.env)


def create_connect_gate(root, hc):
    gate = root / "connect-gate"
    gate.mkdir()
    (gate / "owned-fixture").touch()
    (gate / "hc.path").write_text(str(hc.resolve()), encoding="utf-8")
    executable = gate / "herdr-connect-gate.exe"
    subprocess.run(["rustc", "--edition", "2024", str(ROOT / "scripts/herdr-connect-gate.rs"),
                    "-o", str(executable)], check=True, capture_output=True, timeout=60)
    return executable


def process_record(pid):
    command = (f"Get-CimInstance Win32_Process -Filter 'ProcessId = {int(pid)}' | "
               "Select-Object ProcessId,ParentProcessId,ExecutablePath,CommandLine | ConvertTo-Json -Compress")
    run = subprocess.run(["powershell.exe", "-NoProfile", "-Command", command], check=True,
                         capture_output=True, text=True, encoding="utf-8", timeout=15,
                         creationflags=subprocess.CREATE_NO_WINDOW)
    return json.loads(run.stdout)


def disconnected_input(driver, hc):
    gate = Path(driver.env["HITTY_HC_BIN"]).parent
    marker = gate / "paused"
    driver.command("echo GUI_BEFORE_DISCONNECT", "GUI_BEFORE_DISCONNECT")
    before = driver.checkpoint("02-before-disconnect")
    original = before["diagnostics"]["panes"][0]
    core_before = run_json(hc, ["server", "status", "--json"], driver.env)
    terminal_before = run_json(hc, ["get", original["runtime"]["terminal"], "--json"], driver.env)
    connection = json.loads((gate / "connection.json").read_text())
    gate_process = process_record(connection["gate_pid"])
    transport = process_record(connection["connect_pid"])
    daemon = process_record(gate_process["ParentProcessId"])
    assert Path(gate_process["ExecutablePath"]).resolve() == Path(driver.env["HITTY_HC_BIN"]).resolve()
    assert Path(transport["ExecutablePath"]).resolve() == hc.resolve()
    assert transport["ParentProcessId"] == gate_process["ProcessId"]
    assert "connect" in transport["CommandLine"]
    assert Path(daemon["ExecutablePath"]).resolve() == driver.app.resolve()
    assert "--daemon" in daemon["CommandLine"]
    assert daemon["ParentProcessId"] == driver.process.pid
    marker.touch()
    try:
        # Only the verified connect child is terminated, never the core server.
        os.kill(connection["connect_pid"], signal.SIGTERM)
        def runtime():
            return run_json(driver.cli, ["pane", "ls", "--all", "--json"], driver.env)["panes"][0]
        native.wait_for(lambda: runtime()["runtime"]["connection"] == "reconnecting",
                        "real transport disconnect")
        driver.request("text", "echo GUI_INPUT_MUST_NOT_REPLAY>input-must-not-exist.txt")
        driver.request("key", "enter")
        driver.wait(lambda: "input delivery failed" in " ".join(driver.pane()["screen"].split())
                    and "input was not retried" in " ".join(driver.pane()["screen"].split()),
                    "visible GUI input error", seconds=30)
        driver.checkpoint("03-input-error", connection="reconnecting")
        core_during = run_json(hc, ["server", "status", "--json"], driver.env)
    finally:
        marker.unlink(missing_ok=True)
    native.wait_for(lambda: runtime()["runtime"]["connection"] == "connected", "real transport recovery")
    driver.command("echo GUI_AFTER_RECONNECT", "GUI_AFTER_RECONNECT")
    after = driver.checkpoint("04-reconnected")
    restored = after["diagnostics"]["panes"][0]
    terminal_after = run_json(hc, ["get", restored["runtime"]["terminal"], "--json"], driver.env)
    assert original["pane"] == restored["pane"]
    for field in ("engine", "terminal", "owner"):
        assert original["runtime"][field] == restored["runtime"][field], field
    assert core_before["pid"] == core_during["pid"], "core server changed during transport interruption"
    assert terminal_before["pid"] == terminal_after["pid"] and terminal_after["pid"], "shell PID changed"
    assert not (driver.root / "project/input-must-not-exist.txt").exists(), "failed input was replayed"
    return {"status": "passed", "before": original["runtime"], "after": restored["runtime"],
            "core_before": core_before, "core_during": core_during,
            "terminal_before": terminal_before, "terminal_after": terminal_after,
            "terminated_transport": transport, "gate": gate_process, "daemon": daemon,
            "failed_command_side_effect": "absent after recovery"}


def parity(args):
    root, output = args.scratch.resolve(), args.output.resolve()
    root.mkdir(parents=True, exist_ok=False)
    output.mkdir(parents=True, exist_ok=True)
    profile, env = isolated_environment(root, root / "missing-hc.exe" if args.fallback else args.hc.resolve())
    if args.disconnect:
        env["HITTY_HC_BIN"] = str(create_connect_gate(root, args.hc))
    launcher, hashes = prepare_cmder(args.cmder.resolve(), root / "cmder")
    project = root / "project"
    project.mkdir()
    (project / "hc-completion-alpha.txt").write_text("GUI_COMPLETION_ALPHA\n", encoding="utf-8")
    (project / "hc-completion-beta.txt").write_text("GUI_COMPLETION_BETA\n", encoding="utf-8")
    write_json(profile / "config.json", {"pane_engine": args.engine,
        "shell": {"program": "cmd.exe", "args": ["/k", str(launcher)]},
        "prompt_editor": True, "tab_completion": True, "history_search": True,
        "per_pane_history": False, "restore_session": False, "sidebar_width": 240,
        "sidebar_pinned_groups": [str(project)], "theme_follow_system": False,
        "theme_preset": "dark", "cursor_blink": False, "gui_language": "en",
        "check_for_updates": False, "auto_download_updates": False,
        "install_cli_on_path": False, "show_tray_icon": False})
    (profile / "terminal-startup-fixture").touch()
    driver = Driver(args.app.resolve(), args.cli.resolve(), root, output, env, args.fallback)
    result = {"engine": args.engine, "build": build_record(args.app.resolve()), "source_hashes": hashes,
              "input_path": "production GPUI KeyDown and TerminalView::paste",
              "ime": "not exercised by Unicode paste", "checks": []}
    try:
        driver.start(project)
        driver.checkpoint("01-ready")
        if args.native_ime:
            ime_spec = importlib.util.spec_from_file_location("native_ime", ROOT / "scripts/herdr-gui-ime.py")
            ime = importlib.util.module_from_spec(ime_spec)
            ime_spec.loader.exec_module(ime)
            result["ime"] = ime.run(driver)
        if args.hold_ime:
            write_json(root / "ime-ready.json", {"pid": driver.process.pid, "hwnd": driver.hwnd,
                                                "control": str(driver.control), "sequence": driver.sequence})
            native.wait_for(lambda: (root / "ime.done").exists(), "external native IME acceptance", seconds=600)
            driver.request("snapshot")
            result["ime"] = json.loads((root / "ime.done").read_text(encoding="utf-8"))
        if args.fallback:
            driver.command("echo GUI_FALLBACK_INTERACTIVE", "GUI_FALLBACK_INTERACTIVE")
            driver.checkpoint("02-fallback-interactive")
            result.update(status="passed", checks=["visible safe fallback remains interactive"])
            return
        if args.disconnect:
            result["transport"] = disconnected_input(driver, args.hc.resolve())
            result.update(status="passed", checks=["visible input delivery error", "same terminal reconnect",
                                                  "same live core process", "no input replay"])
            return
        driver.command("hitty-startup-fixture", "73421")
        result["checks"].append("current-wrapper alias")
        driver.request("text", "type hc-completion-")
        driver.request("key", "tab")
        driver.checkpoint("02-tab-menu")
        driver.request("key", "down")
        driver.request("key", "enter")
        driver.request("key", "enter")
        driver.wait(lambda: any(x.strip() in ("GUI_COMPLETION_ALPHA", "GUI_COMPLETION_BETA")
                                for x in driver.pane()["screen"].splitlines()),
                    "selected completion output")
        result["checks"].append("Tab menu selection")
        driver.command("echo GUI_HISTORY_51927", "GUI_HISTORY_51927")
        driver.request("text", "echo GUI_DRAFT_51927")
        driver.request("key", "up")
        driver.checkpoint("03-history-up")
        driver.request("key", "down")
        driver.checkpoint("04-history-draft")
        driver.request("key", "enter")
        driver.wait(lambda: "GUI_DRAFT_51927" in [x.strip() for x in driver.pane()["screen"].splitlines()],
                    "Down restores the unfinished draft")
        result["checks"].append("Up/Down draft restoration")
        driver.command("echo GUI_SUGGESTION_73196", "GUI_SUGGESTION_73196")
        before = driver.pane()["prompt_seq"]
        matches = sum(line.strip() == "GUI_SUGGESTION_73196" for line in driver.pane()["screen"].splitlines())
        driver.request("text", "echo GUI_SUGG")
        driver.checkpoint("05-suggestion")
        driver.request("key", "right")
        driver.request("key", "enter")
        driver.wait(lambda: driver.pane()["at_prompt"] and driver.pane()["prompt_seq"] > before
                    and sum(line.strip() == "GUI_SUGGESTION_73196" for line in driver.pane()["screen"].splitlines()) > matches,
                    "suggestion command")
        result["checks"].append("Right accepts suggestion")
        before = driver.pane()["prompt_seq"]
        matches = sum(line.strip() == "GUI_HISTORY_51927" for line in driver.pane()["screen"].splitlines())
        driver.request("key", "ctrl-r")
        driver.request("text", "GUI_HISTORY_51927")
        driver.checkpoint("06-history-search")
        driver.request("key", "enter")
        driver.request("key", "enter")
        driver.wait(lambda: driver.pane()["at_prompt"] and driver.pane()["prompt_seq"] > before
                    and sum(line.strip() == "GUI_HISTORY_51927" for line in driver.pane()["screen"].splitlines()) > matches,
                    "Ctrl+R accepted command")
        result["checks"].append("Ctrl+R history search")
        driver.request("paste", "echo GUI_PASTE_中文_73196")
        driver.checkpoint("07-unicode-paste")
        driver.request("key", "enter")
        driver.wait(lambda: "GUI_PASTE_中文_73196" in [x.strip() for x in driver.pane()["screen"].splitlines()],
                    "Unicode paste output")
        result["checks"].append("Unicode paste")
        before = driver.pane()["prompt_seq"]
        driver.request("text", "echo GUI_MULTILINE_ONE")
        driver.request("key", "shift-enter")
        driver.request("text", "echo GUI_MULTILINE_TWO")
        driver.checkpoint("08-shift-enter")
        assert driver.pane()["prompt_seq"] == before, "Shift+Enter submitted the draft"
        driver.request("key", "ctrl-c")
        driver.wait(lambda: driver.pane()["at_prompt"], "Ctrl+C prompt")
        assert not any(line.strip() in ("GUI_MULTILINE_ONE", "GUI_MULTILINE_TWO")
                       for line in driver.pane()["screen"].splitlines()), "cancelled draft executed"
        result["checks"].extend(["Shift+Enter retains multiline draft", "Ctrl+C cancels draft"])
        driver.command("echo GUI_AFTER_CANCEL", "GUI_AFTER_CANCEL")
        driver.request("key", "ctrl-shift-t")
        driver.wait(lambda: driver.state["tabs"] == 2 and driver.pane()["at_prompt"], "new tab")
        driver.command("echo GUI_NEW_TAB", "GUI_NEW_TAB")
        driver.request("key", "ctrl-shift-d")
        driver.wait(lambda: len(driver.state["panes"]) == 3 and driver.pane()["at_prompt"], "new split")
        driver.command("echo GUI_SPLIT", "GUI_SPLIT")
        split = driver.state["focused"]
        driver.request("key", "alt-left")
        assert driver.state["focused"] != split, "focus did not move to left pane"
        driver.request("key", "ctrl-tab")
        driver.request("key", "enter")
        assert driver.state["active_tab"] == 0, "tab navigation did not select first tab"
        driver.request("key", "ctrl-tab")
        driver.request("key", "enter")
        driver.checkpoint("09-tabs-split-focus")
        result["checks"].append("tabs, split, pane focus and tab navigation")
        before = [p["dimensions"] for p in driver.state["panes"]]
        # A real native resize exercises the platform resize callback.
        native.USER32.SetWindowPos(driver.hwnd, 0, 0, 0, 1800, 1200, 0x0002 | 0x0004)
        driver.wait(lambda: [p["dimensions"] for p in driver.state["panes"]] != before, "native resize")
        driver.checkpoint("10-resize")
        driver.request("theme", "light")
        driver.checkpoint("11-light-theme")
        result["checks"].extend(["native resize", "theme change"])
        result["status"] = "passed"
    except Exception as error:
        result.update(status="failed", error=str(error))
        raise
    finally:
        write_json(output / "summary.json", result)
        driver.close()


def online_install(args):
    root, output = args.scratch.resolve(), args.output.resolve()
    root.mkdir(parents=True, exist_ok=False)
    output.mkdir(parents=True, exist_ok=True)
    profile, env = isolated_environment(root, root / "missing-hc.exe")
    shell = {"program": "powershell.exe", "args": ["-NoLogo", "-NoProfile"]}
    config = profile / "config.json"
    write_json(config, {"pane_engine": "native", "gui_language": "en", "shell": shell,
                        "check_for_updates": False, "install_cli_on_path": False})
    options = root / "settings-options.json"
    done = root / "settings.done"
    write_json(options, {"output": str(done.with_suffix(".png")), "settings": True,
                         "settings_section": "terminal", "language": "en",
                         "height": 820, "hold_seconds": 300})
    log = root / "settings.log"
    process = None
    result = {"build": build_record(args.app.resolve()),
              "isolation": json.loads((root / "isolation.json").read_text()), "captures": []}
    managed = profile / "runtimes/herdr-core/0.1.21/herdr-core.exe"
    try:
        with log.open("wb") as stream:
            process = subprocess.Popen([str(args.app.resolve()), "--config-dir", str(profile),
                                         "--agent-pane-visual", str(options)], env=env,
                                        stdout=stream, stderr=stream,
                                        creationflags=subprocess.CREATE_NO_WINDOW)
        native.wait_for(lambda: "NATIVE_AGENT_PANES_READY" in log.read_text(encoding="utf-8", errors="replace"),
                        "native Settings ready")
        native.wait_for(lambda: native.window_for(process.pid), "Settings window")
        result["captures"].append(capture(process, output, "01-online-missing", args.scale))
        assert not managed.exists()
        assert not (root / "core-state/herdr-core/default").exists(), "passive discovery started a core"
        result["captures"].append(capture(process, output, "02-online-installing", args.scale, click=(960, 142)))
        native.wait_for(lambda: json.loads(config.read_text())["pane_engine"] == "herdr-core",
                        "online Install and enable persists selection", seconds=180)
        result["captures"].append(capture(process, output, "03-online-enabled", args.scale))
        required = ["herdr-core.exe", "conpty/conpty.dll", "conpty/x64/OpenConsole.exe", "LICENSE",
                    "THIRD-PARTY-NOTICES/herdr-core.txt", "THIRD-PARTY-NOTICES/Microsoft.Windows.Console.ConPTY-LICENSE.txt",
                    "THIRD-PARTY-NOTICES/Microsoft.Windows.Console.ConPTY-NOTICE.md"]
        result["distribution"] = {}
        for name in required:
            path = managed.parent / name
            assert path.is_file(), f"incomplete installed distribution: {name}"
            result["distribution"][name] = hashlib.sha256(path.read_bytes()).hexdigest()
        result["private_core"] = run_json(managed, ["server", "status", "--json"], env)
        assert (root / "core-state/herdr-core/default").exists(), "validation did not use private state"
        assert json.loads(config.read_text())["shell"] == shell
        result["status"] = "passed"
    except Exception as error:
        result.update(status="failed", error=str(error))
        if process and process.poll() is None:
            result["captures"].append(capture(process, output, "online-failure", args.scale))
        raise
    finally:
        write_json(output / "online-install.json", result)
        if process and process.poll() is None:
            done.write_text("captured", encoding="utf-8")
            try:
                process.wait(timeout=15)
            except subprocess.TimeoutExpired:
                process.terminate()
                process.wait(timeout=15)
        if managed.exists() and (root / "core-state/herdr-core/default").exists():
            run_json(managed, ["server", "stop", "--json"], env)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--app", type=Path, required=True)
    parser.add_argument("--cli", type=Path)
    parser.add_argument("--hc", type=Path)
    parser.add_argument("--cmder", type=Path)
    parser.add_argument("--scratch", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--engine", choices=("native", "herdr-core"))
    parser.add_argument("--online-install", action="store_true")
    parser.add_argument("--fallback", action="store_true")
    parser.add_argument("--hold-ime", action="store_true")
    parser.add_argument("--native-ime", action="store_true")
    parser.add_argument("--disconnect", action="store_true")
    parser.add_argument("--scale", type=float, default=2)
    args = parser.parse_args()
    if os.name != "nt":
        parser.error("Windows native acceptance requires Windows")
    if args.online_install:
        online_install(args)
    else:
        if not all((args.cli, args.hc, args.cmder, args.engine)):
            parser.error("parity requires --cli, --hc, --cmder and --engine")
        if args.disconnect and (args.engine != "herdr-core" or args.fallback):
            parser.error("disconnect requires herdr-core without fallback")
        parity(args)


if __name__ == "__main__":
    main()
