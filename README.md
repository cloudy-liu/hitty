<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/hitty-logo-dark.svg" />
  <img src="assets/hitty-logo-light.svg" alt="Hitty" width="240" />
</picture>

**A terminal workspace for coding agents.**

Persistent sessions, agent status, project files, and remote work in one native app.

[![Release](https://img.shields.io/github/v/release/cloudy-liu/hitty)](https://github.com/cloudy-liu/hitty/releases/latest)
[![CI](https://github.com/cloudy-liu/hitty/actions/workflows/ci.yml/badge.svg)](https://github.com/cloudy-liu/hitty/actions/workflows/ci.yml)
[![License: Apache-2.0](https://img.shields.io/badge/license-Apache--2.0-blue)](LICENSE)

[**Download**](https://github.com/cloudy-liu/hitty/releases/latest) · [Documentation](docs/index.mdx) · [Issues](https://github.com/cloudy-liu/hitty/issues)

**English** · [简体中文](README.zh-CN.md)

</div>

Run several coding agents side by side. The left sidebar shows which session needs
a reply and which branch it’s on. Open the diff or a project file beside the
terminal. Close the window and your sessions keep running.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/hitty/workspace-dark.png" />
  <img src="assets/screenshots/hitty/workspace-light.png" alt="Hitty groups sessions by project. Review permissions needs input, Implement file tabs is working, and Read the results is done. The Markdown preview and Outline share the workspace." width="100%" />
</picture>

*In this Windows example, the red question mark beside **Review permissions**
shows where to reply. [How we captured these sample sessions](assets/screenshots/hitty/README.md).*

## Quick start

1. **Download a package** from [GitHub Releases](https://github.com/cloudy-liu/hitty/releases/latest).
2. **Open Hitty and choose your shell** in Settings. Windows supports PowerShell, CMD, and a custom Cmder/Clink startup command.
3. **Open your project and start an agent** such as `codex`, `claude`, or `gemini`. Use tabs and split panes for parallel work; open files alongside the terminal to review the result.

| Platform | Package | Run |
| --- | --- | --- |
| Windows x64 | `hitty-*-windows-x86_64-setup.exe` / `hitty-*-windows-x86_64.zip` | Install normally, or extract the entire ZIP and open `hitty-app.exe`. |
| macOS Apple Silicon | `hitty-*-macos-arm64.dmg` | Drag **Hitty** into Applications. |
| macOS Intel | `hitty-*-macos-x86_64.dmg` | Drag **Hitty** into Applications. |
| Linux x64 | `hitty-*-linux-x86_64.AppImage` | Make it executable, then run it. A `.tar.gz` archive is also available. |

Windows packages are unsigned. macOS packages are ad-hoc signed and are not
notarized, so the operating system may block the first launch. Linux archive
builds need the system libraries listed in the [installation guide](docs/getting-started/installation.mdx).
Every release includes `checksums.txt`.

## Core capabilities

### Find the session that needs you

Pin a project and fold the others. Local projects can show their own logos.
To use folders instead, turn off **Settings → Window & Tabs → Use project icons**.
Each session shows its status beside the title, with the agent and Git branch below.

| In the sidebar | What it means |
| --- | --- |
| Red question mark · **Input** | The agent needs an answer or permission. |
| Blue ring · **Working** | The agent is still working. |
| Green check · **Done** | A result is ready and you haven’t read it yet. |
| Grey dot | Hitty recognizes the agent but has no status report yet. |

Viewing a result clears its green check. In a folded project, grey dots represent
idle agents, viewed results and agents that haven’t reported a status yet.
After a minute of inactivity, the session shows the time since its last activity
(`1m`, `2h`, `3d`). Opening the session doesn't restart the clock.

A folded project shows up to four status dots. Requests for input come first,
so a red dot stays visible even when other sessions are busy.

### Sessions that outlive the window

A background server owns your shells and running processes. Close and reopen the
window to reattach to the same sessions. After a server or machine restart,
Hitty restores saved workspaces and scrollback and can resume supported agent
conversations when their session IDs are known. A reboot does not keep the
original shell processes alive.

Hitty remembers your [workspace layout](docs/getting-started/concepts.mdx)
across [tabs and splits](docs/window/tabs-and-splits.mdx).

### Follow agents across panes

Hitty recognizes Claude Code, Codex, Gemini, Cursor, OpenCode, and other agents.
Desktop notifications, tray indicators, and sounds let you follow their progress
while you work elsewhere.

Agent panes show their name above the terminal. Enable task titles in
Settings → Window & Tabs to add the task name supplied by the agent. Desktop
notifications also use the source agent's task title when available.

Send a selection or repository diff to the active agent from the command palette.
Use the CLI to inspect agent status or wait for a state change. Available status
and conversation-resume details depend on the agent and its integration.
[Agent status](docs/agents/status.mdx) · [Session restore](docs/agents/sessions.mdx)

### A terminal that works with your shell

Get multiline prompt editing, history suggestions, completion, searchable
scrollback, and file and URL links. Shell integration supports PowerShell,
bash, zsh, fish, and Windows CMD/Clink, including Cmder startup scripts.
PowerShell and Clink history remain available through history search.

Choose the shell, arguments, fonts, theme, and shortcuts that fit your workflow.
[Shell integration](docs/reference/shell-integration.mdx) · [Prompt editing](docs/terminal/prompt.mdx)

### Choose herdr-core for local terminals

Open **Settings → Terminal → Terminal engine** to enable an installed compatible
herdr-core, or install and enable the verified official distribution. New local
panes use the selected engine with your existing shell and startup configuration.
Existing panes keep their engine and running tasks; SSH and WSL keep their
current backends.

Hitty reconnects hc panes to their original terminals and reports their actual
engine through `hitty pane ls --json`. It reuses the shared core and manages only
its own terminals. Installation, compatibility checks, and fallback behavior are
described in [Terminal engine settings](docs/customization/settings.mdx#terminal-engine).

With the supported Agent hooks installed, `hitty ask right "review my diff"`
sends a task to the neighboring Agent and returns its complete, correlated
answer. A timeout returns a request ID for `hitty wait %PANE --request ID`, which
continues waiting without resending. Permission prompts remain with the user.
[Agent collaboration](docs/cli/reference.mdx)

### Read, edit, and review beside your terminal

Keep several files open in document tabs, with separate edits and preview modes.
Markdown preview supports Mermaid diagrams, code copying, front matter, and
custom reading themes. Double-click a standalone Markdown image to zoom in,
then drag to pan. Local HTML previews use WebView2 on Windows and WKWebView
on macOS. Reports over 4 MiB open in preview only. Linux opens HTML as source
up to the 4 MiB editor limit.

Drag one or more local files from **Files** into a browser or editor to copy
them. Hover over a file or folder to see its full name.
Search source, review Git changes in split or unified diffs, inspect
commit history, and manage worktrees. Expand a document to fill the workspace and
restore it when you return to the terminal.

The right panel keeps Info, Outline, Git, and Files beside the terminal and your
documents. Outline lists a document's headings, an agent conversation's turns, or
recorded shell commands, and jumps to the one you pick. With the panel open, a
Markdown preview with at least two headings automatically shows its outline.
The current section is highlighted as you scroll. Closing the document restores
your previous panel view.
[Markdown themes](docs/customization/markdown-themes.mdx) · [Git review](docs/git/source-control.mdx) · [Right panel](docs/window/side-panel.mdx)

<table>
  <tr>
    <td><img src="assets/screenshots/hitty/editor-light.png" alt="Hitty source editor with file tabs, breadcrumbs, and syntax highlighting" width="100%" /></td>
    <td><img src="assets/screenshots/hitty/html-preview-light.png" alt="Hitty rendering a local HTML document beside its project files" width="100%" /></td>
  </tr>
  <tr>
    <td align="center">Source editor</td>
    <td align="center">Local HTML preview</td>
  </tr>
</table>

### Local, SSH, and WSL workspaces

Connect through saved SSH profiles with key authentication, jump hosts, SFTP,
and port forwarding. Remote workspaces keep terminals, files, and Git operations
on the machine that owns them. Reconnect to a running remote server without
recreating its sessions.

On Windows, connect to WSL distributions using the bundled Linux server. Choose
SSH and WSL connections in the desktop interface; the CLI can address established
remote links. [SSH](docs/remote/ssh.mdx) · [Remote workspaces](docs/remote/workspaces.mdx)

### Scriptable from the command line

The bundled `hitty` command lets scripts and agents inspect workspaces, run
commands, send input, and read terminal output. Start Hitty once, then try:

```sh
hitty doctor                 # inspect the installation and server
hitty ls                     # list workspaces
hitty agents                 # show agent states
hitty run -- cargo test      # stream output and return the command's exit code
hitty pane ls --json          # get pane addresses for scripts
```

Use a pane ID returned by `hitty pane ls` with `hitty send`, `hitty capture`,
or `hitty wait`. Add `--json` for machine-readable output.
[CLI guide](docs/cli/overview.mdx) · [Command reference](docs/cli/reference.mdx)

## Make it yours

Most preferences are available in Settings. Default terminal typography is
**Hack, 15 px, 1.4 line height**, with a light theme. On Windows, the default shell
is PowerShell 7 when available, otherwise Windows PowerShell. Cmder is configured
as `cmd.exe` with your own `/k` initialization script.

| Platform | Configuration |
| --- | --- |
| Windows | `%APPDATA%\hitty\config.json` |
| macOS / Linux | `~/.config/hitty/config.json` |

Use `HITTY_CONFIG_DIR` or `--config-dir` for a separate configuration.
[Settings](docs/customization/settings.mdx) · [Fonts](docs/customization/fonts.mdx) · [Themes](docs/customization/themes.mdx)

## Build and contribute

Hitty is written in Rust with a GPU-rendered native interface. Use stable Rust,
MSVC C++ tools and the Windows SDK on Windows, or Xcode command line tools on
macOS. Linux needs the [native development libraries](docs/getting-started/installation.mdx#building-from-source).

```sh
git clone https://github.com/cloudy-liu/hitty.git
cd hitty
cargo build --locked --workspace --bins --features updater
cargo dev
```

`cargo dev` uses `.hitty-dev` for isolated application settings. Run
`cargo fmt --all -- --check` and `cargo test --locked --workspace --features updater`
before submitting code changes. On Windows, the full test suite also needs
Git for Windows' `usr/bin` utilities on the test process's PATH.

Report bugs and propose changes in [GitHub Issues](https://github.com/cloudy-liu/hitty/issues).
Pull requests target this repository's `main` branch. See [contributor guidance](AGENTS.md).

## Credits and license

Hitty builds on [tty7](https://github.com/l0ng-ai/tty7) and is distributed under
the [Apache License 2.0](LICENSE). Original copyright and attribution notices
are retained; the exact source revision and import details are recorded in
[source provenance](docs/provenance/source-baseline.md).

Thanks to the projects and contributors behind the terminal, interface, and assets:

- [GPUI / Zed](https://github.com/zed-industries/zed), [gpui-component](https://github.com/longbridge/gpui-component), and [Alacritty](https://github.com/alacritty/alacritty) for core building blocks.
- [Herdr](https://github.com/herdrdev/herdr) for the Apache-2.0 agent screen-detection manifests; [provenance](assets/agent-detection/README.md).
- Miguel Solorio's [Symbols](https://github.com/miguelsolorio/vscode-symbols) for file icons; [MIT license](assets/file-icons/symbols/LICENSE).
- [Hack](https://sourcefoundry.org/hack/) for the bundled font; [font licenses](assets/fonts/hack/LICENSE.md).
- GitHub, Primer, and Atom One Dark contributors for reading and editor styles; [Markdown notices](assets/markdown-themes/GITHUB-NOTICE) and [editor theme licenses](assets/editor-themes/README.md).
- Microsoft for the Windows ConPTY components; [MIT license](assets/windows/conpty/LICENSE.txt).

Third-party components and assets retain their respective licenses and notices.
