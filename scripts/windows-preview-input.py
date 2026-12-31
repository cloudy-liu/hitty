"""Exercise real GPUI keyboard and paste handling in disposable Windows Preview copies.

Build the test-only app with portable-preview,markdown-visual-tests. The
release ZIP supplies the CLI, runtime and support files. Never ship the
instrumented app or run the driver against an in-use Preview directory.
"""
import argparse
import importlib.util
import json
from pathlib import Path
import shutil
import sys
import tempfile
import zipfile

ROOT = Path(__file__).resolve().parents[1]
spec = importlib.util.spec_from_file_location("gui", ROOT / "scripts/herdr-gui-acceptance.py")
gui = importlib.util.module_from_spec(spec)
spec.loader.exec_module(gui)


def check_input(driver, project):
    def assert_draft(seq, marker):
        driver.request("snapshot")
        if driver.pane()["prompt_seq"] != seq or marker.exists():
            raise AssertionError("The draft ran before Enter")

    def submit_once(marker, seq, expected):
        driver.request("key", "enter")
        driver.wait(lambda: driver.pane()["at_prompt"] and driver.pane()["prompt_seq"] > seq
                    and marker.exists() and len(marker.read_bytes().splitlines()) >= len(expected),
                    "complete buffered submission")
        # Wait for the next command to finish before checking for duplicates.
        driver.command(f"echo BARRIER_{marker.stem}", f"BARRIER_{marker.stem}")
        if marker.read_text(encoding="ascii").splitlines() != expected:
            raise AssertionError(f"Unexpected output in {marker.name}: {marker.read_bytes()!r}")

    record = driver.checkpoint("01-ready")
    if len(record["diagnostics"]["panes"]) != 1:
        raise AssertionError("Expected exactly one isolated CLI pane")
    driver.command("hitty-startup-fixture", "73421")
    marker = project / "cancel.txt"
    seq = driver.pane()["prompt_seq"]
    driver.request("text", "echo ONE>>cancel.txt")
    driver.request("key", "shift-enter")
    driver.request("text", "echo TWO>>cancel.txt")
    driver.checkpoint("02-draft")
    assert_draft(seq, marker)
    driver.request("key", "ctrl-c")
    driver.command("echo CANCELLED_OK", "CANCELLED_OK")
    if marker.exists():
        raise AssertionError("Ctrl+C executed the cancelled draft")

    marker = project / "submit.txt"
    seq = driver.pane()["prompt_seq"]
    driver.request("text", "echo ONE>>submit.txt")
    driver.request("key", "shift-enter")
    driver.request("text", "echo TWO>>submit.txt")
    assert_draft(seq, marker)
    submit_once(marker, seq, ["ONE", "TWO"])

    marker = project / "paste.txt"
    seq = driver.pane()["prompt_seq"]
    driver.request("paste", "echo THREE>>paste.txt\r\necho FOUR>>paste.txt")
    assert_draft(seq, marker)
    submit_once(marker, seq, ["THREE", "FOUR"])

    driver.request("paste", "echo GUI_PASTE_中文_73196")
    driver.request("key", "enter")
    driver.wait(lambda: "GUI_PASTE_中文_73196" in (line.strip() for line in
                driver.pane()["screen"].splitlines()), "Chinese paste output")
    driver.checkpoint("03-submitted")


def check_protocol(driver, project):
    shutil.copy2(ROOT / "scripts/windows-preview-vt-probe.py", project / "vt-probe.py")
    seq = driver.pane()["prompt_seq"]
    driver.request("text", f'"{sys.executable}" -I vt-probe.py')
    driver.request("key", "enter")
    driver.wait(lambda: "PREVIEW_VT_READY" in driver.pane()["screen"], "foreground VT probe")
    driver.request("key", "shift-enter")
    driver.request("paste", "ABC")
    driver.request("text", "!")
    record = project / "vt-input.bin"
    driver.wait(lambda: record.exists() and driver.pane()["at_prompt"]
                and driver.pane()["prompt_seq"] > seq, "VT probe exit", seconds=25)
    payload = record.read_bytes()
    if payload != b"\x1b[13;2u\x1b[200~ABC\x1b[201~!":
        raise AssertionError(f"Unexpected foreground input: {payload!r}")
    return payload.hex()


def exercise(args, engine, root):
    output = args.output / engine
    output.mkdir(parents=True, exist_ok=False)
    with zipfile.ZipFile(args.archive) as bundle:
        bundle.extractall(root)
    package = root / "Hitty-Preview"
    app = package / "app/hitty-app.exe"
    shutil.copy2(args.app, app)
    cli = package / "app/hitty.exe"
    build = json.loads((package / "build.json").read_bytes())
    hc = package / "runtimes/herdr-core" / build["core"] / "herdr-core.exe"
    config = package / "data/config"
    config.mkdir(parents=True)
    project = root / "project"
    project.mkdir()
    launcher, sources = gui.prepare_cmder(args.cmder.resolve(), root / "cmder")
    with (root / "cmder/config/user_aliases.cmd").open("ab") as aliases:
        aliases.write(b"\r\nhitty-startup-fixture=set /a 73000+421\r\n")
    gui.write_json(config / "config.json", {
        "pane_engine": engine, "shell": {"program": "cmd.exe", "args": ["/k", str(launcher)]},
        "prompt_editor": True, "restore_session": False, "show_tray_icon": False,
        "theme_follow_system": False, "theme_preset": "dark", "cursor_blink": False,
        "gui_language": "en",
    })
    (config / "terminal-startup-fixture").touch()
    env = gui.clean_environment() | {
        "HOME": str(root), "USERPROFILE": str(root),
        "HITTY_CONFIG_DIR": str(config), "HITTY_HC_BIN": str(hc),
        "XDG_STATE_HOME": str(package / "data/state"),
        "XDG_CONFIG_HOME": str(package / "data/runtime-config"),
    }
    driver = gui.Driver(app, cli, root, output, env)
    result = {"engine": engine, "archive": build, "instrumented_app": gui.build_record(app),
              "cmder_hashes": sources, "ime": "not requested"}
    try:
        driver.start(project)
        check_input(driver, project)
        result["vt_input_hex"] = check_protocol(driver, project)
        if args.native_ime:
            ime_spec = importlib.util.spec_from_file_location("ime", ROOT / "scripts/herdr-gui-ime.py")
            ime = importlib.util.module_from_spec(ime_spec)
            ime_spec.loader.exec_module(ime)
            result["ime"] = ime.run(driver, move_pointer=False)
        result.update(status="passed", checks=["Shift+Enter holds the draft", "Ctrl+C cancels",
                      "Enter submits each line exactly once", "CRLF paste", "Chinese paste",
                      "Kitty Shift+Enter", "bracketed paste"])
    except Exception as error:
        result.update(status="failed", error=str(error))
        for name in ("native.log", "result.json"):
            if (root / name).exists():
                shutil.copy2(root / name, output / name)
        raise
    finally:
        gui.write_json(output / "summary.json", result)
        driver.close()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for flag in ("archive", "app", "cmder", "output"):
        parser.add_argument(f"--{flag}", type=Path, required=True)
    parser.add_argument("--engine", choices=["native", "herdr-core"])
    parser.add_argument("--native-ime", action="store_true",
                        help="Use the installed Chinese IME in the focused test window")
    args = parser.parse_args()
    if not __debug__:
        parser.error("Run without -O so driver ownership checks remain enabled")
    (ROOT / "target").mkdir(exist_ok=True)
    for engine in [args.engine] if args.engine else ["native", "herdr-core"]:
        with tempfile.TemporaryDirectory(prefix="preview-input-", dir=ROOT / "target") as temp:
            exercise(args, engine, Path(temp))
        print("PASS", engine, flush=True)


if __name__ == "__main__":
    main()
