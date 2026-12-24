---
status: accepted
date: 2026-11-29
---

# Use herdr-core as Hitty's primary terminal backend

Hitty will use herdr-core as its primary backend for terminal execution,
terminal identity, lifecycle, and agent messaging/waiting, while retaining
Hitty's UI and layout. This centralizes the terminal and collaboration runtime
instead of extending the optional PTY spike into a second independent
collaboration implementation inside Hitty.

Users enable this path through one-click herdr-core installation in Settings;
successful installation and compatibility validation select it as the primary
backend. Existing terminal behavior, including Tab completion, command
history, suggestions, tabs, and splits, must be preserved.

The first delivery covers newly created local panes. Existing panes retain
their current engine and running processes until they close naturally, so
enabling herdr-core does not interrupt work. Managed SSH and WSL retain their
existing backends for this release; remote runtime unification is deferred.

Reuse a compatible installation and the default shared core; runtime upgrades
are separate explicit operations. New panes may visibly fall back to native
only when no hc terminal was created. Existing hc panes must reconnect to
their own terminal, including after the user selects native for future panes.

Hitty retains status detection and answer extraction as adapters because hc
does not supply a complete Agent response-text store. The first delivery must
prove a real Claude/Codex task/wait/full-answer roundtrip and return permission
prompts to the user. See the [support plan](../herdr-core-support-plan.md) for
implementation and acceptance. The currently shipped implementation and its
accepted limits remain documented in the
[spike verification](../testing/herdr-pane-engine.md).

## App/core boundary, clarified 2026-12-03

Hitty follows herdr-app's responsibility boundary: it owns the workbench,
layout, focus and natural-language pane resolution; herdr-core owns terminal
execution, identity, input queues, draft protection, messaging and waiting.
The explicitly activated Hitty skill composes layout discovery with the
connected core's CLI. Herdr TUI is a reference for interaction and provider
compatibility, rather than a second runtime to transplant into Hitty.

Ordinary core messaging uses core's send/wait/read contract. A missing
conversation hook or complete-answer extractor does not prevent that workflow.
For neighbor-pane delegation UX aligned with `herdr-tui`, `hitty prompt` provides
a thin facade over core's `terminal.send` and `terminal.wait` using a
non-terminal `caller` (so natural-language prompts stay free of `<hc from=...>`
tags while retaining core's draft protection, blocked-screen guard, `done`
continuation, and turn tracking).
Hitty's existing `ask` remains an enhanced, request-correlated answer adapter;
its stronger guarantees and acceptance are distinct from ordinary messaging.
Final-delivery conversation guards and provider-specific atomic submission
belong where core owns the input queue. Core upgrades remain separately
reviewed; this decision changes neither the runtime pin nor existing panes.
