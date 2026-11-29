# Herdr-core agent collaboration acceptance

Windows validation on 2026-11-29 used the public Hitty CLI, a private Hitty
profile and an isolated herdr-core 0.1.21 session. The coding-agent fixture
reports through the same daemon hook interface as an agent, but is a stand-in.
These results do not establish live Claude or Codex provider acceptance.

## Contract

- New control operations require `agent-collaboration-v1` negotiation.
- `ask` returns a bounded daemon request record with a UUID, conversation,
  terminal identity, delivery outcome and resume command. `wait --request`
  checks that same request without sending it again.
- An answer requires complete text matched to the accepted prompt/turn and
  agent session. Missing, oversized and uncorrelated text fail explicitly.
  Screen reading remains a status and permission safeguard.
- hc sends preserve the human draft guard and use stable caller identities.
  Cancellation is confirmed only by the original send's `cancelled` error.
  A successful original result with `started: false` still means delivered.
- Sending and status publication recheck the terminal's Hitty ownership.
  Accepted hook state is serialized through the resolved terminal's actual
  output, including the Windows console helper. Unresolved Codex hooks are
  acknowledged without publishing to their inherited pane.
- Core blocked, error, cleared, exited and timeout outcomes remain distinct.
  Core error and cleared status stop the current wait without discarding its
  request ID; a later correlated complete answer can still be collected.

## Executed checks

| Command or scenario | Result |
| --- | --- |
| `cargo test --locked -p hitty-core --features agent-screen --lib` | 1321 passed, 4 ignored |
| `cargo test --locked -p hitty-cli --bin hitty` | 153 passed |
| `cargo test --locked -p hitty-cli --test cli_e2e` | All 14 native cases passed |
| The CLI agent roundtrip with isolated real hc 0.1.21 | Passed; actual runtime engine and terminal identity asserted |
| Two successive complete replies larger than 8 KiB | Passed on native and hc |
| Timeout and same-request resume | Passed on native and hc |
| Missing / oversized reply | Explicit failure on native and hc |
| Stale Stop, duplicate Stop, intervening human prompt | Passed on native and hc |
| Permission pause, rejected second ask, later resume | Passed on native and hc |
| Core error / cleared status and later same-request answer | Passed on hc |
| Session replacement while queued behind a human draft | hc confirmed cancellation; prompt was not accepted |
| Changed terminal ownership before send | Rejected through the fake-core protocol seam |

The core suite includes Claude transcript correlation, background notification
filtering and the exact framed cancellation protocol. Its opt-in live-core test
was not enabled by the ordinary library command; the real hc CLI case above
provides the collaboration runtime evidence.

To repeat the isolated hc CLI case in PowerShell, point the environment variable
at an installed, verified hc distribution. The harness derives a private core
session and config/state paths from its temporary Hitty profile, removes
inherited endpoint overrides, and checks that native fallback did not occur.

```powershell
$env:HITTY_TEST_FILTER = 'ask_reaches'
$env:HITTY_CLI_E2E_HC = 'D:/path/to/verified/hc.exe'
cargo test --locked -p hitty-cli --test cli_e2e
```

Set `CARGO_TARGET_DIR`, `TMP` and `TEMP` to the intended test volume before
running. Remove both fixture variables to run all native CLI cases.

## Red/green evidence

- `collaboration-red-delivery.log` and `collaboration-green-delivery.log`:
  the public result initially lacked its delivery outcome, then returned it.
- `collaboration-red-wait-status.log` and `collaboration-cli-final.log`:
  legacy `wait` initially missed a permission prompt visible only on screen;
  it now agrees with `ask` and `peers`.
- `collaboration-red-ownership.log` and
  `collaboration-green-ownership.log`: a guarded send initially accepted a
  changed-owner terminal; it now rejects before typing.
- `collaboration-red-core-outcome.log` and
  `collaboration-green-core-outcome.log`: core error initially returned the
  permission exit code; error and clear now return distinct failures and
  retain same-request resume.

Final suite logs are `collaboration-core-final.log`,
`collaboration-cli-final.log`, `collaboration-native-final.log` and
`collaboration-green-core-outcome.log` in the shared acceptance evidence
directory. No provider configuration or credentials are recorded here.

## Remaining release acceptance

The integration acceptance owner must record two successive real Claude and
Codex answers, shared Codex app-server routing, cross-platform compilation and
the final workspace checks. The stand-in tests above must not be relabelled as
live-provider acceptance.
