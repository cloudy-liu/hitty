"""Exercise real Windows Codex resume with an isolated, local mock provider.

Run with --bin-dir <workspace debug/release directory>. Requires installed Codex.
--expect-missing records the released baseline failure without claiming a pass.
--abrupt kills the isolated daemon tree instead of asking it to stop.
--crash-after-reply skips the wait for the final ID before killing the daemon.
"""
import argparse
import csv
import http.server
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import threading
import time

args = argparse.ArgumentParser(description=__doc__)
args.add_argument("--bin-dir", type=Path, required=True)
args.add_argument("--output", type=Path, required=True)
args.add_argument("--expect-missing", action="store_true")
args.add_argument("--abrupt", action="store_true")
args.add_argument("--crash-after-reply", action="store_true")
args.add_argument("--split", action="store_true", help="Put both Codex clients in one split tab")
args.add_argument("--shell", choices=("cmd", "powershell"), default="cmd")
args.add_argument("--scratch-dir", type=Path, default=Path(tempfile.gettempdir()))
options = args.parse_args()
if options.crash_after_reply and (not options.abrupt or options.expect_missing):
    args.error("--crash-after-reply requires --abrupt and a normal restore check")
repo = Path(__file__).resolve().parents[1]
binaries = options.bin_dir.resolve()
root = Path(tempfile.mkdtemp(prefix="hc-", dir=options.scratch_dir))
evidence = options.output.resolve()
evidence.mkdir(parents=True, exist_ok=True)
(evidence/"result.json").unlink(missing_ok=True)
profile=root/"hitty"
home=root/"home"
codex_home=root/"codex-home"
project=root/"project"
for p in (profile,home,codex_home,project): p.mkdir()
env={k:v for k,v in os.environ.items() if k!="HITTY" and not k.startswith("HITTY_") and k not in ("CODEX_THREAD_ID","CODEX_SESSION_ID","CODEX_DAEMON_SHUTDOWN_SOCKET")}
env.update(HITTY_CONFIG_DIR=str(profile),HITTY_DATA_DIR=str(profile),CODEX_HOME=str(codex_home),
           USERPROFILE=str(home),HOME=str(home),APPDATA=str(home/"roaming"),LOCALAPPDATA=str(home/"local"))
app_path=binaries/"hitty-app.exe"
cli_path=binaries/"hitty.exe"
codex_cmd=shutil.which("codex.cmd")
if not codex_cmd:
    args.error("codex.cmd is required")
# Count actual npm invocations, including duplicates that exit before a process
# snapshot. The private shared server below bypasses these pane-only wrappers.
launchers = root/"launchers"
launchers.mkdir()
(launchers/"codex.cmd").write_text(
    f'@echo off\n>>"{root}/launch-%HITTY_PANE%.txt" echo [%*]\n"{codex_cmd}" %*\n',
    encoding="utf-8", newline="\r\n")
codex_ps1 = Path(codex_cmd).with_suffix(".ps1")
if codex_ps1.is_file():
    ps_program = str(codex_ps1).replace("'", "''")
    (launchers/"codex.ps1").write_text(
        'Add-Content -LiteralPath "$PSScriptRoot/../launch-$env:HITTY_PANE.txt" -Value ($args -join " ") -Encoding UTF8\n'
        f"& '{ps_program}' @args\n", encoding="utf-8-sig")

requests=[]
class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self,*args): pass
    def do_GET(self):
        body=json.dumps(dict(object="list",data=[dict(id="fixture",object="model",owned_by="fixture")])).encode()
        self.send_response(200);self.send_header("Content-Type","application/json");self.send_header("Content-Length",str(len(body)));self.end_headers();self.wfile.write(body)
    def do_POST(self):
        body=self.rfile.read(int(self.headers.get("Content-Length","0")))
        marker=next((x for x in ("FIXTURE_A","FIXTURE_B") if x.encode() in body),"FIXTURE_OTHER")
        requests.append(marker)
        message=dict(id="msg_"+marker,type="message",role="assistant",content=[dict(type="output_text",text="ACK_"+marker,annotations=[])],status="completed")
        events=[
            ("response.created",dict(type="response.created",response=dict(id="resp_"+marker,status="in_progress",output=[]))),
            ("response.output_item.added",dict(type="response.output_item.added",output_index=0,item=dict(id=message["id"],type="message",role="assistant",content=[],status="in_progress"))),
            ("response.content_part.added",dict(type="response.content_part.added",item_id=message["id"],output_index=0,content_index=0,part=dict(type="output_text",text="",annotations=[]))),
            ("response.output_text.delta",dict(type="response.output_text.delta",item_id=message["id"],output_index=0,content_index=0,delta="ACK_"+marker)),
            ("response.output_text.done",dict(type="response.output_text.done",item_id=message["id"],output_index=0,content_index=0,text="ACK_"+marker)),
            ("response.content_part.done",dict(type="response.content_part.done",item_id=message["id"],output_index=0,content_index=0,part=message["content"][0])),
            ("response.output_item.done",dict(type="response.output_item.done",output_index=0,item=message)),
            ("response.completed",dict(type="response.completed",response=dict(id="resp_"+marker,status="completed",output=[message],usage=dict(input_tokens=10,output_tokens=5,total_tokens=15)))),
        ]
        payload="".join("event: "+event+"\ndata: "+json.dumps(data)+"\n\n" for event,data in events).encode()
        self.send_response(200);self.send_header("Content-Type","text/event-stream");self.send_header("Content-Length",str(len(payload)));self.end_headers();self.wfile.write(payload)
server=http.server.ThreadingHTTPServer(("127.0.0.1",0),Handler)
threading.Thread(target=server.serve_forever,daemon=True).start()
(codex_home/"config.toml").write_text(
    'model = "fixture"\nmodel_provider = "fixture"\napproval_policy = "never"\nsandbox_mode = "read-only"\ncheck_for_update_on_startup = false\n'
    '[model_providers.fixture]\nname = "Private mock"\nbase_url = "http://127.0.0.1:'+str(server.server_port)+'/v1"\nwire_api = "responses"\nrequires_openai_auth = false\n'
    '[projects.'+json.dumps(project.as_posix())+']\ntrust_level = "trusted"\n',encoding="utf-8")
(profile/"config.json").write_text(json.dumps(dict(
    check_for_updates=False,auto_download_updates=False,show_tray_icon=False,install_cli_on_path=False,
    restore_session=True,restore_agent_sessions=True,shell=dict(program=("cmd.exe" if options.shell=="cmd" else "powershell.exe"),args=(["/d","/k"] if options.shell=="cmd" else ["-NoLogo","-NoProfile"])),
    env={"CODEX_HOME":str(codex_home),"HOME":str(home),"USERPROFILE":str(home),
         "PATH":str(launchers)+os.pathsep+env["PATH"]})),encoding="utf-8")

(profile/"window.json").write_text(json.dumps(dict(x=80,y=80,width=1150,height=750)),encoding="utf-8")

def cli(*args,check=True):
    p=subprocess.run([str(cli_path),*args],env=env,capture_output=True,text=True,encoding="utf-8",errors="replace",
                     timeout=15,creationflags=subprocess.CREATE_NO_WINDOW)
    if check and p.returncode: raise RuntimeError((args,p.stdout,p.stderr))
    return p.stdout if p.returncode==0 else ""
def panes():
    return json.loads(cli("pane","ls","--json",check=False) or "{}").get("panes",[])
def capture(pane): return cli("capture","%"+str(pane),"--plain",check=False)
def wait(probe,label,seconds=35):
    end=time.monotonic()+seconds
    while time.monotonic()<end:
        r=probe()
        if r:return r
        time.sleep(.3)
    raise AssertionError(label)
def launch(): return subprocess.Popen([str(app_path),"--config-dir",str(profile)],env=env,cwd=project,creationflags=subprocess.CREATE_NO_WINDOW)
def machine():
    return json.loads((profile/"machine.json").read_bytes())

def facts():
    return machine()["panes"]

def submit_prompt(pane, prompt):
    cli("send", f"%{pane}", prompt)
    time.sleep(1)  # Let Codex finish its paste burst before pressing Enter.
    cli("send", f"%{pane}", "--enter")

def positions(doc):
    # Pane numbers change after each restart. Follow the original tab and
    # split path independently of the conversation that came back in it.
    def leaves(node, path):
        if "Leaf" in node:
            yield path, node["Leaf"]["pane"]
        else:
            for side in ("a", "b"):
                yield from leaves(node["Split"][side], path + (side,))
    return {path: pane for ws in doc["workspaces"] for tab in ws["tabs"]
            for path, pane in leaves(tab["root"], (ws["id"], tab["id"]))}

def sessions(doc):
    return {p["id"]: (p.get("agent") or {}).get("session_id") for p in doc["panes"]}

def verify_restart(expected, label):
    def restored():
        live = {p["pane"] for p in panes() if p.get("live")}
        doc = machine()
        layout = positions(doc)
        ids = sessions(doc)
        if set(layout) != set(expected) or set(layout.values()) != live or len(live) != len(expected):
            return None
        if any(expected[pos] and not ids.get(pane) for pos, pane in layout.items()):
            return None
        assert {pos: ids[pane] for pos, pane in layout.items()} == expected, (label, layout, ids)
        return layout
    layout = wait(restored, f"live original tab and split positions after {label}")
    for pos, pane in layout.items():
        if expected[pos]:
            def client_started():
                data = json.loads(cli("procs", f"%{pane}", "--json", check=False) or "{}")
                return sum(p["name"].lower()=="codex.exe" for p in data.get("procs",[])) >= 2
            wait(client_started, f"native client and launcher at {pos}", 60)
    for pos, pane in layout.items():
        path = root/f"launch-{pane}.txt"
        calls = path.read_text(encoding="utf-8-sig").splitlines() if path.exists() else []
        sid = expected[pos]
        assert len(calls) == int(bool(sid)), (label, pos, calls)
        if sid:
            assert "resume "+sid in calls[0], (label, pos, sid, calls)
            procs = json.loads(cli("procs", f"%{pane}", "--json"))["procs"]
            clients = [p for p in procs if p["name"].lower()=="codex.exe"]
            assert len(clients) == 2, (label, pos, clients)
    print("PASS", label, "original positions and one launch per conversation", flush=True)
    return layout
print(json.dumps(dict(profile=str(root),codex_home=str(codex_home),mock_port=server.server_port)),flush=True)
# Use the installed version directly: a managed daemon can update itself while
# this test runs, which would make the before/after comparison change versions.
socket=codex_home/"app-server-control"/"app-server-control.sock"
socket.parent.mkdir(parents=True,exist_ok=True)
identity=subprocess.check_output(["whoami.exe","/user","/fo","csv","/nh"],text=True)
sid=next(csv.reader(identity.splitlines()))[1]
subprocess.run(["icacls.exe",str(socket.parent),"/inheritance:r","/grant:r","*"+sid+":(OI)(CI)F"],
               check=True,capture_output=True,creationflags=subprocess.CREATE_NO_WINDOW)
shared_log=(root/"shared-server.log").open("wb")
shared_server=subprocess.Popen([codex_cmd,"app-server","--listen","unix://"+socket.as_posix()],
    env=env,stdout=shared_log,stderr=shared_log,creationflags=subprocess.CREATE_NO_WINDOW)
app=None
targets={}
try:
    wait(lambda: socket.exists(),"private shared Codex server",60)
    app=launch()
    first=wait(panes,"initial pane")[0]
    for marker in ("FIXTURE_A","FIXTURE_B"):
        known={p["pane"] for p in panes()}
        if options.split and marker=="FIXTURE_B":
            cli("split",f"%{targets['FIXTURE_A']}","--vertical")
        else:
            cli("tab","new",str(first["workspace"]),"--cwd",str(project))
        pane=wait(lambda: next((p["pane"] for p in panes() if p["pane"] not in known),None),"new pane")
        targets[marker]=pane
        wait(lambda: capture(pane).strip(),"shell")
        command = "codex" if options.expect_missing or marker=="FIXTURE_A" else "codex.exe"
        cli("send","%"+str(pane),command+" --no-alt-screen","--enter")
        wait(lambda: "fixture" in capture(pane).lower() and "Ask Codex" in capture(pane),"Codex composer",60)
        time.sleep(1)
        submit_prompt(pane, "Reply with "+marker+" only.")
        wait(lambda: "ACK_"+marker in capture(pane),"mock assistant response",60)
        (root/(marker+"-before.txt")).write_text(capture(pane),encoding="utf-8")
        if options.crash_after_reply and marker=="FIXTURE_A":
            wait(lambda: any(p["id"]==pane and (p.get("agent") or {}).get("session_id")
                             for p in facts()),"first ID saved")
    (root/"machine-before.json").write_bytes((profile/"machine.json").read_bytes())
    print("real Codex responses",requests,"target identities",[(p["id"],(p.get("agent") or {}).get("session_id")) for p in facts() if p["id"] in targets.values()],flush=True)
    if options.expect_missing:
        time.sleep(5)
    elif not options.crash_after_reply:
        def both_saved():
            ids = sessions(machine())
            return all(ids.get(p) for p in targets.values())
        wait(both_saved, "both live conversation IDs saved", 30)
    before = (profile/"machine.json").read_bytes()
    (evidence/"machine-before.json").write_bytes(before)
    def stop():
        global app
        if app.poll() is None:
            app.terminate();app.wait(timeout=15)
        if options.abrupt:
            pid=int((profile/"daemon.pid").read_text())
            killed=subprocess.run(["taskkill.exe","/pid",str(pid),"/t","/f"],
                                  capture_output=True,creationflags=subprocess.CREATE_NO_WINDOW)
            if killed.returncode:
                # A descendant can exit during taskkill /T. Only tolerate that
                # race if the private daemon itself is verifiably gone.
                listing=subprocess.check_output(["tasklist.exe","/fi",f"PID eq {pid}","/fo","csv","/nh"],
                                                text=True,errors="replace",creationflags=subprocess.CREATE_NO_WINDOW)
                if any(len(row)>1 and row[1]==str(pid) for row in csv.reader(listing.splitlines())):
                    killed.check_returncode()
        else:
            cli("server","stop")
    stop()
    stopped = (profile/"machine.json").read_bytes()
    (evidence/"machine-after-stop.json").write_bytes(stopped)
    original = json.loads(stopped if options.crash_after_reply else before)
    ids = sessions(original)
    saved = {pane: ids.get(pane) for pane in targets.values()}
    original_layout = positions(original)
    expected = {pos: ids[pane] for pos, pane in original_layout.items()}
    assert len(original_layout) == 3 and set(saved) <= set(original_layout.values())
    if not options.expect_missing:
        assert len(set(saved.values())) == 2 and all(saved.values()), ("missing or duplicate IDs", saved)
    app=launch()
    wait(lambda: len(panes())==3,"three restored panes")
    if options.expect_missing:
        time.sleep(3)
        assert not all(saved.values()),"baseline unexpectedly has both IDs"
        assert not any(sessions(machine()).values()),"baseline unexpectedly restored agents"
    else:
        verify_restart(expected, "first restart")
        stop()
        app=launch()
        layout = verify_restart(expected, "second restart")
        for marker, old_pane in targets.items():
            sid = saved[old_pane]
            pos = next(pos for pos, pane in original_layout.items() if pane == old_pane)
            pane = layout[pos]
            wait(lambda: "Ask Codex" in capture(pane),"restored composer",60)
            time.sleep(1)
            count=requests.count(marker)
            submit_prompt(pane, "Verify resumed conversation "+marker+".")
            wait(lambda: requests.count(marker)>count,"new model request in resumed conversation",60)
            wait(lambda: "ACK_"+marker in capture(pane),"restored response")
            assert (next(p for p in facts() if p["id"]==pane)["agent"]["session_id"])==sid
        histories={path.stem[-36:] for path in codex_home.glob("sessions/**/*.jsonl")}
        assert histories==set(saved.values()),("a restored client created a different conversation",histories,saved)
        verify_restart(expected, "after new turns")
    (evidence/"machine-after-restart.json").write_bytes((profile/"machine.json").read_bytes())
    subprocess.run(["powershell.exe","-NoProfile","-ExecutionPolicy","Bypass","-File",str(repo/"scripts/capture-native-window.ps1"),"-ProcId",str(app.pid),"-Out",str(evidence/"restored.png")],check=True,capture_output=True,creationflags=subprocess.CREATE_NO_WINDOW)
    report=dict(profile=str(root),codex_cli=subprocess.check_output([codex_cmd,"--version"],env=env,text=True).strip(),
        mode="crash-after-reply" if options.crash_after_reply else ("abrupt" if options.abrupt else "stop"),
        shell=options.shell,split=options.split,original_ids=saved,
        result="baseline failure reproduced" if options.expect_missing else "passed: two exact conversations across two restarts and new turns")
    (evidence/"result.json").write_text(json.dumps(report,indent=2)+"\n",encoding="utf-8")
    print(json.dumps(report),flush=True)
finally:
    if app is not None and not (evidence/"result.json").exists():
        try:
            for pane in panes():
                (evidence/("failure-pane-"+str(pane["pane"])+".txt")).write_text(capture(pane["pane"]),encoding="utf-8")
        except subprocess.TimeoutExpired:
            pass
    if app is not None and app.poll() is None:
        subprocess.run(["taskkill.exe","/pid",str(app.pid),"/t","/f"],capture_output=True,timeout=20,creationflags=subprocess.CREATE_NO_WINDOW)
    try:
        cli("server","stop",check=False)
    except subprocess.TimeoutExpired:
        if (profile/"daemon.pid").exists():
            pid=int((profile/"daemon.pid").read_text())
            subprocess.run(["taskkill.exe","/pid",str(pid),"/t","/f"],capture_output=True,timeout=20,creationflags=subprocess.CREATE_NO_WINDOW)
    if shared_server.poll() is None:
        subprocess.run(["taskkill.exe","/pid",str(shared_server.pid),"/t","/f"],capture_output=True,timeout=20,creationflags=subprocess.CREATE_NO_WINDOW)
    shared_log.close()
    server.shutdown()

