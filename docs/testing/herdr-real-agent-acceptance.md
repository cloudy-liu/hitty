# Genuine Agent acceptance on Windows

**Status: incomplete; release acceptance is blocked.** These observations use
real Claude Code and Codex TUIs with real providers. They are separate from the
[controlled collaboration tests](herdr-agent-collaboration.md). A single exact
Codex answer passed; two successive unattended asks and a complete large answer
through `ask` did not pass. Claude's provider failed before returning an answer.

## Executed environment

Run date: 2026-11-29, Asia/Shanghai. The running app, CLI and server were the
immutable Windows build of `d08ed46`. The later `done` diagnostic was tested on
the wire; these live receipts precede that wording change. The official runtime
was hc 0.1.21. Claude Code was 2.1.332, and Codex CLI was 0.172.0. Executable
paths, SHA-256 values and image dimensions are in
[identity.json](images/herdr-real-agent/identity.json).

The owned profile used `agents/home`, `agents/hitty`, `agents/project`, private
TEMP/TMP/TMPDIR and caches under `D:/gh-prj/hitty-hc-accept-20261129-4f9109e8`.
Provider settings and credentials were private copies with a user-only ACL.
The test did not change provider/model settings, disable permissions, approve
tool execution, use mock responses, or inject Agent status records.

All panes were connected through `herdr-core`, owner `8517d8503db9bf25`,
workspace `06b769e3-63f7-4843-8593-7501187eaaa9`. The caller was `%1/t12`, Claude
then shared Codex A used `%2/t13`, standalone Codex used `%3/t14`, and shared
Codex B used `%4/t16`. The isolated hc session also hosted another acceptance
fixture, so this run must not stop the whole core.

An initial fixture error used a bare `hitty-app.exe` hook command. Shell startup
put the installed executable ahead of the fixture binary. Those observations
are diagnostic history only. The final cases below use absolute hook commands
to the immutable fixture executable. Each changed Codex hook was reviewed and
trusted individually in its normal UI. The helper hash is
`7f358a702864dec1444fb34bffc99586a73e2129ee0ac4cd7d38ef57c65ba660`.

## Results

The compact [observations](images/herdr-real-agent/observations.json) retain
request/session/turn IDs, exit codes, acceptance flags, replies and refusal
reasons. [Transcript verification](images/herdr-real-agent/transcript-verification.json)
records full-answer hashes and checks that refused markers never entered any
owned Codex transcript. It contains no private provider configuration.

| Case | Observed result | Acceptance |
| --- | --- | --- |
| Fresh Codex before its first prompt | No reported conversation; `ask` refused | Safe refusal; first-ask workflow incomplete |
| Exact Codex ask after ordinary resume setup | Request `b7e2c155…`, turn `01a22763…`, exact `HITTY_REAL_CODEX_A_20261129`, `reply_source=agent`, accepted and answered | Pass for this single request |
| Immediate second ask | Request `0e393e34…` refused `done, not idle`, accepted=false, null reply | Two successive unattended asks fail |
| Long literal prompt | Request `c291b1cd…` delivered but accepted=false; `[Pasted Content 15065 chars]` remained in composer | Full large-answer `ask` unverified |
| Shorter generated-output prompts | Requests `89014771…` and `64c8d4cd…` also remained unsubmitted after same-ID waits | Submission limitation reproduced |
| Short file-read prompt | Request `8b0427af…` accepted with turn ID, then real `Get-Content` permission dialog | No approval given; full answer unverified |
| Already working | New ask refused; native hc status was working | Pass for observed no-send case |
| Real permission dialog | New ask refused; native hc status blocked/permission; Escape canceled the read | Pass for observed no-send case |
| Human draft, then user turn | Request `2636d29a…` remained pending behind the actual draft; after human Enter it rejected working/not idle | Pass for observed draft protection |
| Old unsubmitted request after `/new` | Same-ID waits returned replaced and null reply; new session's answer was not attributed to old requests | Pass for reply correlation in this sequence |
| Corrected Claude ask | Request `c15b6f5f…` delivered and accepted, HTTP 502, timeout at 180 seconds, then same-ID wait core_error/null | Provider-blocked; no full-answer pass |
| Two shared clients, same directory | Both real exact manual replies; both Hitty conversation IDs null and asks refused | Attribution incomplete; cause not proven |
| Two shared clients, distinct directories | Both exact manual replies and separate correct Hitty conversation IDs; later asks retain the correct IDs but refuse done | Pass for observed attribution; automatic asks still blocked |

The session replacement observation does **not** establish atomic cancellation
against every concurrent session change. The separate runtime contract gap is
recorded in [primary acceptance](herdr-core-primary-acceptance.md).

## Guard and long-answer limits

Pinned hc only accepts `idle` or `working` as an exact send predicate. Codex
reports native `done` after its stop hook, so the retained `if=idle, force=false`
guard refuses another unattended request. No key acknowledgement, late idle
rewrite, omitted predicate, forced send or extra Enter was used to bypass it.
The added diagnostic explains this refusal without changing delivery behavior.

For every timed-out ask, follow-up inspection used `wait --request` with the
same ID. Unsubmitted drafts were eventually canceled explicitly and a normal
new conversation was opened. They were not submitted by adding Enter or by
repeating the task. The human-draft case used its own separate manual prompt.
That prompt produced exactly 8,889 UTF-8 bytes (`0` through `1999`, one per
line), SHA-256 `ca41d4e70c834e2139fe78fe0061f99b6a9a0f157eacd2601c90ee5dbf41cbac`.
This confirms a real large answer in the provider transcript, **not** a large
correlated `ask` reply. The earlier 14,653-byte manual answer predates the
corrected helper and is excluded from acceptance claims.

## Shared server evidence

The owned native app server, PID 20656, listened on the private profile's
`app-server-control.sock`. It was started from the owned caller shell to retain
the Hitty environment. Two normal clients used the same `agents/project` cwd.
They produced sessions `01a22781-e4e6-7500-aad4-00130a79e7c5` and
`01a22782-4a7a-7a50-9754-38db302b1735`, with exact A/B replies in their separate
transcripts. Codex's log database attributes both sessions to that server
process, and both session feedback records report the hooks feature enabled.
The configured hook commands named the corrected absolute helper. This does
not prove that the same-directory clients invoked those hooks.

Hitty still reported null conversation IDs for both clients. Their native
command lines lacked a per-pane environment override, and several Codex
candidates shared the same directory. The fixture explicitly disables
`restore_agent_sessions`, which also disables the normal per-pane Codex
launcher. Its absence therefore does not establish failed launcher injection.
The normal launcher supplies per-pane ownership through embedded backends;
testing that mode alone would not establish true shared-server acceptance.
There is no recorded Hitty hook-ingress receipt, so this does not distinguish
a fixture/configuration issue from a product routing defect. Session metadata
was never forced. The same-directory multi-client requirement remains unmet.

A separate comparison changed each owned shell cwd and launched normal clients
with matching `codex -C .../project/shared-a` and `.../project/shared-b`. Both
clients used the same PID 20656 server, answered their new unique markers, and
Hitty assigned `%2` session `01a22789-02d8-7062-99c5-7ca4b0a8a89f` and `%4`
session `01a22789-0687-7be1-8d28-77b812c5246f`. Their later asks retained those
exact session/terminal pairs and each refused `done, not idle`. This is an
observed attribution pass when directory ownership is unambiguous. It does not
resolve the same-directory case or demonstrate automatic shared-client asks.

A later read-only audit found that all 12 retained PID 20656 hook started /
completed notifications occurred at 21:41:50–21:42:07 Asia/Shanghai on
November 29, during this distinct-directory comparison. No such notification
was recorded in the same-directory window at 21:32–21:35. The retained
notifications have null thread IDs and cannot prove first-run invocation or
ownership. A decisive repeat needs sanitized per-hook ingress and candidate
ownership receipts, alongside verified shared-server identity. Ambiguous
ownership remains a safe refusal; choosing a pane by directory order would
not resolve the missing evidence.

## Actual application captures

All accepted captures used PrintWindow on the same owned application window:
2,304 × 1,502 physical pixels, 200% scale, logical 1,150 × 750 client settings.
Saved images were inspected; no real pointer was moved. A minimized 292 × 39
capture was rejected and is not included. These are acceptance scenes, not a
claim that product UI styling changed between them.

![Corrected exact Codex ask](images/herdr-real-agent/corrected-a-live.png)

![Delivered prompt remains in composer](images/herdr-real-agent/corrected-large-not-submitted.png)

![Real Codex permission prompt, not approved](images/herdr-real-agent/corrected-permission-live.png)

![Real shared-client answer with unresolved attribution](images/herdr-real-agent/corrected-shared-live.png)

![Distinct-directory shared client with correctly attributed session](images/herdr-real-agent/corrected-shared-distinct-live.png)

## Reproduction and code checks

`scripts/real-agent-acceptance.py` drives an already prepared private Windows
fixture. Options precede the action. Its `hooks` action installs absolute
fixture helpers without copying credentials. `--record` retains a redacted
receipt; `--summary` prints reply hashes and lengths. Example:

```powershell
python scripts/real-agent-acceptance.py --fixture <private-fixture.json> `
  --caller 1 --timeout 200 --record codex-a --summary `
  cli ask %3 'Reply with exactly YOUR_UNIQUE_MARKER. Do not use tools.' `
  --timeout 180 --json

python scripts/real-agent-acceptance.py --fixture <private-fixture.json> `
  --caller 1 --record codex-wait --summary `
  cli wait %3 --request <returned-request-id> --timeout 30 --json
```

The focused locked guarded-send tests passed for final idle, done, working and
blocked states after an earlier done snapshot. The complete Windows official
runtime harness passed: eight distribution checks, one protocol check, five
lifecycle checks and one controlled collaboration case, with private core stop
exit 0. Those controlled checks are not genuine-provider passes.

Two independent CI harness fixes were made. The protocol shell now blocks on
read until its output stream is attached, fixing the short-lived shell race
observed on Linux. Unix runtime acceptance now uses short owned `/tmp/hc-*`
storage plus a private `XDG_RUNTIME_DIR` and `TMPDIR`, addressing macOS's
103-byte socket limit; full evidence remains in the requested output directory.
Windows keeps its runtime on the configured D: temporary directory. Native
Linux/macOS reruns belong to their CI records.

## Cleanup

All owned provider clients exited. The owned shared server was stopped after
checking its PID, parent and private socket command line. Public `pane close`
closed exactly `%1`, `%2`, `%3` and `%4`; `pane ls` then returned an empty list.
The owned app and Hitty daemon were stopped, leaving the isolated hc core and
other acceptance fixtures intact. Known provider secrets were absent from the
deliverables. The two exact private credential configuration files were
deleted only after owned process exit; a scan found no additional copies in
the private home. [Cleanup receipt](images/herdr-real-agent/cleanup.json).
