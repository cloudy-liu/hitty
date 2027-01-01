# Windows portable upgrade and recovery

Use two trusted, complete ZIPs with adjacent SHA-256 files. Run on a
Windows test machine with Python 3.10+ and psutil. End users do not
need Python or psutil.

```powershell
python scripts/windows-preview-recovery.py previous.zip candidate.zip
```

The script extracts both versions into private directories. It runs
CMD in the old build, stops the old instance, copies only config.json
and checks the shell setting on the candidate. It verifies that the
original config remains unchanged. No live session migration is assumed.

On the candidate the test terminates only the dedicated connect child
after verifying the binary and parent. Reconnection must keep the Core
PID, terminal ID, owner, shell PID and a volatile shell variable.
A separate public server stop must retire the old terminal, reject
input to that pane and allow a new terminal to run a command. This is a
controlled shutdown, not a simulation of power loss.

For rollback keep the old folder. Quit the new version and launch the
previous extraction with its original data. Never replace individual
runtime files while a session is live.
