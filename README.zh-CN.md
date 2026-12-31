<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/hitty-logo-dark.svg" />
  <img src="assets/hitty-logo-light.svg" alt="Hitty" width="240" />
</picture>

**为编码 Agent 准备的终端工作台。**

把持久会话、Agent 状态、项目文件和远程工作放进同一个原生应用。

[![Release](https://img.shields.io/github/v/release/cloudy-liu/hitty)](https://github.com/cloudy-liu/hitty/releases/latest)
[![CI](https://github.com/cloudy-liu/hitty/actions/workflows/ci.yml/badge.svg)](https://github.com/cloudy-liu/hitty/actions/workflows/ci.yml)
[![License: Apache-2.0](https://img.shields.io/badge/license-Apache--2.0-blue)](LICENSE)

[**下载**](https://github.com/cloudy-liu/hitty/releases/latest) · [使用文档](docs/index.mdx) · [问题反馈](https://github.com/cloudy-liu/hitty/issues)

[English](README.md) · **简体中文**

</div>

同时运行多个编码 Agent 时，看一眼左侧栏，就知道哪个会话在等你回复、它在哪个分支上工作。点开会话，在终端旁查看代码改动或项目文件。关掉窗口，任务仍会继续运行。

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/hitty/workspace-dark.png" />
  <img src="assets/screenshots/hitty/workspace-light.png" alt="Hitty 左侧栏按项目分组。Review permissions 等待输入，Implement file tabs 正在运行，Read the results 已完成。中间是 Markdown 预览，右侧是大纲。" width="100%" />
</picture>

*在这张 Windows 实机截图中，**Review permissions** 旁的红色问号表示会话正在等你回复。[示例会话与截图说明](assets/screenshots/hitty/README.md)。*

## 快速开始

1. 从 [GitHub Releases](https://github.com/cloudy-liu/hitty/releases/latest) **下载适合你系统的包**。
2. **打开 Hitty，在设置中选择 shell**。Windows 支持 PowerShell、CMD，以及自定义 Cmder/Clink 启动命令。
3. **打开项目，启动 `codex`、`claude`、`gemini` 等 Agent**。使用标签页和分屏并行工作，在终端旁打开文件检查结果。

| 平台 | 文件 | 启动方式 |
| --- | --- | --- |
| Windows x64 | `hitty-*-windows-x86_64-setup.exe` / `hitty-*-windows-x86_64.zip` | 正常安装，或完整解压 ZIP 后运行 `hitty-app.exe`。 |
| macOS Apple Silicon | `hitty-*-macos-arm64.dmg` | 将 **Hitty** 拖入 Applications。 |
| macOS Intel | `hitty-*-macos-x86_64.dmg` | 将 **Hitty** 拖入 Applications。 |
| Linux x64 | `hitty-*-linux-x86_64.AppImage` | 赋予执行权限后运行；也提供 `.tar.gz` 压缩包。 |

Windows 包未签名；macOS 使用 ad-hoc 签名，尚未公证，系统可能阻止首次启动。Linux 压缩包需要[安装文档](docs/getting-started/installation.mdx)中列出的系统库。每次发布均附带 `checksums.txt`。

## 核心能力

### 从左侧栏找到需要回复的会话

把常用项目置顶，其他项目可以折叠。本地项目可以显示自己的图标。想统一显示文件夹时，关闭「设置 → 窗口与标签页 → 使用项目图标」即可。会话状态显示在标题右侧，Agent 图标和 Git 分支在下一行。

| 侧边栏标记 | 含义 |
| --- | --- |
| 红色问号 · **需要输入** | Agent 在等你回答问题或批准操作。 |
| 蓝色圆环 · **运行中** | Agent 正在处理任务。 |
| 绿色对勾 · **已完成** | 这一轮已有结果，你还没查看。 |
| 灰色圆点 | Hitty 已识别出 Agent，暂时还没收到状态。 |

查看结果后，绿色对勾会消失。折叠项目中的灰点表示 Agent 空闲、结果已读或尚未上报状态。距最近一次活动满一分钟后，会话右侧显示经过的时间（如 `1m`、`2h`、`3d`）。打开会话不会重新计时。

折叠项目后，项目名旁最多显示四个状态点。需要输入的会话排在最前面，即使其他任务还在运行，也能看到红点。

### 窗口关闭，工作继续

后台服务持有 shell 和运行中的进程。关闭后重新打开窗口，可以接回原来的会话。服务或电脑重启后，Hitty 会恢复保存的工作区和终端屏幕，并在已知会话 ID 时恢复受支持的 Agent 对话。电脑重启不会让原来的 shell 进程继续运行。

Hitty 会记住[工作区布局](docs/getting-started/concepts.mdx)，包括[标签页和分屏](docs/window/tabs-and-splits.mdx)。

### 跟进多个窗格里的 Agent

Hitty 能识别 Claude Code、Codex、Gemini、Cursor、OpenCode 等编码 Agent。切换到其他应用后，也能通过桌面通知、托盘提醒和声音了解任务进展。

Agent 窗格在终端上方显示名称。在“设置 → 窗口与标签页”中开启任务标题后，还能看到 Agent 写入的当前任务名称。桌面通知也会优先使用来源 Agent 的任务标题。

命令面板可以把选区或仓库 diff 发送给当前 Agent；CLI 可以查询状态，或等待状态变化。状态细节和对话恢复能力取决于具体 Agent 及其集成方式。[Agent 状态](docs/agents/status.mdx) · [会话恢复](docs/agents/sessions.mdx)

### 保留熟悉的 shell，改善终端操作

支持多行提示符编辑、历史建议、补全、终端搜索，以及文件和网址链接。Shell 集成覆盖 PowerShell、bash、zsh、fish 和 Windows CMD/Clink，也支持 Cmder 初始化脚本。历史搜索可以读取 PowerShell 和 Clink 的历史记录。

按自己的习惯设置 shell 程序、启动参数、字体、主题和快捷键。[Shell 集成](docs/reference/shell-integration.mdx) · [提示符编辑](docs/terminal/prompt.mdx)

### 使用 herdr-core 运行本地终端

在 **设置 → 终端 → 终端引擎** 中启用已安装的兼容 herdr-core；未安装时，可以一键安装并启用经过校验的官方版本。新建本地窗格使用所选引擎，继续使用原有 shell 和启动配置。已有窗格保留原引擎和运行中的任务，SSH 与 WSL 保持现有后端。

Hitty 将 hc 窗格重连到原来的终端，并通过 `hitty pane ls --json` 显示实际引擎。它复用共享 core，只管理自己创建的终端。[终端引擎设置](docs/customization/settings.mdx#terminal-engine)介绍了安装、兼容性检查和降级规则。

安装受支持的 Agent hooks 后，`hitty ask right "检查我的 diff"` 可以向右侧 Agent 发送任务，并取得与本次请求对应的完整回答。等待超时会返回请求 ID，使用 `hitty wait %PANE --request ID` 可以继续等待，不会重复发送任务。权限提示仍由用户处理。[Agent 协作](docs/cli/reference.mdx)

### 在终端旁阅读、编辑和审查

用文档标签同时打开多个文件，各自保留编辑内容和预览模式。Markdown 预览支持 Mermaid 图表、代码复制、front matter 和自定义阅读主题。双击独立成行的图片可以放大，再用鼠标拖动查看细节。

本地 HTML 预览在 Windows 上使用 WebView2，在 macOS 上使用 WKWebView。这两个平台可以直接预览超过 4 MiB 的报告，但不能编辑源码。Linux 只提供源码视图，文件大小上限为 4 MiB。

从「文件」视图把一个或多个本地文件拖到浏览器或编辑器，原文件会保留在原处。悬停即可查看完整的文件名或文件夹名。你也可以搜索源码、查看并排或统一布局的 Git diff、阅读提交历史和管理 worktree。

右侧面板提供信息、大纲、Git 和文件四种视图。大纲可以跳转到文档标题、Agent 对话轮次或记录下来的 shell 命令。面板展开时，预览含两个及以上标题的 Markdown 文档会自动显示大纲，并随滚动高亮当前章节。关闭文档后，面板回到原先的视图。[Markdown 主题](docs/customization/markdown-themes.mdx) · [Git 审查](docs/git/source-control.mdx) · [右侧面板](docs/window/side-panel.mdx)

<table>
  <tr>
    <td><img src="assets/screenshots/hitty/editor-light.png" alt="Hitty 源码编辑器：文件标签、路径导航和语法高亮" width="100%" /></td>
    <td><img src="assets/screenshots/hitty/html-preview-light.png" alt="Hitty 中的本地 HTML 页面预览" width="100%" /></td>
  </tr>
  <tr>
    <td align="center">源码编辑</td>
    <td align="center">本地 HTML 预览</td>
  </tr>
</table>

### 本地、SSH 与 WSL 工作区

通过保存的 SSH 配置连接主机，支持密钥认证、跳板机、SFTP 和端口转发。远程工作区的终端、文件和 Git 操作留在对应机器上；重新连接仍在运行的远程服务时，可以接回原会话。

Windows 包内置 Linux server，可用于连接 WSL 发行版。SSH 和 WSL 连接从桌面界面建立；CLI 可以操作已建立的远程连接。[SSH](docs/remote/ssh.mdx) · [远程工作区](docs/remote/workspaces.mdx)

### 用 CLI 驱动工作台

内置的 `hitty` 命令让脚本和 Agent 查询工作区、运行命令、发送输入、读取终端输出。先启动一次 Hitty，再尝试：

```sh
hitty doctor                 # 检查安装和后台服务
hitty ls                     # 列出工作区
hitty agents                 # 查看 Agent 状态
hitty run -- cargo test      # 输出测试结果，并返回命令退出码
hitty pane ls --json          # 获取脚本可用的面板地址
```

将 `hitty pane ls` 返回的面板 ID 交给 `hitty send`、`hitty capture` 或 `hitty wait`。添加 `--json` 可获得机器可读结果。[CLI 指南](docs/cli/overview.mdx) · [命令参考](docs/cli/reference.mdx)

## 配置成你习惯的样子

大多数选项可以在设置中修改。终端默认使用 **Hack 字体、15 px 字号、1.4 倍行高和浅色主题**。Windows 优先使用 PowerShell 7，未安装时使用 Windows PowerShell。使用 Cmder 时，将 shell 配置为 `cmd.exe`，再填入自己的 `/k` 初始化脚本。

| 平台 | 配置位置 |
| --- | --- |
| Windows | `%APPDATA%\hitty\config.json` |
| macOS / Linux | `~/.config/hitty/config.json` |

使用 `HITTY_CONFIG_DIR` 或 `--config-dir` 指定独立配置目录。[设置](docs/customization/settings.mdx) · [字体](docs/customization/fonts.mdx) · [主题](docs/customization/themes.mdx)

## 构建与贡献

Hitty 使用 Rust 编写，以 GPU 渲染原生界面。需要 stable Rust；Windows 还需要 MSVC C++ 构建工具和 Windows SDK，macOS 需要 Xcode command line tools，Linux 需要[对应的开发库](docs/getting-started/installation.mdx#building-from-source)。

```sh
git clone https://github.com/cloudy-liu/hitty.git
cd hitty
cargo build --locked --workspace --bins --features updater
cargo dev
```

`cargo dev` 使用隔离的 `.hitty-dev` 配置目录。提交代码前运行 `cargo fmt --all -- --check` 和 `cargo test --locked --workspace --features updater`。Windows 完整测试还需要把 Git for Windows 的 `usr/bin` 工具目录加入测试进程 PATH。

通过 [GitHub Issues](https://github.com/cloudy-liu/hitty/issues) 报告问题或提出建议。PR 提交到本仓库的 `main` 分支，详见[贡献指南](AGENTS.md)。

## 致谢与许可证

Hitty 基于 [tty7](https://github.com/l0ng-ai/tty7) 持续开发，采用 [Apache License 2.0](LICENSE)。原始版权和署名均予以保留，具体源码版本及导入说明见[来源记录](docs/provenance/source-baseline.md)。

感谢以下项目及其贡献者提供的基础能力与资源：

- [GPUI / Zed](https://github.com/zed-industries/zed)、[gpui-component](https://github.com/longbridge/gpui-component) 与 [Alacritty](https://github.com/alacritty/alacritty)：界面和终端基础组件。
- [Herdr](https://github.com/herdrdev/herdr)：Apache-2.0 许可的 Agent 屏幕识别规则，[来源说明](assets/agent-detection/README.md)。
- Miguel Solorio 的 [Symbols](https://github.com/miguelsolorio/vscode-symbols)：文件图标，[MIT 许可证](assets/file-icons/symbols/LICENSE)。
- [Hack](https://sourcefoundry.org/hack/)：内置字体，[字体许可证](assets/fonts/hack/LICENSE.md)。
- GitHub、Primer 和 Atom One Dark 的贡献者：阅读及源码配色，[Markdown 归属声明](assets/markdown-themes/GITHUB-NOTICE)与[编辑器主题许可证](assets/editor-themes/README.md)。
- Microsoft：Windows ConPTY 组件，[MIT 许可证](assets/windows/conpty/LICENSE.txt)。

第三方组件和素材分别保留各自的许可证与归属声明。
