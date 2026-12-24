"""Drive a private Windows profile through the real Hitty application and CLI.

The fixture JSON supplies agent_root, agent_home, agent_profile, agent_project,
and root (the isolated hc fixture). Provider credentials must already exist in
the private home. This script never copies provider credentials or approves an
interactive prompt. Inspect setup and permission screens between CLI actions.

Put options before the action, for example:
  python scripts/real-agent-acceptance.py --fixture private.json prepare
  python scripts/real-agent-acceptance.py --fixture private.json launch
  python scripts/real-agent-acceptance.py --fixture private.json --record panes cli pane ls --json
"""

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import struct
import subprocess
import sys
import time
import tomllib


class Fixture:
    def __init__(self, path):
        self.meta = json.loads(path.read_text(encoding="utf-8-sig"))
        self.root = Path(self.meta["agent_root"]).resolve()
        self.home = self.owned(self.meta["agent_home"])
        self.profile = self.owned(self.meta["agent_profile"])
        self.project = self.owned(self.meta["agent_project"])
        self.bin = self.root / "bin"
        self.evidence = self.root / "evidence"
        self.marker = self.root / ".hitty-live-acceptance-owned"
        self.shim = Path(self.meta["root"]) / "hc-lifecycle-isolated.exe"
        self.flags = {"creationflags": subprocess.CREATE_NO_WINDOW}

    def owned(self, path):
        resolved = Path(path).resolve()
        if resolved == self.root or not resolved.is_relative_to(self.root):
            raise ValueError("Fixture path must be below its private agent root")
        return resolved

    def environment(self, caller=None):
        omitted = {"HC_SESSION", "HC_SOCKET", "HC_TERMINAL_ID", "CODEX_THREAD_ID",
                   "CODEX_SESSION_ID", "CODEX_DAEMON_SHUTDOWN_SOCKET", "CLAUDECODE",
                   "CLAUDE_CODE_ENTRYPOINT", "CLAUDE_CODE_SAFE_MODE"}
        env = {key: value for key, value in os.environ.items()
               if key != "HITTY" and not key.startswith("HITTY_") and key not in omitted}
        env["PATH"] = os.pathsep.join([str(self.bin), *[
            value for value in env.get("PATH", "").split(os.pathsep)
            if "hitty-agent-bin" not in value.lower()]])
        env.update(HITTY_CONFIG_DIR=str(self.profile), HITTY_DATA_DIR=str(self.profile),
                   HITTY_PANE_ENGINE="herdr-core", HITTY_HC_BIN=str(self.shim),
                   USERPROFILE=str(self.home), HOME=str(self.home),
                   APPDATA=str(self.home / "roaming"), LOCALAPPDATA=str(self.home / "local"),
                   CODEX_HOME=str(self.home / ".codex"), CLAUDE_CONFIG_DIR=str(self.home / ".claude"),
                   XDG_CONFIG_HOME=str(Path(self.meta["root"]) / "core-config"),
                   XDG_STATE_HOME=str(Path(self.meta["root"]) / "core-state"),
                   TEMP=str(self.root / "tmp"), TMP=str(self.root / "tmp"),
                   TMPDIR=str(self.root / "tmp"), CARGO_TARGET_DIR=str(self.root / "cargo-target"))
        if caller is not None:
            env["HITTY_PANE"] = str(caller)
        return env

    def prepare(self):
        assert self.shim.is_file(), "Use the private sender-identity-preserving hc shim"
        assert all((self.bin / name).is_file()
                   for name in ("hitty.exe", "hitty-app.exe", "hitty-server.exe"))
        assert (self.home / ".claude/settings.json").is_file()
        assert (self.home / ".codex/config.toml").is_file()
        assert not (self.root / "application-pid.json").exists(), "Profile has already launched"
        for directory in (self.profile, self.evidence, self.project, self.root / "tmp"):
            directory.mkdir(parents=True, exist_ok=True)
        hooks = self.install_hooks()
        env = self.environment()
        settings = {"check_for_updates": False, "auto_download_updates": False,
                    "show_tray_icon": False, "install_cli_on_path": False,
                    "restore_session": True, "restore_agent_sessions": False,
                    "pane_engine": "herdr-core", "gui_language": "en",
                    "shell": {"program": "cmd.exe", "args": ["/d", "/k"]},
                    "env": {key: env[key] for key in ("USERPROFILE", "HOME", "APPDATA", "LOCALAPPDATA",
                             "CODEX_HOME", "CLAUDE_CONFIG_DIR", "XDG_CONFIG_HOME", "XDG_STATE_HOME",
                             "TEMP", "TMP", "TMPDIR", "CARGO_TARGET_DIR")}}
        (self.profile / "config.json").write_text(json.dumps(settings, indent=2) + "\n", encoding="utf-8")
        (self.profile / "window.json").write_text(json.dumps({"x": 80, "y": 80, "width": 1150,
                                                              "height": 750}) + "\n", encoding="utf-8")
        self.marker.write_text("issue 23 private agents\n", encoding="utf-8")
        return {"prepared": str(self.root), "hooks": hooks}

    def install_hooks(self):
        # Shell startup can prepend the installed Hitty to PATH. Name this
        # immutable fixture binary explicitly, including for trusted hooks.
        executable = (self.bin / "hitty-app.exe").as_posix()
        if not re.fullmatch(r"[A-Za-z]:/[A-Za-z0-9_./-]+", executable):
            raise ValueError("Use a fixture path without spaces or shell metacharacters")
        events = {
            "claude": {"SessionStart": "session-start", "UserPromptSubmit": "prompt-submit",
                       "PermissionRequest": "permission-request", "Notification": "notification",
                       "PostToolUse": "tool-complete", "Stop": "stop", "SessionEnd": "session-end"},
            "codex": {"SessionStart": "session-start", "UserPromptSubmit": "prompt-submit", "Stop": "stop"},
        }
        for agent, mapping in events.items():
            config = self.home / (".claude/settings.json" if agent == "claude" else ".codex/hooks.json")
            data = json.loads(config.read_text(encoding="utf-8")) if config.exists() else {}
            data["hooks"] = {event: [{"hooks": [{"type": "command", "command":
                             f"{executable} agent-hook {agent} {hook}"}]}]
                             for event, hook in mapping.items()}
            config.write_text(json.dumps(data, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
        return {"executable": executable,
                "sha256": hashlib.sha256(Path(executable).read_bytes()).hexdigest(),
                "events": {key: len(value) for key, value in events.items()}}

    def launch(self):
        with (self.root / "application.log").open("ab") as log:
            child = subprocess.Popen([str(self.bin / "hitty-app.exe"), "--config-dir", str(self.profile)],
                                     env=self.environment(), cwd=self.project, stdout=log, stderr=log,
                                     **self.flags)
        result = {"pid": child.pid, "profile": str(self.profile)}
        (self.root / "application-pid.json").write_text(json.dumps(result) + "\n", encoding="utf-8")
        return result

    def run(self, arguments, timeout=30, caller=None, core=False):
        started = time.monotonic()
        program = self.shim if core else self.bin / "hitty.exe"
        result = subprocess.run([str(program), *arguments], env=self.environment(caller), cwd=self.project,
                                capture_output=True, text=True, encoding="utf-8", errors="replace",
                                timeout=timeout, **self.flags)
        return {"arguments": arguments, "exit_code": result.returncode,
                "elapsed_seconds": round(time.monotonic() - started, 3),
                "stdout": self.redact(result.stdout), "stderr": self.redact(result.stderr)}

    def redact(self, text):
        # First-run auth diagnostics must not expose copied provider secrets in
        # a receipt. Read only the private copies; never log their contents.
        claude = self.home / ".claude/settings.json"
        codex = self.home / ".codex/config.toml"
        secrets = []
        if claude.exists():
            env = json.loads(claude.read_text(encoding="utf-8")).get("env", {})
            secrets.extend(value for key, value in env.items()
                           if "TOKEN" in key.upper() or "API_KEY" in key.upper())
        if codex.exists():
            data = tomllib.loads(codex.read_text(encoding="utf-8"))
            for provider in data.get("model_providers", {}).values():
                secrets.extend(value for key, value in provider.items()
                               if "token" in key or "api_key" in key)
        for secret in secrets:
            if isinstance(secret, str) and len(secret) >= 8:
                text = text.replace(secret, "[private provider credential]")
        return text

    def facts(self):
        machine = json.loads((self.profile / "machine.json").read_text(encoding="utf-8"))
        return [{key: pane[key] for key in ("id", "live", "runtime", "agent", "title", "pid")
                 if key in pane} for pane in machine.get("panes", [])]

    def capture(self, name):
        assert name and Path(name).name == name
        pid = json.loads((self.root / "application-pid.json").read_text(encoding="utf-8"))["pid"]
        script = Path(__file__).resolve().with_name("capture-native-window.ps1")
        output = self.evidence / (name + ".png")
        result = subprocess.run(["powershell.exe", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File",
                                 str(script), "-ProcId", str(pid), "-Out", str(output)],
                                env=self.environment(), capture_output=True, text=True, check=True,
                                timeout=30, **self.flags)
        width, height = struct.unpack(">II", output.read_bytes()[16:24])
        if min(width, height) < 200:
            raise RuntimeError("The captured window is minimized; restore the owned window and retry")
        return {"image": str(output), "width": width, "height": height,
                "capture": result.stdout.strip()}


def main():
    sys.stdout.reconfigure(encoding="utf-8")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--fixture", type=Path, required=True)
    parser.add_argument("--timeout", type=int, default=30)
    parser.add_argument("--caller", type=int)
    parser.add_argument("--record")
    parser.add_argument("--summary", action="store_true",
                        help="Print reply metadata instead of the entire recorded answer")
    parser.add_argument("--message-file", type=Path,
                        help="Replace the literal @message argument with this UTF-8 file")
    parser.add_argument("action", choices=("prepare", "hooks", "launch", "cli", "facts", "hc", "capture"))
    parser.add_argument("arguments", nargs=argparse.REMAINDER)
    args = parser.parse_args()
    fixture = Fixture(args.fixture)
    values = args.arguments[1:] if args.arguments[:1] == ["--"] else args.arguments
    if args.message_file:
        assert values.count("@message") == 1
        values = [args.message_file.read_text(encoding="utf-8") if item == "@message" else item
                  for item in values]
    if args.action == "prepare":
        receipt = fixture.prepare()
    else:
        assert fixture.marker.is_file(), "Prepare the private fixture first"
        if args.action == "hooks":
            receipt = fixture.install_hooks()
        elif args.action == "launch":
            receipt = fixture.launch()
        elif args.action == "facts":
            receipt = fixture.facts()
        elif args.action == "capture":
            receipt = fixture.capture(args.record)
        else:
            receipt = fixture.run(values, args.timeout, args.caller, core=args.action == "hc")
    if args.record:
        assert Path(args.record).name == args.record
        (fixture.evidence / (args.record + ".json")).write_text(
            json.dumps(receipt, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    displayed = receipt
    if args.summary and isinstance(receipt, dict) and "stdout" in receipt:
        try:
            result = json.loads(receipt["stdout"])
        except ValueError:
            result = {"output": receipt["stdout"]}
        if isinstance(result, dict):
            for field in ("reply", "sent", "output"):
                if isinstance(result.get(field), str):
                    value = result.pop(field).encode("utf-8")
                    result[field + "_bytes"] = len(value)
                    result[field + "_sha256"] = hashlib.sha256(value).hexdigest()
        displayed = {"exit_code": receipt["exit_code"], "elapsed_seconds": receipt["elapsed_seconds"],
                     "result": result, "stderr": receipt["stderr"]}
    print(json.dumps(displayed, ensure_ascii=False, indent=2))
    raise SystemExit(receipt.get("exit_code", 0) if isinstance(receipt, dict) else 0)


if __name__ == "__main__":
    main()
