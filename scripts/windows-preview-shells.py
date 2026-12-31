"""Run Windows portable Preview shells via the public CLI in disposable ZIP copies."""
import argparse
import importlib.util
import json
from pathlib import Path
import shutil
import subprocess
import tempfile
import time
import zipfile

spec = importlib.util.spec_from_file_location("gui", Path(__file__).with_name("herdr-gui-acceptance.py"))
gui = importlib.util.module_from_spec(spec)
spec.loader.exec_module(gui)


def cleanup_core(root, env):
    """The original portable daemon can exit before its private Core."""
    data = root / "data"
    xdg = data / "runtime-config"
    state = data / "state"
    if not (state / "herdr-core/default").exists():
        return
    config = (xdg / "herdr-core/config.toml").read_text(encoding="utf8")
    pipe = config.split("'")[1]
    if not pipe.startswith(r"\\.\pipe\hitty-preview-"):
        raise RuntimeError("Refusing to clean up an unknown endpoint")
    env = env | {"HC_SOCKET": pipe, "XDG_CONFIG_HOME": str(xdg), "XDG_STATE_HOME": str(state)}
    version = json.loads((root / "build.json").read_bytes())["core"]
    hc = root / "runtimes/herdr-core" / version / "herdr-core.exe"
    response = subprocess.run([hc, "server", "status", "--json"], env=env, timeout=15,
                              capture_output=True, creationflags=subprocess.CREATE_NO_WINDOW)
    if response.returncode and json.loads(response.stderr)["error"]["kind"] == "unavailable":
        return
    response.check_returncode()
    owner = gui.process_record(json.loads(response.stdout)["pid"])
    if Path(owner["ExecutablePath"]).resolve() != hc.resolve():
        raise RuntimeError("Refusing to stop a Core outside the test extraction")
    gui.run_json(hc, ["server", "stop", "--json"], env)


def exercise(archive, base, name, program, args, command, engine=None):
    folder = base / name
    project = folder / "测试 project"
    project.mkdir(parents=True)
    with zipfile.ZipFile(archive) as bundle:
        bundle.extractall(folder)
    root = folder / "Hitty-Preview"
    config = root / "data/config"
    config.mkdir(parents=True)
    settings = {"shell": {"program": program, "args": args}, "restore_session": False}
    if engine:
        settings["pane_engine"] = engine
    gui.write_json(config / "config.json", settings)
    env = gui.clean_environment() | {"PREVIEW_PROBE": "INHERITED", "HOME": str(folder),
                                     "USERPROFILE": str(folder)}

    def run(*argv, exe="hitty.exe"):
        return subprocess.check_output([root / "app" / exe, *argv], cwd=folder, env=env,
                                       timeout=30, encoding="utf8", creationflags=subprocess.CREATE_NO_WINDOW)

    print(name, flush=True)
    try:
        with (folder / "server.log").open("wb") as log:
            subprocess.run([root / "app/hitty.exe", "server", "start"], env=env, cwd=folder,
                           stdout=log, stderr=log, timeout=30, check=True,
                           creationflags=subprocess.CREATE_NO_WINDOW)
        run("new", str(project))
        panes = json.loads(run("pane", "ls", "--all", "--json"))["panes"]
        if len(panes) != 1:
            raise AssertionError(panes)
        pane = panes[0]
        if pane["runtime"]["engine"] != (engine or "herdr-core"):
            raise AssertionError(pane["runtime"])
        target = "%" + str(pane["pane"]).lstrip("%")
        if name == "cmder-wrapper":
            run("send", target, "hittyprobe", "--enter")
        run("send", target, command, "--enter")
        for _ in range(40):
            result = project / "probe.txt"
            if result.exists() and "INHERITED" in result.read_text(errors="replace"):
                if name == "cmder-wrapper":
                    screen = run("capture", target, "--plain").strip()
                    if "ALIAS_READY" not in (line.strip() for line in screen.splitlines()):
                        raise AssertionError(screen[-1000:])
                print("PASS", name, flush=True)
                return
            time.sleep(0.5)
        raise RuntimeError(run("capture", target, "--plain").strip()[-1200:])
    finally:
        run("--stop-daemon", exe="hitty-app.exe")
        cleanup_core(root, env)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archive", type=Path)
    parser.add_argument("--cmder", type=Path)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="preview-shell-") as tmp:
        check_shells(args, Path(tmp))


def check_shells(args, base):
    exercise(args.archive, base, "cmd", "cmd.exe", ["/d", "/k", "set SHELL_ARG=ok"],
             'if "%SHELL_ARG%"=="ok" echo %PREVIEW_PROBE%>probe.txt')
    exercise(args.archive, base, "powershell", "powershell.exe", ["-NoLogo", "-NoProfile"],
             "if ([Environment]::GetCommandLineArgs() -contains '-NoProfile') { Set-Content probe.txt $env:PREVIEW_PROBE -Encoding ascii }")
    if shutil.which("pwsh.exe"):
        exercise(args.archive, base, "pwsh", "pwsh.exe", ["-NoLogo", "-NoProfile"],
                 "Set-Content probe.txt $env:PREVIEW_PROBE -Encoding ascii")
    exercise(args.archive, base, "native", "cmd.exe", ["/d"],
             "echo %PREVIEW_PROBE%>probe.txt", engine="native")
    if args.cmder:
        launcher, _ = gui.prepare_cmder(args.cmder.resolve(), base / "cmder")
        with (base / "cmder/config/user_profile.cmd").open("ab") as profile:
            profile.write(b"\r\nset PREVIEW_PROFILE=ready\r\n")
        with (base / "cmder/config/user_aliases.cmd").open("ab") as aliases:
            aliases.write(b"\r\nhittyprobe=echo ALIAS_READY\r\n")
        exercise(args.archive, base, "cmder-wrapper", "cmd.exe", ["/k", str(launcher)],
                 "if defined PREVIEW_PROFILE echo %PREVIEW_PROBE%>probe.txt")


if __name__ == "__main__":
    main()
