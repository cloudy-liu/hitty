"""Exercise an app and CLI with isolated data; optionally capture on Windows."""

import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile
import time


def wait_for(probe, description):
    deadline = time.monotonic() + 45
    while time.monotonic() < deadline:
        result = probe()
        if result:
            return result
        time.sleep(0.25)
    raise TimeoutError(description)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("app", type=Path)
    parser.add_argument("cli", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--identity", default="hitty")
    parser.add_argument("--phase", choices=("before", "after"), required=True)
    parser.add_argument("--no-capture", action="store_true")
    parser.add_argument("--reconnect", action="store_true", help="also restart the GUI and reuse its pane")
    parser.add_argument("--pane-engine", choices=("native", "herdr-core"))
    parser.add_argument("--hc-bin", type=Path, help="hc executable for the optional herdr-core smoke")
    parser.add_argument("--core-messaging", action="store_true", help="exercise peer discovery and ordinary core messaging in a split")
    args = parser.parse_args()
    if args.pane_engine == "herdr-core" and args.hc_bin is None:
        parser.error("--pane-engine herdr-core requires --hc-bin for verification and cleanup")
    if args.core_messaging and args.pane_engine != "herdr-core":
        parser.error("--core-messaging requires --pane-engine herdr-core")
    if os.name != "nt" and not args.no_capture:
        parser.error("use --no-capture outside Windows; native visual CI has separate captures")
    root = Path(__file__).resolve().parents[1]
    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=True)
    config = Path(tempfile.mkdtemp(prefix="hitty-bootstrap-smoke-"))
    preferences = {
        "check_for_updates": False,
        "auto_download_updates": False,
        "install_cli_on_path": False,
        "show_tray_icon": False,
        "shell": (
            {"program": "powershell.exe", "args": ["-NoLogo", "-NoProfile"]}
            if os.name == "nt" else
            {"program": "/bin/bash", "args": ["--noprofile", "--norc"]}
        ),
    }
    if args.pane_engine:
        preferences["pane_engine"] = args.pane_engine
    (config / "config.json").write_text(json.dumps(preferences), encoding="utf-8", newline="\n")
    (config / "window.json").write_text(
        json.dumps({"x": 40, "y": 40, "width": 1100, "height": 700}), encoding="utf-8", newline="\n"
    )
    environment = os.environ.copy()
    prefix = args.identity.upper()
    for key in list(environment):
        if key == prefix or key.startswith(prefix + "_"):
            del environment[key]
    environment[prefix + "_CONFIG_DIR"] = str(config)
    environment[prefix + "_DATA_DIR"] = str(config)
    environment.pop("HC_SESSION", None)
    environment.pop("HC_TERMINAL_ID", None)
    if args.hc_bin:
        environment[prefix + "_HC_BIN"] = str(args.hc_bin.resolve())

    # Same stable profile owner as daemon::hc; no user's terminals are selected.
    owner = 0xCBF29CE484222325
    for byte in str(config).encode("utf-8"):
        owner = ((owner ^ byte) * 0x100000001B3) & 0xFFFFFFFFFFFFFFFF

    def hc(*command):
        result = subprocess.run(
            [str(args.hc_bin.resolve()), *command], env=environment,
            capture_output=True, text=True, encoding="utf-8", errors="replace", timeout=30,
            creationflags=subprocess.CREATE_NO_WINDOW if os.name == "nt" else 0,
        )
        if result.returncode:
            raise RuntimeError(result.stderr or result.stdout)
        return json.loads(result.stdout)

    def owned_terminals():
        rows = hc("ls", "--all", "--label", f"hitty.owner={owner:016x}", "--json")["terminals"]
        # `hc ls` is a compact view; labels are in the full `hc get` record.
        terminals = [hc("get", row["address"], "--json") for row in rows]
        return [t for t in terminals if t.get("labels", {}).get("hitty.owner") == f"{owner:016x}"]

    def cli(*command, check=True):
        result = subprocess.run(
            [str(args.cli.resolve()), *command], env=environment,
            capture_output=True, text=True, encoding="utf-8", errors="replace", timeout=30,
        )
        if check and result.returncode:
            raise RuntimeError(result.stderr or result.stdout)
        return result

    def launch(log):
        return subprocess.Popen(
            [str(args.app.resolve()), "--config-dir", str(config)],
            env=environment, cwd=config, stdout=log, stderr=log,
            creationflags=subprocess.CREATE_NO_WINDOW if os.name == "nt" else 0,
        )

    with (output / f"{args.phase}-application.log").open("wb") as log:
        process = launch(log)
        try:
            def panes():
                if process.poll() is not None:
                    raise RuntimeError(f"Application exited: {process.returncode}")
                result = cli("pane", "ls", "--all", "--json", check=False)
                if result.returncode:
                    return []
                return [
                    pane for pane in json.loads(result.stdout)["panes"]
                    if pane["live"] and pane["workspace"]
                ]

            pane = wait_for(panes, "first terminal pane")[0]
            target = "%" + str(pane["pane"])
            wait_for(lambda: cli("capture", target, "--plain").stdout.strip(), "shell prompt")
            cli("ws", "rename", str(pane["workspace"]), "Bootstrap verification")
            command = (
                "Write-Output ('BOOTSTRAP_' + 'OK')" if os.name == "nt"
                else "printf '%s%s\\n' 'BOOTSTRAP_' 'OK'"
            )
            cli("send", target, command, "--enter")
            text = wait_for(
                lambda: (value if "BOOTSTRAP_OK" in value else None)
                if (value := cli("capture", target, "--plain").stdout) else None,
                "shell output through the public CLI",
            )
            (output / f"{args.phase}-terminal.txt").write_text(text, encoding="utf-8", newline="\n")
            cli("wait", target, "--until", "free", "--timeout", "10", "--json")
            hc_address = None
            if args.pane_engine == "herdr-core":
                terminals = owned_terminals()
                terminal = next((t for t in terminals if t["labels"].get("hitty.pane") == target), None)
                if terminal is None:
                    raise AssertionError(f"No hc terminal for {target}; owner={owner:016x}; records={terminals}")
                hc_address = terminal["address"]
                identity_command = (
                    "Write-Output ('ENGINE_ID=' + $env:HC_TERMINAL_ID + ';PANE_ID=' + $env:HITTY_PANE)"
                    if os.name == "nt" else
                    "printf 'ENGINE_ID=%s;PANE_ID=%s\\n' \"$HC_TERMINAL_ID\" \"$HITTY_PANE\""
                )
                cli("send", target, identity_command, "--enter")
                expected = f"ENGINE_ID={hc_address};PANE_ID={pane['pane']}"
                text = wait_for(lambda: (value if expected in value else None)
                    if (value := cli("capture", target, "--plain").stdout) else None, "engine identity")
                (output / f"{args.phase}-engine-identity.txt").write_text(text, encoding="utf-8", newline="\n")
            if args.core_messaging:
                environment[prefix + "_PANE"] = str(pane["pane"])
                cli("split", "--h", target)
                peers = wait_for(
                    lambda: (snapshot if any(p.get("direction") == "right" and
                        p.get("runtime", {}).get("connection") == "connected" for p in snapshot["peers"]) else None)
                    if (snapshot := json.loads(cli("peers", "--json").stdout)) else None,
                    "connected right-hand core pane",
                )
                (output / "core-peers.json").write_text(json.dumps(peers, indent=2), encoding="utf-8")
                assert peers["runtime"]["terminal"] == hc_address
                neighbor = next(p for p in peers["peers"] if p["direction"] == "right")
                assert neighbor["runtime"]["engine"] == "herdr-core"
                assert neighbor["runtime"]["owner"] == peers["runtime"]["owner"]
                peer = "%" + str(neighbor["pane"])
                address = neighbor["runtime"]["terminal"]
                wait_for(lambda: cli("capture", peer, "--plain").stdout.strip(), "neighbor shell prompt")
                binding = (
                    "Write-Output ('CORE_CLI=' + $env:HITTY_HC_CLI)" if os.name == "nt" else
                    "printf 'CORE_CLI=%s\\n' \"$HITTY_HC_CLI\""
                )
                cli("send", peer, binding, "--enter")
                bound = "CORE_CLI=" + str(args.hc_bin.resolve())
                text = wait_for(lambda: value if bound in (value := cli("capture", peer, "--plain").stdout)
                    else None, "bound core CLI in the new pane")
                (output / "core-cli-binding.txt").write_text(text, encoding="utf-8")

                def status_command(state):
                    return (
                        "$e=[string][char]27; [Console]::Write($e+']7501;state=" + state + "'+$e+'\\')"
                        if os.name == "nt" else "printf '\\033]7501;state=" + state + "\\033\\\\'"
                    )

                cli("send", peer, status_command("done"), "--enter")
                wait_for(lambda: (hc("get", address).get("status") or {}).get("state") == "done", "core Done status")
                for number in (1, 2):
                    result_command = (
                        "Write-Output ('CORE_'+'ROUND_" + str(number) + "')" if os.name == "nt" else
                        "printf '%s%s\\n' 'CORE_' 'ROUND_" + str(number) + "'"
                    )
                    core_command = status_command("working") + "; " + result_command + "; " + status_command("done")
                    result = hc("send", address, core_command, "--wait", "--timeout", "10")
                    assert result["status"] == "done", result
                    assert result["started"] is True and result["wait"]["ended"], result
                    assert result["wait"]["status"] == "done", result
                    (output / f"core-round-{number}.json").write_text(json.dumps(result, indent=2), encoding="utf-8")
                    # read prints text rather than JSON, unlike the hc helper.
                    read = subprocess.run([str(args.hc_bin.resolve()), "read", address, "--lines", "100"],
                        env=environment, check=True, capture_output=True, text=True, encoding="utf-8", timeout=30)
                    assert f"CORE_ROUND_{number}" in read.stdout, read.stdout
                    (output / f"core-round-{number}.txt").write_text(read.stdout, encoding="utf-8")
                cli("send", peer, status_command("blocked"), "--enter")
                wait_for(lambda: (hc("get", address).get("status") or {}).get("state") == "blocked", "core permission guard")
                refused = subprocess.run([str(args.hc_bin.resolve()), "send", address, "MUST_NOT_TYPE"],
                    env=environment, capture_output=True, text=True, encoding="utf-8", timeout=30)
                assert refused.returncode != 0 and "blocked" in refused.stdout + refused.stderr
                (output / "core-blocked.json").write_text(refused.stdout or refused.stderr, encoding="utf-8")
            if args.reconnect:
                process.terminate()
                process.wait(timeout=15)
                process = launch(log)
                wait_for(
                    lambda: any(
                        p["pane"] == pane["pane"] and p["workspace"] == pane["workspace"]
                        for p in panes()
                    ),
                    "existing pane and workspace after GUI restart",
                )
                cli("send", target, command.replace("BOOTSTRAP_", "RECONNECT_"), "--enter")
                text = wait_for(
                    lambda: (value if "RECONNECT_OK" in value else None)
                    if (value := cli("capture", target, "--plain").stdout) else None,
                    "shell output after GUI restart",
                )
                (output / f"{args.phase}-reconnected-terminal.txt").write_text(
                    text, encoding="utf-8", newline="\n"
                )
                if hc_address and not any(t["address"] == hc_address for t in owned_terminals()):
                    raise AssertionError("GUI reconnect replaced the hc terminal")
            capture_result = None
            if not args.no_capture:
                capture = subprocess.run(
                    ["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File",
                     str(root / "scripts/capture-native-window.ps1"), "-ProcId", str(process.pid),
                     "-Out", str(output / f"{args.phase}-application.png"), "-SettleMs", "1500"],
                    check=True, capture_output=True, text=True, timeout=30,
                )
                capture_result = capture.stdout.strip()
            metadata = {
                "phase": args.phase, "binary": str(args.app.resolve()),
                "window_logical_size": [1100, 700], "capture": capture_result,
                "cli_version": cli("--version").stdout.strip(),
                "terminal_input_output": "passed", "configuration": str(config),
                "session_after_gui_restart": "passed" if args.reconnect else "not exercised",
                "test_preferences": preferences,
                "pane_engine": args.pane_engine or "native", "hc_terminal": hc_address,
                "cli_wait_free": "passed",
                "core_messaging": "passed" if args.core_messaging else "not exercised",
            }
            (output / f"{args.phase}-metadata.json").write_text(
                json.dumps(metadata, indent=2), encoding="utf-8", newline="\n"
            )
            print(json.dumps(metadata), flush=True)
        finally:
            if process.poll() is None:
                process.terminate()
                process.wait(timeout=15)
            cli("server", "stop", check=False)
            if args.pane_engine == "herdr-core":
                for terminal in owned_terminals():
                    hc("kill", terminal["address"], "--json")
                    hc("rm", terminal["address"], "--json")
                if owned_terminals():
                    raise AssertionError("smoke left a test-owned hc terminal")


if __name__ == "__main__":
    main()
