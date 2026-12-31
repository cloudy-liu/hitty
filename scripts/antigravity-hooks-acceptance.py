"""Exercise Antigravity (agy) status hooks on Windows with isolated user data.

Run with --bin-dir <build dir containing hitty-app.exe and hitty.exe> --output <dir>.
Requires an installed, signed-in agy (--agy-exe or %LOCALAPPDATA%/agy/bin/agy.exe).
--hooks none --expect-missing records the hookless screen-only baseline behavior
without claiming the fixed pass. Both runs still install a separate probe group so
the real agy hook payloads (SessionStart, PreInvocation, Stop.fullyIdle) are recorded.
"""
import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time

CREATE_NO_WINDOW = 0x08000000

PROBE_SCRIPT = '''
import json
import sys
import time

out_path = sys.argv[1]
data = sys.stdin.buffer.read()
try:
    payload = json.loads(data.decode("utf-8-sig"))
except Exception:
    payload = {"_raw": data.decode("utf-8", "replace")[:500]}

rec = {"ts": time.time(), "payload": payload}
with open(out_path, "a", encoding="utf-8") as f:
    f.write(json.dumps(rec, ensure_ascii=False) + "\\n")

sys.stdout.write("{}\\n")
sys.stdout.flush()
'''


def parse_args():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin-dir", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--hooks", choices=("installed", "none"), default="installed")
    parser.add_argument("--swarm", action="store_true", help="Exercise two real Swarm workers instead of a single background command")
    parser.add_argument("--expect-missing", action="store_true")
    parser.add_argument("--agy-exe", type=Path, default=None)
    parser.add_argument("--scratch-dir", type=Path, default=Path(tempfile.gettempdir()))
    parser.add_argument("--keep-scratch", action="store_true")
    return parser.parse_args()


def working_until_idle(samples):
    started = False
    for sample in samples:
        if True in sample["stops_fullyIdle"]:
            return started
        if sample["hook"] == "working":
            started = True
        elif started or False in sample["stops_fullyIdle"]:
            return False
    return False


def main():
    args = parse_args()
    repo = Path(__file__).resolve().parents[1]
    capture_ps1 = repo / "scripts" / "capture-native-window.ps1"
    bin_dir = args.bin_dir.resolve()
    app_bin = bin_dir / "hitty-app.exe"
    cli_bin = bin_dir / "hitty.exe"
    for p in (app_bin, cli_bin, capture_ps1):
        if not p.is_file():
            raise SystemExit(f"required file not found: {p}")

    real_home = Path(os.environ["USERPROFILE"])
    agy_exe = args.agy_exe or (real_home / "AppData" / "Local" / "agy" / "bin" / "agy.exe")
    if not agy_exe.is_file():
        raise SystemExit(f"agy executable not found: {agy_exe}")

    out_dir = args.output.resolve()
    out_dir.mkdir(parents=True, exist_ok=True)
    label = f"hooks-{args.hooks}"

    root = Path(tempfile.mkdtemp(prefix=f"agy-hook-{args.hooks}-", dir=args.scratch_dir))
    profile = root / "hitty-profile"
    home = root / "home"
    project = root / "project"
    for p in (profile, home, project, home / "roaming", home / "local"):
        p.mkdir(parents=True, exist_ok=True)

    real_gem = real_home / ".gemini"
    test_gem = home / ".gemini"
    (test_gem / "antigravity-cli" / "cache").mkdir(parents=True, exist_ok=True)
    (test_gem / "config").mkdir(parents=True, exist_ok=True)
    (test_gem / "antigravity-cli" / "cache" / "onboarding.json").write_text(
        json.dumps({
            "consumerOnboardingComplete": True,
            "enterpriseOnboardingComplete": True,
            "onboardingComplete": True,
        }),
        encoding="utf-8",
    )
    for name in ("oauth_creds.json", "google_accounts.json", "installation_id"):
        src = real_gem / name
        if src.exists():
            shutil.copy2(src, test_gem / name)

    (test_gem / "settings.json").write_text(
        json.dumps({"mcpServers": {}, "selectedAuthType": "oauth-personal", "theme": "Atom One"}),
        encoding="utf-8",
    )
    (test_gem / "antigravity-cli" / "settings.json").write_text(
        json.dumps({
            "altScreenMode": "always",
            "theme": "Atom One",
            "mcpServers": {},
            "toolPermission": "always-proceed",
            "permissions": {"allow": ["command(*)", "mcp(*)", "read_url(*)"]},
            "trustedWorkspaces": [str(project), str(project).replace("\\", "/")],
        }),
        encoding="utf-8",
    )
    (test_gem / "config" / "config.json").write_text("{}", encoding="utf-8")
    (test_gem / "config" / "mcp_config.json").write_text("{}", encoding="utf-8")

    probe_py = root / "probe.py"
    probe_py.write_text(PROBE_SCRIPT, encoding="utf-8")
    events_file = root / "hook-events.jsonl"

    def hook_cmd(exe, event):
        which_hitty = shutil.which(exe.name)
        if which_hitty:
            try:
                if os.path.samefile(which_hitty, exe):
                    return f"{exe.name} agent-hook antigravity {event}"
            except OSError:
                pass
        return f'"{exe}" agent-hook antigravity {event}'

    # Trailing --probe prevents cmd /c from stripping outer quotes when paths contain spaces.
    probe_entries = [
        {"type": "command", "command": f'"{sys.executable}" -I "{probe_py}" "{events_file}" --probe', "timeout": 15}
    ]
    hooks_cfg = {
        "probe": {
            "enabled": True,
            "SessionStart": probe_entries,
            "PreInvocation": probe_entries,
            "Stop": probe_entries,
        }
    }
    if args.hooks == "installed":
        hooks_cfg["hitty"] = {
            "enabled": True,
            "SessionStart": [{"type": "command", "command": hook_cmd(cli_bin, "session-start"), "timeout": 5}],
            "PreInvocation": [{"type": "command", "command": hook_cmd(cli_bin, "prompt-submit"), "timeout": 5}],
            "Stop": [{"type": "command", "command": hook_cmd(cli_bin, "stop"), "timeout": 5}],
        }
    (test_gem / "config" / "hooks.json").write_text(json.dumps(hooks_cfg, indent=2), encoding="utf-8")

    isolated_env = {
        "USERPROFILE": str(home),
        "HOME": str(home),
        "APPDATA": str(home / "roaming"),
        "LOCALAPPDATA": str(home / "local"),
    }
    (profile / "config.json").write_text(
        json.dumps({
            "check_for_updates": False,
            "auto_download_updates": False,
            "show_tray_icon": False,
            "install_cli_on_path": False,
            "restore_session": False,
            "sidebar_width": 320,
            "gui_language": "en",
            "theme_follow_system": False,
            "theme_preset": "dark",
            "shell": {"program": "cmd.exe", "args": ["/d", "/k"]},
            "env": isolated_env,
        }),
        encoding="utf-8",
    )
    (profile / "window.json").write_text(
        json.dumps({"x": 60, "y": 60, "width": 1180, "height": 760}),
        encoding="utf-8",
    )

    base_env = {k: v for k, v in os.environ.items() if k.upper() != "HITTY" and not k.upper().startswith("HITTY_")}
    run_env = {**base_env, **isolated_env, "HITTY_CONFIG_DIR": str(profile), "HITTY_DATA_DIR": str(profile)}

    def current_agy_pids():
        p = subprocess.run(
            ["powershell", "-NoProfile", "-Command",
             "(Get-CimInstance Win32_Process -Filter \"Name='agy.exe'\").ProcessId -join ','"],
            capture_output=True, text=True, timeout=15, creationflags=CREATE_NO_WINDOW,
        )
        return {int(x) for x in (p.stdout or "").strip().split(",") if x.strip().isdigit()}

    pre_agy_pids = current_agy_pids()
    app_proc = subprocess.Popen(
        [str(app_bin), "--config-dir", str(profile)],
        env=run_env, cwd=str(project), creationflags=CREATE_NO_WINDOW,
    )

    def cli(*args_list, timeout=20):
        p = subprocess.run(
            [str(cli_bin), *[str(a) for a in args_list]],
            env=run_env, capture_output=True, text=True,
            encoding="utf-8", errors="replace", timeout=timeout,
            creationflags=CREATE_NO_WINDOW,
        )
        return p.stdout if p.returncode == 0 else ""

    def read_events():
        if not events_file.exists():
            return []
        out = []
        for line in events_file.read_text(encoding="utf-8", errors="replace").splitlines():
            try:
                out.append(json.loads(line))
            except Exception:
                pass
        return out

    def hook_status(pane):
        try:
            data = json.loads(cli("--json", "agents") or "{}")
        except Exception:
            return None
        for s in data.get("agents", []):
            if s.get("pane_id") == pane:
                st = s.get("state", {})
                return {
                    "status": st.get("status"),
                    "session_id": st.get("session_id"),
                    "rich": st.get("rich"),
                    "agent": s.get("agent"),
                }
        return None

    def machine_pane(pane):
        mf = profile / "machine.json"
        if not mf.exists():
            return {}
        try:
            m = json.loads(mf.read_text(encoding="utf-8", errors="replace"))
        except Exception:
            return {}
        for p in m.get("panes", []):
            if p.get("id") == pane:
                return p
        return {}

    def capture_plain(pane):
        return cli("capture", f"%{pane}", "--plain")

    def tidy_titles(pane):
        try:
            data = json.loads(cli("pane", "ls", "--json") or "{}")
            for p in data.get("panes", []):
                if p.get("pane") == pane:
                    cli("ws", "rename", str(p.get("workspace")), "agy-demo")
                    cli("tab", "rename", "@" + str(p.get("tab")).lstrip("@"), "Antigravity")
                    break
        except Exception:
            pass

    def screenshot(name, pane):
        tidy_titles(pane)
        png = out_dir / f"{label}-{name}.png"
        subprocess.run(
            ["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass",
             "-File", str(capture_ps1), "-ProcId", str(app_proc.pid),
             "-Out", str(png), "-SettleMs", "800"],
            capture_output=True, text=True, timeout=30,
        )
        return str(png) if png.exists() else None

    result = {
        "label": label,
        "hooks": args.hooks,
        "root": str(root),
        "cli_version": cli("--version").strip(),
    }
    t0 = time.time()
    pane_id = None
    try:
        end = time.monotonic() + 60
        while time.monotonic() < end and pane_id is None:
            try:
                panes = json.loads(cli("pane", "ls", "--json") or "{}").get("panes", [])
            except Exception:
                panes = []
            live = [p["pane"] for p in panes if p.get("live")]
            if live:
                pane_id = live[0]
                break
            time.sleep(0.4)
        if pane_id is None:
            raise RuntimeError("no live pane appeared")
        result["pane"] = pane_id

        flags = "" if args.swarm else "--dangerously-skip-permissions"
        agy_cmd = f'"{agy_exe}" --no-server {flags} --log-file agy.log'
        result["agy_log_path"] = str(project / "agy.log")
        cli("send", f"%{pane_id}", agy_cmd)
        time.sleep(0.8)
        cli("send", f"%{pane_id}", "--enter")

        end = time.monotonic() + 120
        ready = False
        while time.monotonic() < end:
            text = capture_plain(pane_id)
            if "trust the contents of this project" in text.lower():
                cli("send", f"%{pane_id}", "--enter")
                time.sleep(2)
                continue
            if "? for shortcuts" in text:
                ready = True
                break
            time.sleep(1.0)
        result["agy_ready"] = ready
        tidy_titles(pane_id)
        try:
            result["doctor_hooks"] = json.loads(cli("doctor", "--json") or "{}").get("hooks")
        except Exception as e:
            result["doctor_hooks_error"] = str(e)
        if not ready:
            result["ready_screen"] = capture_plain(pane_id)[-2000:]
            raise RuntimeError("agy did not become ready")

        # Scenario 1: plain turn without tools must reach Done and scroll the
        # startup banner (containing the signed-in account email) off screen.
        ev_before = len(read_events())
        cli("send", f"%{pane_id}", "Reply with exactly 8 lines numbered 1 through 8, each reading PONG <n>. Do not call any tools.")
        time.sleep(0.9)
        cli("send", f"%{pane_id}", "--enter")
        simple_done = False
        end = time.monotonic() + 90
        while time.monotonic() < end:
            hs = hook_status(pane_id)
            stops = [
                e for e in read_events()[ev_before:]
                if e["payload"].get("hookEventName") == "Stop" and e["payload"].get("fullyIdle") is not False
            ]
            if stops and (hs is None or hs.get("status") == "done" or args.hooks == "none"):
                time.sleep(1.5)
                simple_done = True
                break
            time.sleep(0.5)
        result["simple"] = {
            "done": simple_done,
            "hook": hook_status(pane_id),
            "screenshot": screenshot("simple-done", pane_id),
        }

        # Scenario 2: non-daemon background command outlives the main execution loop.
        ev_before_bg = len(read_events())
        bg_prompt = (
            "Call run_command with CommandLine exactly: "
            "powershell -NoProfile -Command \"Start-Sleep -Seconds 35; Write-Output BG_DONE\" "
            "and WaitMsBeforeAsync set to 500 so it is sent to the background. "
            "After it is backgrounded, do NOT call manage_task or poll its status; just reply "
            "with a short message containing BG_STARTED and end your turn."
        )
        if args.swarm:
            (project / "sample.txt").write_text("RED=19 BLUE=27 GREEN=35", encoding="utf-8")
            bg_prompt = (
                "/swarm Use the actual Swarm tool to start two parallel workers in this empty test "
                "project. Worker A reads sample.txt and reports RED. Worker B must first run "
                "powershell -NoProfile -Command Start-Sleep -Seconds 25 once as a foreground command, "
                "then read sample.txt and report BLUE. No edits, no network. Coordinator must use "
                "SwarmWait until both finish. Then report their sum as FINAL SUM and stop. No extra "
                "workers."
            )
        cli("send", f"%{pane_id}", bg_prompt)
        time.sleep(0.9)
        cli("send", f"%{pane_id}", "--enter")
        sent_bg = time.time()

        samples = []
        non_idle_stop_ts = None
        fully_idle_stop_ts = None
        last_stop_ts = None
        bg_shot = None
        quiet_hooks = True
        end = time.monotonic() + (300 if args.swarm else 180)
        while time.monotonic() < end:
            now = time.time()
            hs = hook_status(pane_id)
            stops = [
                e for e in read_events()[ev_before_bg:]
                if e["payload"].get("hookEventName") == "Stop"
                and (not args.swarm or e["payload"].get("rootConversationId") == e["payload"].get("conversationId"))
            ]
            if stops:
                last_stop_ts = stops[-1]["ts"]
            for s in stops:
                fi = s["payload"].get("fullyIdle")
                if fi is False and non_idle_stop_ts is None:
                    non_idle_stop_ts = s["ts"]
                if fi is True and non_idle_stop_ts is not None:
                    fully_idle_stop_ts = s["ts"]
            last_act = machine_pane(pane_id).get("last_agent_activity")
            samples.append({
                "dt": round(now - sent_bg, 2),
                "hook": (hs or {}).get("status"),
                "last_activity_kind": (last_act or {}).get("kind"),
                "stops_fullyIdle": [s["payload"].get("fullyIdle") for s in stops],
            })
            if args.swarm:
                screen = capture_plain(pane_id)
                quiet_hooks = quiet_hooks and bool(screen) and "hitty://" not in screen and "{}" not in screen
                footer = screen[-420:]
                capture_running = "1 subagent" in footer and "? for shortcuts" in footer
            else:
                capture_running = non_idle_stop_ts is not None and now - non_idle_stop_ts < 20
            if capture_running and bg_shot is None:
                time.sleep(2.0)
                bg_shot = screenshot("bg-running", pane_id)
                result["bg_running"] = {
                    "hook": hook_status(pane_id),
                    "last_activity": machine_pane(pane_id).get("last_agent_activity"),
                    "screen_tail": capture_plain(pane_id)[-1200:],
                }
            if fully_idle_stop_ts is not None and now - fully_idle_stop_ts > 3:
                break
            if non_idle_stop_ts is None and last_stop_ts is not None and now - last_stop_ts > 12:
                time.sleep(1.0)
                bg_shot = screenshot("bg-running", pane_id)
                break
            time.sleep(0.6)

        non_idle_dt = next(
            (s["dt"] for s in samples if False in (s["stops_fullyIdle"] or [])),
            None,
        )
        premature_after = [
            s for s in samples
            if non_idle_dt is not None
            and s["dt"] >= non_idle_dt
            and s["stops_fullyIdle"]
            and s["stops_fullyIdle"][-1] is False
            and s["last_activity_kind"] == "turn_finished"
        ]
        result["background_command"] = {
            "non_idle_stop_dt": non_idle_dt,
            "non_idle_stop_ts": non_idle_stop_ts,
            "fully_idle_stop_ts": fully_idle_stop_ts,
            "premature_turn_finished_after_non_idle_stop": len(premature_after),
            "screenshot_running": bg_shot,
            "final_hook": hook_status(pane_id),
            "screenshot_end": screenshot("bg-finished", pane_id),
            "samples": samples[::2],
        }
        result["probe_events"] = [
            {
                "dt": round(e["ts"] - t0, 2),
                "event": e["payload"].get("hookEventName"),
                "invocationNum": e["payload"].get("invocationNum"),
                "fullyIdle": e["payload"].get("fullyIdle"),
                "terminationReason": e["payload"].get("terminationReason"),
            }
            for e in read_events()
        ]

        bg = result["background_command"]
        doctor_hooks = result.get("doctor_hooks") or {}
        checks = {
            "agy_ready": ready,
            "background_non_idle_stop_seen": non_idle_stop_ts is not None,
            "background_fully_idle_stop_seen": fully_idle_stop_ts is not None,
        }
        if args.swarm:
            checks["swarm_worker_at_prompt"] = bool(result.get("bg_running"))
            final_screen = capture_plain(pane_id)
            _, marker, answer = final_screen.rpartition("FINAL SUM")
            checks["swarm_result"] = bool(marker) and "46" in answer
            checks["quiet_hooks"] = quiet_hooks and "hitty://" not in final_screen and "{}" not in final_screen
            if args.hooks == "installed":
                # Ignore the warm-up result until the first Working sample.
                checks["working_until_idle"] = working_until_idle(samples)
                checks["swarm_done"] = (bg["final_hook"] or {}).get("status") == "done"
        if args.expect_missing:
            checks["baseline_reports_premature_turn_finished"] = len(premature_after) > 0
        else:
            checks["no_premature_done_while_background_running"] = (
                non_idle_stop_ts is not None and len(premature_after) == 0
            )
        if args.hooks == "installed" and not args.expect_missing:
            checks.update({
                "doctor_reports_antigravity_installed": "antigravity" in (doctor_hooks.get("installed") or []),
                "simple_turn_hook_done": result["simple"]["done"] and (result["simple"]["hook"] or {}).get("status") == "done",
                "bg_running_hook_working": (bg and (result.get("bg_running", {}).get("hook") or {}).get("status") == "working"),
            })
        result["checks"] = checks
        result["passed"] = all(checks.values())
    finally:
        try:
            subprocess.run(
                [str(app_bin), "--config-dir", str(profile), "--stop-daemon"],
                env=run_env, capture_output=True, timeout=15, creationflags=CREATE_NO_WINDOW,
            )
        except Exception:
            pass
        try:
            subprocess.run(
                ["taskkill", "/PID", str(app_proc.pid), "/T", "/F"],
                capture_output=True, timeout=15, creationflags=CREATE_NO_WINDOW,
            )
        except Exception:
            pass
        keep = ",".join(str(pid) for pid in pre_agy_pids) or "0"
        ps = (
            "Get-CimInstance Win32_Process -Filter \"Name='agy.exe'\" | "
            f"Where-Object {{ ('{keep}'.Split(',') -notcontains [string]$_.ProcessId) -and $_.CommandLine -like '*--log-file agy.log*' }} | "
            "ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }"
        )
        subprocess.run(["powershell", "-NoProfile", "-Command", ps], capture_output=True, timeout=20)
        agy_log = project / "agy.log"
        if agy_log.is_file():
            try:
                shutil.copy2(agy_log, out_dir / f"{label}-agy.log")
            except OSError:
                pass
        for name in ("oauth_creds.json", "google_accounts.json", "installation_id"):
            try:
                (test_gem / name).unlink(missing_ok=True)
            except OSError:
                pass
        if not args.keep_scratch:
            shutil.rmtree(root, ignore_errors=True)
        (out_dir / f"{label}-result.json").write_text(
            json.dumps(result, ensure_ascii=False, indent=2), encoding="utf-8"
        )

    print(json.dumps({
        "label": label,
        "passed": result.get("passed"),
        "checks": result.get("checks"),
        "premature_turn_finished_samples": result.get("background_command", {}).get("premature_turn_finished_after_non_idle_stop"),
        "cli_version": result.get("cli_version"),
    }, ensure_ascii=False))
    return 0 if result.get("passed") else 1


if __name__ == "__main__":
    sys.exit(main())
