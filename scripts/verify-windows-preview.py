"""Check the Windows Preview ZIP using two disposable copies and the public CLI."""
import argparse
from contextlib import contextmanager
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import time
import zipfile


def verify_agent(run, folder, target, fixture):
    """Use the CLI e2e reporter. It emits OSC 7501 without hooks or status text."""
    shutil.copy2(fixture, folder / "claude.exe")
    run("send", target, r".\claude.exe --core-status-fixture", "--enter")
    pane_id = int(target.lstrip("%"))
    for state, expected in [("working", "working"), ("blocked", "waiting"),
                            ("working", "working"), ("done", "done"),
                            ("error", "error"), ("clear", "idle")]:
        temporary = folder / "next-state"
        temporary.write_text(state, encoding="ascii")
        temporary.replace(folder / "fixture-state")
        deadline = time.monotonic() + 15
        while True:
            agents = json.loads(run("agents", "--json", stdout=subprocess.PIPE).stdout)["agents"]
            agent = next((row for row in agents if row["pane_id"] == pane_id), None)
            report = (agent or {}).get("state", {}).get("core") or {}
            if state == "clear":
                if not report and (agent is None or agent["status"] == "idle"):
                    break
            elif (agent and agent["status"] == expected and report.get("state") == state
                  and not agent["state"].get("rich")
                  and (state != "blocked" or report.get("kind") == "permission")):
                break
            if time.monotonic() >= deadline:
                raise AssertionError(f"Expected {state} -> {expected}, got {agent}")
            time.sleep(0.1)
        print(f"Core {state} -> Hitty {expected}", flush=True)


@contextmanager
def terminal(archive, folder, fixture=None):
    with zipfile.ZipFile(archive) as bundle:
        bundle.extractall(folder)
    root = folder / "Hitty-Preview"
    data = root / "data"
    forbidden = folder / "forbidden"
    cli = root / "app/hitty.exe"
    version = json.loads((root / "build.json").read_bytes())["core"]
    hc = root / "runtimes/herdr-core" / version / "herdr-core.exe"
    env = {k: v for k, v in os.environ.items() if not k.upper().startswith(("HITTY", "HC_"))}
    env.update(HOME=str(folder), USERPROFILE=str(folder), HITTY_CONFIG_DIR=str(forbidden),
               HITTY_DATA_DIR=str(forbidden), HITTY_HC_BIN=str(forbidden / "missing.exe"),
               HITTY_PANE_ENGINE="native")

    def run(*args, executable=cli, **kwargs):
        return subprocess.run([executable, *args], env=env, cwd=folder, timeout=30, check=True,
                              creationflags=subprocess.CREATE_NO_WINDOW, **kwargs)

    if data.exists():
        raise AssertionError("The ZIP contains a user profile")
    run("--version")
    config = data / "runtime-config/herdr-core/config.toml"
    if not config.read_text().startswith(r"socket = '\\.\pipe\hitty-preview-"):
        raise AssertionError("Missing private Core endpoint")

    try:
        # A background daemon may retain the parent's stdout pipe.
        with (folder / "server.log").open("wb") as log:
            run("server", "start", stdout=log, stderr=log)
        run("new", str(folder), "--quiet")
        panes = json.loads(run("pane", "ls", "--all", "--json", stdout=subprocess.PIPE).stdout)["panes"]
        if len(panes) != 1 or panes[0]["runtime"]["engine"] != "herdr-core" or forbidden.exists():
            raise AssertionError("The CLI did not use the bundled engine and profile")
        target = "%" + str(panes[0]["pane"]).lstrip("%")
        core_env = env | {"XDG_CONFIG_HOME": str(data / "runtime-config"),
                          "XDG_STATE_HOME": str(data / "state")}
        status = [hc, "server", "status", "--json"]

        def probe(marker):
            info = json.loads(subprocess.check_output(status, env=core_env, timeout=15,
                                                       creationflags=subprocess.CREATE_NO_WINDOW))
            if info["version"] != version:
                raise AssertionError("Unexpected Core version")
            run("send", target, f"echo {marker}", "--enter")
            for _ in range(40):
                output = run("capture", target, "--plain", stdout=subprocess.PIPE).stdout.decode()
                if marker in (line.strip() for line in output.splitlines()):
                    return info["pid"]
                time.sleep(0.25)
            raise AssertionError(f"{marker} did not execute")

        yield probe
        if fixture:
            verify_agent(run, folder, target, fixture)
    finally:
        run("--stop-daemon", executable=root / "app/hitty-app.exe")
    # An unavailable endpoint is expected after an explicit shutdown.
    for _ in range(20):
        stopped = subprocess.run(status, env=core_env, timeout=10, capture_output=True,
                                 creationflags=subprocess.CREATE_NO_WINDOW)
        if stopped.returncode and json.loads(stopped.stderr)["error"]["kind"] == "unavailable":
            return
        time.sleep(0.25)
    raise AssertionError("The private Core is still running after --stop-daemon")


def verify(archive, fixture=None):
    digest = archive.with_suffix(".zip.sha256").read_text(encoding="ascii").split()[0]
    if hashlib.sha256(archive.read_bytes()).hexdigest() != digest:
        raise ValueError("Preview ZIP checksum mismatch")
    with zipfile.ZipFile(archive) as bundle:
        if bundle.read("Hitty-Preview/build.json") != archive.with_suffix(".json").read_bytes():
            raise ValueError("The published and bundled manifests differ")
    with tempfile.TemporaryDirectory(prefix="hitty-preview-") as tmp:
        with terminal(archive, Path(tmp) / "first 测试") as first:
            pid = first("PREVIEW_FIRST")
            with terminal(archive, Path(tmp) / "second 测试", fixture) as second:
                if second("PREVIEW_SECOND") == pid:
                    raise AssertionError("Both extractions share the same Core")
            if first("PREVIEW_STILL_CONNECTED") != pid:
                raise AssertionError("Stopping the second extraction replaced the first Core")
    print("Verified the ZIP, isolated terminal I/O, separate Core PIDs and shutdown")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archive", type=Path)
    parser.add_argument("--agent-fixture", type=Path, help="Trusted cli_e2e test binary")
    args = parser.parse_args()
    verify(args.archive.resolve(), args.agent_fixture)
