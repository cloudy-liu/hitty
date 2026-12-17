# Hitty terminology

**Hitty**: the independent terminal workspace product built on tty7. Its product
name is Hitty; `hitty` is its repository and command name.

**Source baseline**: the reviewed source snapshot recorded in
[provenance](docs/provenance/source-baseline.md). Imported implementation is not
a rewrite from scratch.

**Session**: a terminal task represented in the left sidebar. A session may own
multiple panes and document tabs.

**Document tab**: an opened file or diff within its owning session. Opening one
does not create or select a different session in the left sidebar.

**Right panel**: the contextual Info, Outline, Git and Files views beside the
terminal/document area. Mode selection is independent of the session list.

**Outline**: navigation entries for the content being viewed: document headings,
Agent turns or recorded shell commands. Selecting an entry changes reading
position; it does not execute a command.

**Outline follow**: the right panel showing Outline for the Markdown preview in
front of the reader, without replacing the mode they chose. It ends when that
document leaves the front, and a mode the reader asks for while it has the
panel outranks it until that session has no open file left.

**Tab avatar**: the icon identifying a session in navigation. In a split tab it
represents the focused pane, including when that tab moves into the background.

**Host application**: a terminal application, such as Herdr, that manages its own
sessions inside a Hitty pane and can launch coding agents.

**Nested agent**: an agent running inside a host application's session; its
status and notification behavior remains separate from the host avatar.

**Pane**: one terminal surface within a Hitty session. It retains its identity
and running task when the selected backend for future panes changes.

**Selected backend**: the saved preference used when creating a new local pane.
Selecting herdr-core does not migrate existing panes or managed SSH/WSL panes.

**Actual backend**: the engine hosting a particular pane's running terminal.
It can differ from the selected backend, for example after a settings change
or a known safe fallback. Diagnostics must report this actual engine.

**Core session**: an hc namespace and connection endpoint containing terminals.
Production Hitty uses the default shared core session. This is distinct from
a Hitty sidebar session; acceptance uses an isolated core session.

**Terminal identity**: the hc address plus Hitty pane/profile ownership that
identify the existing terminal to reconnect. Recovery does not mean starting
a replacement shell with an empty environment.

**Agent conversation**: the conversation identified by an Agent's reported
session ID. Several conversations can occur successively in the same pane.

**Collaboration request**: one task delivered to another pane's Agent. Its
identity survives waiting timeouts; continuing to wait does not resend it.

**Complete reply**: the Agent's final answer text associated with the delivered
collaboration request and conversation. A screen excerpt is diagnostic output,
not proof that the complete reply was retrieved.

**Core messaging**: an Agent sending work to another core terminal, observing
its progress and collecting its output or report. A completed wait describes
the terminal's activity; it does not by itself identify a complete reply.
