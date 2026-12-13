# Failure-only crash diagnostics

Baseline: `6d603de` (Hitty v0.5.5). Validation host: Windows x86_64, December 11,
2026. The reported intermittent desktop exit was not reproduced. These checks
demonstrate and close diagnostic gaps; they do not establish its root cause.

## Coverage and cost

The existing Rust panic hook already recorded panic information and a backtrace.
It could silently lose the record before the configuration directory existed.
Windows native exceptions and stack exhaustion had no application-owned record.
Ordinary runtime logging was already off by default and remains off.

`crash::install` now creates the profile directory, registers once, and runs
before desktop visual-fixture startup. Windows opens one report handle and
prepares its metadata at startup. A top-level exception filter records unhandled
SEH exceptions; a vectored handler observes only stack overflow and continues
exception dispatch. The old panic hook and top-level filter are preserved.

The native writer uses a 2 KiB fixed buffer and one synchronous `WriteFile` for
at most one native report per process, with no Rust heap allocation or logger
mutex in the callback. Records contain time, role/version/architecture, PID,
Windows thread ID, exception code/address, module basename/offset when available
and exception parameters. It does no stack symbolization, memory dump, upload,
polling, background work or automatic restart. The existing 256 KiB reset
threshold is checked at the next failure; normal restarts retain old evidence.

No dependency versions, pinned revisions, Cargo lockfile, CI actions, CLI
behavior or updater behavior changed. Only three feature gates on the existing
Windows bindings were enabled.

## Reproduction and evidence

```powershell
cargo test --locked -p hitty-core --test crash_reporting -- --test-threads=1
cargo build --locked --workspace --bins --features updater
cargo test --locked --workspace --features updater
python scripts/bootstrap-native-smoke.py <app> <cli> <evidence-dir> --phase after --no-capture --reconnect
```

Local Cargo runs used `--target-dir D:/gh-prj/hitty/target` to reuse dependencies.
Workspace tests put Git for Windows' `usr/bin` utilities on the test PATH.

- [Before](records/crash-reporting-2026-12-11/before.log): four of the initial
  eight checks failed. Fresh-profile panic reporting, native exceptions and
  stack overflow had no record; an oversized native log remained unchanged.
- [After](records/crash-reporting-2026-12-11/after.log): all nine checks passed,
  including an additional caught-panic-then-native-exception append case.
- Subprocesses cover both the test entry thread and a spawned Rust thread,
  preserve the previous hook/filter and native exit code, leave handled SEH
  exceptions unrecorded, tolerate an unavailable directory, retain old logs
  during normal execution, and reset oversized logs on the next failure.
- [Locked build](records/crash-reporting-2026-12-11/build.log) includes the
  desktop, CLI, server and updater binaries.
- [Locked workspace and updater tests](records/crash-reporting-2026-12-11/workspace-tests.log):
  3,420 passed, zero failed, 14 ignored by the existing test annotations.
  The updater's 32 tests and all nine crash-reporting checks passed.
  [Machine-readable totals](records/crash-reporting-2026-12-11/summary.json)
  retain the complete run's counts. `cargo fmt --all -- --check` also passed.
- [Native smoke](records/crash-reporting-2026-12-11/smoke/after-metadata.json)
  drives real terminal input/output and CLI wait, then restarts the isolated GUI
  and reuses its pane. [Diagnostic state](records/crash-reporting-2026-12-11/smoke/diagnostics.json)
  confirms `crash.log` stayed at zero bytes and `hitty.log` was not created.

This change does not alter visible application behavior; visual comparison
captures do not apply. Windows fault injection is covered locally; other
platforms rely on the existing CI matrix for the portable panic changes.

## Limits

This is best-effort local evidence, not recovery from memory corruption. Forced
termination, some abort/fail-fast/OOM paths, damaged stacks/heaps and a native
component replacing the top-level filter can bypass it. Windows APIs called
inside a faulting process can also fail. No record cannot rule out a crash;
correlate the time with operating-system reports. Panic records also include
caught panics, so their presence alone cannot prove a fatal process exit.

User instructions and log locations are in
[Troubleshooting](../reference/troubleshooting.mdx#the-application-disappeared-unexpectedly).
