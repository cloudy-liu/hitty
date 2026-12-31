# A tour of Hitty

Find the agent that needs a reply, check its branch, and review the changes.
Your terminal sessions keep running when you close the window.

## Read, edit, and preview

Open several files in document tabs. Each file keeps its edits and selected mode.
Use **Preview / Markdown** or **Preview / HTML** beside the path to switch views.
Saved local HTML opens in the system browser engine on Windows and macOS.

```mermaid
flowchart LR
    A[Agent sessions] --> B[Project files]
    B --> C[Source editor]
    B --> D[Markdown and HTML]
```

> [!TIP]
> Pin your current project and fold the others. Your sessions stay open.

## Read the sidebar

| Sidebar | Meaning |
| --- | --- |
| Red question mark | Needs a reply or permission |
| Blue ring | Working on a turn |
| Green check | Finished, with an unread result |
| Grey dot | No status report yet |

Fold a project to see its status dots. A red dot comes first when any agent needs input.

## Choose your theme

- Source syntax uses GitHub Light or Atom One Dark over the app's background.
- Source font, size, and line height are independent of terminal typography.
- GitHub is the built-in Markdown theme; v2 YAML packages add custom themes.
- The file tree shows dotfiles and uses Symbols file and folder icons.
