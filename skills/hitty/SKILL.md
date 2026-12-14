---
name: hitty
disable-model-invocation: true
description: Talk to agents in neighboring Hitty splits, delegate a review, read progress, or open a split for a new helper.
---

# Hitty split conversations

Activate once in each conversation that will initiate requests (`/hitty` or
`$hitty`, depending on the agent). Any pane can initiate. An existing agent
can receive a plain task and answer in its own pane without activating a skill.
Keep the user's normal HOME and Agent settings.

## Find the other pane

Run the CLI from the initiating Hitty pane. Use the bundled executable for all
examples below. In PowerShell use `& $env:HITTY_CLI peers --json`. In a POSIX shell use
`"${HITTY_CLI:-hitty}" peers --json`.

- `HITTY_PANE` and the top-level `pane` identify the caller. Directions
  (`left`, `right`, `up`, `down`) are relative to **this caller**, even when
  the user has focused a different split.
- For a direction, require the matching `same_tab` peer. For a named agent,
  match its `agent` field (Qoder uses `qodercli`). When the user names both,
  require both. If the target is missing or ambiguous, describe what you found
  and ask which neighbor they meant. Never guess a different agent.
- Use the returned pane number with a leading `%` for the rest of **this task**.
  The examples use `%52` as a placeholder. Record its directory, agent and
  runtime terminal. Recheck the peer before reading the result if the layout
  changed. Resolve fresh for each new request. Users need no pane numbers.

## Follow the user's intent

**“让右边的 Agent 评审这次改动。”** Pass the actual repository path, comparison
base or commit, review focus, and expected result in a self-contained prompt.
Keep reviews read-only. Never assume another pane has your conversation history.

```text
hitty prompt %52 "Review the diff from origin/main to HEAD in /path/to/repo. Read only. Report bugs with file and line, or say if none." --wait --timeout 180 --json
hitty capture %52 --plain
```

Check the receipt. On a settled turn, read the new answer in that same pane
and summarize the findings once. Verify the visible text is about this task.
If output is incomplete, say what is missing. A screen excerpt is not a full
transcript. The other agent answers normally. Do not set up automatic replies
or send messages back and forth to acknowledge receipt.

**“告诉左边的 Agent 先别改配置。”** For a one-way message, omit `--wait`.
For example, if the left peer is pane 47, use
`hitty prompt %47 "Please leave the configuration unchanged." --json`.
Report whether submission was acknowledged. For a separate follow-up in
either direction, run `peers` again from the new caller. An agent can delegate
to another idle neighbor without a designated coordinator.

**“右边进度怎么样了？”** Only use `peers` and `hitty capture %52 --plain`.
Report the latest visible progress. Never type or press Enter to get an update.

**“在右边开一个 Qoder 帮我评审。”** Only create a split when requested.
Run `hitty split --h --json` for right or `hitty split --v --json` for below.
Use the returned pane, check its directory and confirm it is the fresh shell
you just created. Start the requested interactive agent there, for example
`hitty send %52 qodercli --enter`. Wait for the matching agent and its ready
input prompt using `peers` and `capture`. For a fresh hc pane, confirm
`core.state` is `idle` or `done` in `peers --json`. A missing Core report
leaves readiness unconfirmed. A turn can advance when approval is needed.
See [readiness checks](references/delegation.md#2-launch-and-confirm-readiness).
If it needs trust, login, or approval, let the user
handle it. Never use `send` to submit the task. Use `prompt` as above.

## Protect the user's input

- An ordinary handoff uses the same Hitty commands on native and herdr-core
  panes. It needs no separate hc manual, background worker or exact-answer hook.
- Stop on a plain shell, a busy or errored agent, an editor, a draft, or an
  approval screen. Leave permission decisions to the user. Never force input.
- A send receipt alone does not establish completion. If startup is unconfirmed,
  the wait times out, or the connection drops, inspect the same pane read-only.
  Never automatically resend, press another Enter, or start a replacement.
- Keep unrelated panes and user data intact. Do not install software, change
  permissions, restart servers, or close panes to resolve an uncertain result.

See [command details](references/commands.md) for syntax and exit codes.
