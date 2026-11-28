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
