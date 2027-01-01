"""Exercise two trusted Windows ZIPs in disposable directories. Requires psutil."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import time
import zipfile

import psutil


def wait_for(read, description):
    deadline = time.monotonic() + 25
    while time.monotonic() < deadline:
        if result := read():
            return result
        time.sleep(0.2)
    raise TimeoutError(description)


def extract(archive, folder):
    expected = archive.with_suffix(".zip.sha256").read_text(encoding="ascii").split()[0]
    if hashlib.sha256(archive.read_bytes()).hexdigest() != expected:
        raise ValueError("ZIP checksum mismatch")
    with zipfile.ZipFile(archive) as bundle:
        bundle.extractall(folder)
    root = folder / "Hitty-Preview"
    if (root / "data").exists():
        raise ValueError("Unexpected profile in ZIP")
    return root


def exercise(root, disconnect):
    data = root / "data"
    version = json.loads((root / "build.json").read_bytes())["core"]
    hc = root / "runtimes/herdr-core" / version / "herdr-core.exe"
    cli = root / "app/hitty.exe"
    app = root / "app/hitty-app.exe"
    env = {k: v for k, v in os.environ.items() if not k.upper().startswith(("HITTY", "HC_"))}
    env.update(HOME=str(root.parent), USERPROFILE=str(root.parent),
               XDG_CONFIG_HOME=str(data / "runtime-config"), XDG_STATE_HOME=str(data / "state"))

    def call(*args, exe=cli, **options):
        return subprocess.run([exe, *args], cwd=root.parent, env=env, timeout=30,
                              creationflags=subprocess.CREATE_NO_WINDOW, **options)

    def read(*args, exe=cli):
        return call(*args, exe=exe, capture_output=True, check=True).stdout.decode("utf8")

    def status():
        result = call("server", "status", "--json", exe=hc, capture_output=True)
        if result.returncode and json.loads(result.stderr)["error"]["kind"] == "unavailable":
            return None
        result.check_returncode()
        info = json.loads(result.stdout)
        if info["version"] != version or Path(psutil.Process(info["pid"]).exe()) != hc:
            raise AssertionError("Unexpected Core version or process outside this extraction")
        return info["pid"]

    def connected():
        rows = json.loads(read("pane", "ls", "--all", "--json"))["panes"]
        if len(rows) == 1 and rows[0]["runtime"].get("connection") == "connected":
            return rows[0]

    read("--version")
    pipe = (data / "runtime-config/herdr-core/config.toml").read_text().split("'")[1]
    if not pipe.startswith(r"\\.\pipe\hitty-preview-"):
        raise ValueError("Expected an isolated Preview pipe")
    env["HC_SOCKET"] = pipe
    try:
        with (root.parent / "daemon.log").open("wb") as log:
            call("server", "start", stdout=log, stderr=log, check=True)
        read("new", str(root.parent), "--quiet")
        pane = wait_for(connected, "Core connection")
        target = "%" + str(pane["pane"]).lstrip("%")
        runtime = pane["runtime"]
        terminal = runtime["terminal"]
        server = status()
        if not server or runtime["engine"] != "herdr-core":
            raise AssertionError(runtime)

        def echo(command, expected):
            read("send", target, command, "--enter")
            wait_for(lambda: expected in [s.strip() for s in
                     read("capture", target, "--plain").splitlines()], expected)

        echo("echo %PREVIEW_SETTING%", "PRESERVED_506")
        if disconnect:
            def shell_pid():
                return json.loads(read("get", terminal, "--json", exe=hc))["pid"]

            pid = shell_pid()
            echo("set PREVIEW_LIVE=REATTACHED_506& echo READY_506", "READY_506")
            transports = [proc for proc in psutil.process_iter(["exe"])
                          if proc.info["exe"] and Path(proc.info["exe"]) == hc
                          and proc.pid != server and "connect" in proc.cmdline()[1:]]
            if len(transports) != 1:
                raise AssertionError("Expected one private connect child")
            transport = transports[0]
            if Path(transport.parent().exe()) not in (app, root / "app/hitty-server.exe", cli):
                raise AssertionError("Unexpected transport parent")
            transport.terminate()
            transport.wait(10)
            restored = wait_for(connected, "reconnect")["runtime"]
            if (not pid or pid != shell_pid() or server != status()
                    or any(runtime[k] != restored[k] for k in ("engine", "owner", "terminal"))):
                raise AssertionError("Reconnect replaced the original shell or Core")
            echo("echo %PREVIEW_LIVE%", "REATTACHED_506")
            print("PASS same Core, shell PID, terminal, owner and shell variable")
            # A server stop loses the shell. Never replay a command into a new pane.
            read("server", "stop", "--json", exe=hc)
            wait_for(lambda: not json.loads(read("pane", "ls", "--all", "--json"))["panes"],
                     "lost terminal to retire")
            stale = call("send", target, "echo SHOULD_NOT_REPLAY>lost.txt", "--enter",
                         capture_output=True)
            if not stale.returncode:
                raise AssertionError("The old pane accepted input after Core shutdown")
            read("new", str(root.parent), "--quiet")
            replacement = wait_for(connected, "fresh pane after Core shutdown")
            target = "%" + str(replacement["pane"]).lstrip("%")
            echo("echo NEW_SHELL_506", "NEW_SHELL_506")
            if status() == server or (root.parent / "lost.txt").exists():
                raise AssertionError("Expected a fresh Core with no stale input")
            print("PASS retired terminal, rejected stale input and opened a fresh shell")
        print("PASS settings and bundled Core", version, flush=True)
    finally:
        call("--stop-daemon", exe=app, check=True)
        # Earlier builds stopped only Hitty. Verify ownership before stopping Core.
        if status():
            read("server", "stop", "--json", exe=hc)
        wait_for(lambda: not status(), "private Core shutdown")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("previous", type=Path)
    parser.add_argument("candidate", type=Path)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="hitty-upgrade-") as tmp:
        old = extract(args.previous, Path(tmp) / "old")
        new = extract(args.candidate, Path(tmp) / "new")
        config = old / "data/config/config.json"
        config.parent.mkdir(parents=True)
        config.write_text(json.dumps({"pane_engine": "herdr-core", "restore_session": False,
                                      "shell": {"program": "cmd.exe", "args": [
                                          "/d", "/k", "set PREVIEW_SETTING=PRESERVED_506"]}}))
        exercise(old, False)
        saved = config.read_bytes()
        path = new / "data/config/config.json"
        path.parent.mkdir(parents=True)
        shutil.copy2(config, path)
        exercise(new, True)
        if config.read_bytes() != saved:
            raise AssertionError("Original profile changed during upgrade")


if __name__ == "__main__":
    main()
