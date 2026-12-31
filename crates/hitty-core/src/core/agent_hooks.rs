use std::io;
use std::io::{IsTerminal as _, Read as _};
use std::path::{Path, PathBuf};

use crate::core::cli_agent::{AGENT_EVENT_SENTINEL, CLIAgent};
use crate::host::Host;

pub const HITTY_ENV_MARKER: &str = "HITTY";

/// Only the daemon calls this, after routing and accepting a hook. The helper
/// receives an explicit target PID; inherited HITTY_PANE is never consulted.
pub(crate) fn publish_to_process_terminal(pid: u32, bytes: &[u8]) -> io::Result<()> {
    #[cfg(unix)]
    {
        let output = std::process::Command::new("ps")
            .args(["-o", "tty=", "-p", &pid.to_string()])
            .output()?;
        let tty = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if tty.is_empty() || tty == "?" || tty == "??" || tty.contains("..") {
            return Err(io::Error::other("target process has no terminal"));
        }
        if write_dev(
            &PathBuf::from("/dev").join(tty.trim_start_matches("/dev/")),
            bytes,
        ) {
            return Ok(());
        }
        Err(io::Error::other("cannot write target terminal"))
    }
    #[cfg(windows)]
    {
        use std::io::Write as _;
        use std::os::windows::process::CommandExt as _;
        use std::process::{Command, Stdio};
        let mut child = Command::new(std::env::current_exe()?)
            .args(["agent-state-output", &pid.to_string()])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(0x0800_0000)
            .spawn()?;
        child
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("no status helper input"))?
            .write_all(bytes)?;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        loop {
            if let Some(status) = child.try_wait()? {
                return if status.success() {
                    Ok(())
                } else {
                    Err(io::Error::other("target console write failed"))
                };
            }
            if std::time::Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "target console publication timed out",
                ));
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
}

pub fn run_state_output(pid: &str) -> bool {
    let Ok(pid) = pid.parse::<u32>() else {
        return false;
    };
    let mut bytes = Vec::new();
    if std::io::stdin().take(1024).read_to_end(&mut bytes).is_err() {
        return false;
    }
    if !bytes.starts_with(b"\x1b]7501;") || !bytes.ends_with(b"\x1b\\") {
        return false;
    }
    #[cfg(windows)]
    {
        attach_and_write(pid, &bytes)
    }
    #[cfg(unix)]
    {
        publish_to_process_terminal(pid, &bytes).is_ok()
    }
}

pub(crate) fn hc_status_sequence(
    agent: Option<CLIAgent>,
    status: Option<crate::core::cli_agent::AgentStatus>,
    event: crate::core::cli_agent::AgentEventKind,
) -> Option<Vec<u8>> {
    use crate::core::cli_agent::{AgentEventKind, AgentStatus};
    if event == AgentEventKind::SessionEnd {
        return Some(b"\x1b]7501;state=clear\x1b\\".to_vec());
    }
    let state = match status? {
        AgentStatus::Idle | AgentStatus::Done => "idle",
        AgentStatus::Working => "working",
        AgentStatus::Waiting => "blocked",
        AgentStatus::Error => "error",
    };
    let kind = match event {
        AgentEventKind::PermissionRequest => ":kind=permission",
        AgentEventKind::QuestionAsked => ":kind=question",
        _ => "",
    };
    Some(format!("\x1b]7501;state={state}:app={}{kind}\x1b\\", agent?.slug()).into_bytes())
}

const GROK_HOOK_ENV: &str = "GROK_HOOK_EVENT";

const MAX_STDIN: u64 = 4 * 1024 * 1024;

pub fn try_run_from_args_os() -> bool {
    let mut args = std::env::args_os().skip(1);
    if args.next().as_deref() != Some(std::ffi::OsStr::new("agent-hook")) {
        return false;
    }
    if let (Some(agent), Some(event)) = (
        args.next().and_then(|a| a.into_string().ok()),
        args.next().and_then(|a| a.into_string().ok()),
    ) {
        run_agent_hook(&agent, &event);
    }
    true
}

pub fn run_agent_hook(agent: &str, event: &str) {
    let agent = effective_agent(agent, std::env::var_os(GROK_HOOK_ENV).is_some());
    // Hold a cloned pipe handle before detach_console() or the controlling-tty
    // fallback calls FreeConsole/AttachConsole, which resets STD_OUTPUT_HANDLE
    // and causes Rust std to discard stdout writes as no-ops.
    let _reply_guard = (agent == "antigravity").then(AntigravityHookStdout::capture);
    detach_console();
    if std::env::var_os(HITTY_ENV_MARKER).is_none() {
        return;
    }
    let mut input = Vec::new();
    if !std::io::stdin().is_terminal() {
        if std::io::stdin()
            .take(MAX_STDIN + 1)
            .read_to_end(&mut input)
            .is_err()
        {
            eprintln!("hitty: could not read agent hook payload; complete reply unavailable");
            return;
        }
    }
    // A partial JSON document has no trustworthy session/turn identity. Drop
    // it explicitly instead of inventing an anonymous Stop for the wrong turn.
    if input.len() as u64 > MAX_STDIN {
        eprintln!("hitty: agent hook payload exceeds 4 MiB; complete reply unavailable");
        return;
    }
    let Ok(input) = String::from_utf8(input) else {
        eprintln!("hitty: agent hook payload is not UTF-8; complete reply unavailable");
        return;
    };
    let Some(body) = hook_body(agent, event, &input) else {
        return;
    };

    if let Some(pane) = daemon_pane() {
        let sent =
            crate::client::PaneClient::local().report_agent_event(pane, std::process::id(), &body);
        // The inherited console can belong to another Codex client. A failed
        // acknowledgement also does not mean the daemon missed the event.
        if sent.is_ok() || agent == "codex" {
            return;
        }
    }
    write_to_controlling_tty(&hook_sequence(&without_reply(&body)));
}

/// The report as it may be written into a terminal: everything but the reply.
///
/// The reply is the one field with no bound a terminal can live with. The OSC
/// tokenizer abandons a payload past 8 KiB instead of truncating it, so an
/// answer of ordinary length would cost the whole `stop` — the status change
/// and the turn boundary the outline is built from. Only the socket carries
/// it; a pane reached through its terminal alone reports the turn and no text.
pub(crate) fn without_reply(body: &str) -> std::borrow::Cow<'_, str> {
    let Ok(serde_json::Value::Object(mut fields)) = serde_json::from_str(body) else {
        return body.into();
    };
    match fields.remove("reply") {
        Some(_) => serde_json::Value::Object(fields).to_string().into(),
        None => body.into(),
    }
}

fn daemon_pane() -> Option<u64> {
    // Resolve the inherited pane only against its explicitly named daemon.
    std::env::var_os("HITTY_CONFIG_DIR").filter(|dir| !dir.is_empty())?;
    std::env::var("HITTY_PANE").ok()?.trim().parse().ok()
}

#[cfg(not(unix))]
fn detach_console() {
    use windows_sys::Win32::System::Console::FreeConsole;
    unsafe {
        FreeConsole();
    }
}

#[cfg(unix)]
fn detach_console() {}

/// Antigravity parses hook stdout strictly as protojson and logs empty stdout
/// as a failure. Its global `hooks.json` also loads hooks in non-hitty panes,
/// so every exit path — including the missing-`HITTY` early return — answers
/// `{}`, the no-op result for each event hitty installs.
struct AntigravityHookStdout {
    #[cfg(windows)]
    pipe: Option<std::fs::File>,
    #[cfg(not(windows))]
    stdout: std::io::Stdout,
}

impl AntigravityHookStdout {
    fn capture() -> Self {
        #[cfg(windows)]
        {
            use std::os::windows::io::AsHandle as _;
            let pipe = (!std::io::stdout().is_terminal())
                .then(|| {
                    std::io::stdout()
                        .as_handle()
                        .try_clone_to_owned()
                        .ok()
                        .map(std::fs::File::from)
                })
                .flatten();
            Self { pipe }
        }
        #[cfg(not(windows))]
        {
            Self {
                stdout: std::io::stdout(),
            }
        }
    }
}

impl Drop for AntigravityHookStdout {
    fn drop(&mut self) {
        use std::io::Write as _;
        #[cfg(windows)]
        if let Some(pipe) = self.pipe.as_mut() {
            let _ = pipe.write_all(b"{}\n");
            let _ = pipe.flush();
            return;
        }
        #[cfg(not(windows))]
        {
            let _ = self.stdout.write_all(b"{}\n");
            let _ = self.stdout.flush();
        }
    }
}

fn effective_agent(agent: &str, ran_by_grok: bool) -> &str {
    if ran_by_grok && agent != "antigravity" {
        "grok"
    } else {
        agent
    }
}

fn effective_event<'a>(agent: &str, event: &'a str, stdin_json: &str) -> Option<&'a str> {
    // Qoder, its China build and CodeBuddy also emit SessionStart after
    // compacting the active turn. Preserve its status until a real turn or
    // session boundary arrives.
    if matches!(agent, "qodercli" | "qoderclicn" | "codebuddy")
        && event == "session-start"
        && let Ok(payload) = serde_json::from_str::<serde_json::Value>(stdin_json)
        && payload.get("source").and_then(|value| value.as_str()) == Some("compact")
    {
        return None;
    }
    if matches!(agent, "grok" | "droid") && event == "notification" {
        let blocks = stdin_json.contains("elicitation_dialog")
            || (agent == "droid" && stdin_json.contains("permission_prompt"));
        return blocks.then_some("permission-request");
    }
    if agent == "claude" && event == "notification" {
        let payload: serde_json::Value = serde_json::from_str(stdin_json).ok()?;
        return match payload["notification_type"].as_str() {
            Some("permission_prompt") => Some("permission-request"),
            Some("elicitation_dialog") => Some("question-asked"),
            _ => None,
        };
    }
    Some(event)
}

fn hook_body(agent: &str, event: &str, input: &str) -> Option<String> {
    if agent != "antigravity" {
        return Some(build_hook_body(
            agent,
            effective_event(agent, event, input)?,
            input,
        ));
    }
    // A truncated or malformed Stop is never proof of completion.
    let payload: serde_json::Value =
        serde_json::from_str(crate::core::config::strip_bom(input)).ok()?;
    let event = agy_event(event, &payload)?;
    Some(encode_hook_body(agent, event, &payload))
}

fn agy_event<'a>(event: &'a str, payload: &serde_json::Value) -> Option<&'a str> {
    // Workers have their own Stop(true). Only the coordinator owns the pane.
    let id = payload["conversationId"].as_str()?.trim();
    let root = payload["rootConversationId"].as_str().unwrap_or("").trim();
    if id.is_empty() || (!root.is_empty() && root != id) {
        return None;
    }

    let interrupted = matches!(
        payload["terminationReason"].as_str(),
        Some("ERROR" | "USER_CANCELED")
    );
    Some(match event {
        "prompt-submit" if payload["invocationNum"].as_u64().is_some_and(|n| n > 0) => {
            "tool-complete"
        }
        "stop" => match payload["fullyIdle"].as_bool()? {
            false => "tool-complete",
            // Reset to idle without a completion notification.
            true if interrupted => "session-start",
            true => "stop",
        },
        _ => event,
    })
}

#[cfg(test)]
pub(crate) fn build_hook_sequence(agent: &str, event: &str, stdin_json: &str) -> Vec<u8> {
    hook_sequence(&build_hook_body(agent, event, stdin_json))
}

pub(crate) fn hook_sequence(body: &str) -> Vec<u8> {
    format!("\x1b]777;notify;{AGENT_EVENT_SENTINEL};{body}\x07").into_bytes()
}

fn build_hook_body(agent: &str, event: &str, stdin_json: &str) -> String {
    // Windows PowerShell prefixes UTF8-encoded native stdin with a BOM.
    // Preserve the payload's caller/session fields instead of falling back
    // to the command's agent name when serde_json rejects that prefix.
    let payload: serde_json::Value =
        serde_json::from_str(crate::core::config::strip_bom(stdin_json))
            .unwrap_or(serde_json::json!({}));
    encode_hook_body(agent, event, &payload)
}

fn encode_hook_body(agent: &str, event: &str, payload: &serde_json::Value) -> String {
    // Cursor imports Claude hook commands but sends its native payload.
    // Environment markers can also be inherited by a genuine Claude child.
    let agent = if agent == "claude"
        && payload
            .get("cursor_version")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|version| !version.trim().is_empty())
    {
        "cursor"
    } else {
        agent
    };
    let mut body = serde_json::json!({
        "v": 1,
        "agent": agent,
        "event": event,
    });
    for (key, alias) in [
        ("session_id", "sessionId"),
        ("session_id", "conversationId"),
        ("message", "message"),
        ("cwd", "cwd"),
        // Goose spells the working directory its own way.
        ("cwd", "working_dir"),
        ("source", "source"),
        ("turn_id", "turnId"),
    ] {
        if let Some(v) = payload
            .get(key)
            .or_else(|| payload.get(alias))
            .and_then(|v| v.as_str())
            .filter(|v| !v.is_empty())
        {
            body[key] = serde_json::Value::String(v.to_string());
        }
    }
    let prompt_keys: &[&str] = if event == "prompt-submit" {
        &["prompt", "userPrompt", "user_prompt", "lastUserInput"]
    } else {
        &["prompt", "userPrompt", "user_prompt"]
    };
    if let Some(prompt) = prompt_keys
        .iter()
        .find_map(|k| payload.get(*k))
        .and_then(|v| v.as_str())
        .and_then(prompt_label)
    {
        body["prompt"] = serde_json::Value::String(prompt);
    }
    // Claude Code and Codex hand a `Stop` hook the turn's final answer. It is
    // what a peer that asked this agent something is waiting for, and reading
    // it here beats reading it off a screen that has already scrolled.
    if event == "stop"
        && let Some(reply) = payload
            .get("last_assistant_message")
            .and_then(|v| v.as_str())
            .filter(|reply| !reply.trim().is_empty())
    {
        if reply.len() > crate::daemon::collaboration::MAX_REPLY_BYTES {
            body["reply_error"] = "oversized_reply".into();
        } else {
            body["reply"] = serde_json::Value::String(reply.to_string());
        }
        if agent == "claude" && body.get("prompt").is_none() {
            for attempt in 0..5 {
                if let Some(prompt) =
                    claude_reply_prompt(&payload, reply).and_then(|p| prompt_label(&p))
                {
                    body["prompt"] = prompt.into();
                    break;
                }
                if payload.get("transcript_path").is_none() {
                    break;
                }
                if attempt < 4 {
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
            }
        }
    }
    body.to_string()
}

/// Claude Stop has no turn id. Bind its exact final message to the preceding
/// real user prompt in the agent's own transcript. Tool results are not turns.
fn claude_reply_prompt(payload: &serde_json::Value, reply: &str) -> Option<String> {
    let path = payload.get("transcript_path")?.as_str()?;
    let file = std::fs::File::open(path).ok()?;
    if file.metadata().ok()?.len() > 64 * 1024 * 1024 {
        return None;
    }
    use std::io::BufRead as _;
    let mut prompt = None;
    let mut matched = None;
    for line in std::io::BufReader::new(file).lines().map_while(Result::ok) {
        let Ok(item) = serde_json::from_str::<serde_json::Value>(&line) else {
            continue;
        };
        if item
            .get("sessionId")
            .and_then(|s| s.as_str())
            .zip(payload.get("session_id").and_then(|s| s.as_str()))
            .is_some_and(|(a, b)| a != b)
        {
            continue;
        }
        let message = &item["message"];
        let content = &message["content"];
        let text = content.as_str().map(str::to_owned).or_else(|| {
            let blocks = content.as_array()?;
            let texts: Vec<_> = blocks
                .iter()
                .filter(|b| b["type"] == "text")
                .filter_map(|b| b["text"].as_str())
                .collect();
            (!texts.is_empty()).then(|| texts.join("\n"))
        });
        if item["type"] == "user" && text.is_some() {
            prompt = text;
        } else if item["type"] == "assistant" && text.as_deref() == Some(reply) {
            matched = prompt.clone();
        }
    }
    matched
}

/// How much of a prompt rides back to the terminal.
///
/// Two reasons it is short. The payload goes out as an OSC, and the tokenizer
/// reading it *abandons* anything past 8 KiB rather than truncating — a pasted
/// file would silently cost the whole event, not just its tail. And what the
/// client does with this is label one row of a list and look for that text in
/// the scrollback, neither of which can use more than a line.
const PROMPT_LABEL_MAX: usize = 200;

/// The first line of what the user typed, which is both the label an outline
/// row shows and the needle that finds the turn again in the scrollback.
///
/// A line rather than the whole prompt because the terminal wrapped it across
/// rows: a needle spanning a line break matches no single row, so the later
/// lines would only make the search fail.
fn prompt_label(text: &str) -> Option<String> {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty())?;
    let end = line
        .char_indices()
        .nth(PROMPT_LABEL_MAX)
        .map_or(line.len(), |(i, _)| i);
    Some(line[..end].to_string())
}

#[cfg(unix)]
fn write_to_controlling_tty(bytes: &[u8]) -> bool {
    if write_dev(std::path::Path::new("/dev/tty"), bytes) {
        return true;
    }
    if let Some(dev) = ancestor_tty_device() {
        return write_dev(&dev, bytes);
    }
    false
}

#[cfg(unix)]
fn write_dev(path: &std::path::Path, bytes: &[u8]) -> bool {
    use std::io::Write as _;
    match std::fs::OpenOptions::new().write(true).open(path) {
        Ok(mut tty) => tty.write_all(bytes).and_then(|_| tty.flush()).is_ok(),
        Err(_) => false,
    }
}

#[cfg(unix)]
fn ancestor_tty_device() -> Option<std::path::PathBuf> {
    use std::process::Command;
    let mut pid = unsafe { libc::getppid() };
    for _ in 0..8 {
        if pid <= 1 {
            break;
        }
        let out = Command::new("ps")
            .args(["-o", "tty=", "-o", "ppid=", "-p", &pid.to_string()])
            .output()
            .ok()?;
        let line = String::from_utf8_lossy(&out.stdout);
        let mut fields = line.split_whitespace();
        let tty = fields.next().unwrap_or("");
        let ppid: i32 = fields.next().and_then(|s| s.parse().ok()).unwrap_or(1);
        if !tty.is_empty() && tty != "??" && tty != "?" {
            return Some(std::path::PathBuf::from(format!("/dev/{tty}")));
        }
        pid = ppid;
    }
    None
}

#[cfg(not(unix))]
fn write_to_controlling_tty(bytes: &[u8]) -> bool {
    // PowerShell can finish launching a GUI executable before its hook has
    // run. The short-lived parent is then gone from the process table, so an
    // ancestor walk cannot find the pane's console. Its explicit server/pane
    // address still names the original shell, even after that parent exits.
    if let Some(pid) = pane_console_pid()
        && attach_and_write(pid, bytes)
    {
        return true;
    }

    let procs = crate::daemon::winproc::snapshot();
    let ancestors = ancestor_pids(&procs);

    let name_of = |pid: u32| {
        procs
            .iter()
            .find(|p| p.pid == pid)
            .map(|p| p.name.to_ascii_lowercase())
    };
    let shell = ancestors.iter().copied().find(|&pid| {
        procs
            .iter()
            .find(|p| p.pid == pid)
            .and_then(|p| name_of(p.parent))
            .is_some_and(|n| is_hitty_host_exe(&n))
    });

    if let Some(pid) = shell {
        if attach_and_write(pid, bytes) {
            return true;
        }
    }

    let mut any = false;
    for pid in ancestors {
        any |= attach_and_write(pid, bytes);
    }
    any
}

#[cfg(not(unix))]
fn pane_console_pid() -> Option<u32> {
    use crate::daemon::protocol::{ClientMsg, DaemonMsg};

    // Do not resolve an inherited pane id against the default server when
    // the hook has no explicit server address. Older panes use the existing
    // ancestor fallback below instead.
    let pane_id = daemon_pane()?;
    let mut stream = crate::daemon::transport::connect().ok()?;
    let timeout = Some(std::time::Duration::from_secs(2));
    stream.set_read_timeout(timeout).ok()?;
    stream.set_write_timeout(timeout).ok()?;
    ClientMsg::QueryProcs { pane_id }.encode(&mut stream).ok()?;
    let DaemonMsg::Procs(procs) = DaemonMsg::read(&mut stream).ok()? else {
        return None;
    };
    procs
        .procs
        .into_iter()
        .find(|process| process.depth == 0 && process.pid != 0)
        .map(|process| process.pid)
}

#[cfg(any(not(unix), test))]
fn is_hitty_host_exe(name: &str) -> bool {
    matches!(name, "hitty-app.exe" | "hitty-server.exe" | "hitty.exe")
}

#[cfg(not(unix))]
fn attach_and_write(pid: u32, bytes: &[u8]) -> bool {
    use windows_sys::Win32::System::Console::{AttachConsole, FreeConsole};
    unsafe {
        FreeConsole();
        if AttachConsole(pid) == 0 {
            return false;
        }
    }
    let ok = write_conout(bytes);
    unsafe {
        FreeConsole();
    }
    ok
}

#[cfg(not(unix))]
fn write_conout(bytes: &[u8]) -> bool {
    use std::io::Write as _;
    match std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("CONOUT$")
    {
        Ok(mut out) => out.write_all(bytes).and_then(|_| out.flush()).is_ok(),
        Err(_) => false,
    }
}

#[cfg(not(unix))]
fn ancestor_pids(procs: &[crate::daemon::winproc::Proc]) -> Vec<u32> {
    let parent_of = |pid: u32| procs.iter().find(|p| p.pid == pid).map(|p| p.parent);
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut cur = std::process::id();
    seen.insert(cur);
    for _ in 0..16 {
        match parent_of(cur) {
            Some(parent) if parent != 0 && seen.insert(parent) => {
                out.push(parent);
                cur = parent;
            }
            _ => break,
        }
    }
    out
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HookAgent {
    Claude,
    Codex,
    OpenCode,
    Pi,
    Grok,
    OhMyPi,
    Droid,
    Goose,
    Kimi,
    QoderCLI,
    CodeBuddy,
    QoderCLICn,
    Antigravity,
}

impl HookAgent {
    pub const ALL: [HookAgent; 13] = [
        HookAgent::Claude,
        HookAgent::Codex,
        HookAgent::OpenCode,
        HookAgent::Pi,
        HookAgent::Grok,
        HookAgent::OhMyPi,
        HookAgent::Droid,
        HookAgent::Goose,
        HookAgent::Kimi,
        HookAgent::QoderCLI,
        HookAgent::QoderCLICn,
        HookAgent::CodeBuddy,
        HookAgent::Antigravity,
    ];

    /// The hooks behind a detected agent process, if it has any.
    ///
    /// Process detection knows far more agents than hooks do — the ones with no
    /// arm here report status some other way, or not at all. The match is
    /// exhaustive on purpose: a newly detected agent has to say which it is.
    pub fn of_detected(agent: CLIAgent) -> Option<HookAgent> {
        match agent {
            CLIAgent::Claude => Some(HookAgent::Claude),
            CLIAgent::Codex => Some(HookAgent::Codex),
            CLIAgent::OpenCode => Some(HookAgent::OpenCode),
            CLIAgent::Pi => Some(HookAgent::Pi),
            CLIAgent::Grok => Some(HookAgent::Grok),
            CLIAgent::OhMyPi => Some(HookAgent::OhMyPi),
            CLIAgent::Droid => Some(HookAgent::Droid),
            CLIAgent::Goose => Some(HookAgent::Goose),
            CLIAgent::Kimi => Some(HookAgent::Kimi),
            CLIAgent::QoderCLI => Some(HookAgent::QoderCLI),
            CLIAgent::QoderCLICn => Some(HookAgent::QoderCLICn),
            CLIAgent::CodeBuddy => Some(HookAgent::CodeBuddy),
            CLIAgent::Antigravity => Some(HookAgent::Antigravity),
            CLIAgent::Copilot
            | CLIAgent::Gemini
            | CLIAgent::Qwen
            | CLIAgent::Aider
            | CLIAgent::Amp
            | CLIAgent::Cursor
            | CLIAgent::Auggie
            | CLIAgent::Hermes
            | CLIAgent::Vibe => None,
        }
    }

    fn strategy(self) -> HookStrategy {
        match self {
            HookAgent::Claude => HookStrategy::JsonMap(CLAUDE_HOOK_EVENTS),
            HookAgent::Codex => HookStrategy::JsonMap(CODEX_HOOK_EVENTS),
            HookAgent::Droid => HookStrategy::JsonMap(DROID_HOOK_EVENTS),
            HookAgent::QoderCLI | HookAgent::QoderCLICn => HookStrategy::JsonMap(QODER_HOOK_EVENTS),
            HookAgent::CodeBuddy => HookStrategy::JsonMap(CODEBUDDY_HOOK_EVENTS),
            HookAgent::Kimi => HookStrategy::Toml(KIMI_HOOK_EVENTS),
            HookAgent::Antigravity => HookStrategy::AgyNamedGroup,
            HookAgent::OpenCode
            | HookAgent::Pi
            | HookAgent::Grok
            | HookAgent::OhMyPi
            | HookAgent::Goose => HookStrategy::OwnedFile,
        }
    }

    #[cfg(test)]
    fn hook_map_events(self) -> Option<&'static [(&'static str, &'static str)]> {
        match self.strategy() {
            HookStrategy::JsonMap(events) => Some(events),
            HookStrategy::Toml(_) | HookStrategy::AgyNamedGroup | HookStrategy::OwnedFile => None,
        }
    }

    pub fn slug(self) -> &'static str {
        match self {
            HookAgent::Claude => "claude",
            HookAgent::Codex => "codex",
            HookAgent::OpenCode => "opencode",
            HookAgent::Pi => "pi",
            HookAgent::Grok => "grok",
            HookAgent::OhMyPi => "omp",
            HookAgent::Droid => "droid",
            HookAgent::Goose => "goose",
            HookAgent::Kimi => "kimi",
            HookAgent::QoderCLI => "qodercli",
            HookAgent::CodeBuddy => "codebuddy",
            HookAgent::QoderCLICn => "qoderclicn",
            // Canonical CLIAgent slug ("antigravity"), not the binary alias "agy",
            // so AgentEvent's agent field parses back to CLIAgent::Antigravity.
            HookAgent::Antigravity => "antigravity",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            HookAgent::Claude => "Claude Code",
            HookAgent::Codex => "Codex",
            HookAgent::OpenCode => "OpenCode",
            HookAgent::Pi => "Pi",
            HookAgent::Grok => "Grok Build",
            HookAgent::OhMyPi => "Oh My Pi",
            HookAgent::Droid => "Droid",
            HookAgent::Goose => "Goose",
            HookAgent::Kimi => "Kimi Code",
            HookAgent::QoderCLI => "Qoder",
            HookAgent::CodeBuddy => "CodeBuddy",
            HookAgent::QoderCLICn => "Qoder CN",
            HookAgent::Antigravity => "Antigravity",
        }
    }

    pub fn target_display(self, target: &HookTarget) -> String {
        target.abbreviate_home(&self.target_path(target))
    }

    fn target_path(self, target: &HookTarget) -> PathBuf {
        match self {
            HookAgent::Claude => target.claude_settings_path(),
            HookAgent::Codex => target.under_home(&[".codex", "hooks.json"]),
            HookAgent::OpenCode => target.under(
                &target.xdg_config_dir(),
                &["opencode", "plugins", OWNED_FILE_STEM_JS],
            ),
            HookAgent::Pi => {
                target.under_home(&[".pi", "agent", "extensions", "hitty", "index.ts"])
            }
            HookAgent::Grok => target.under_home(&[".grok", "hooks", OWNED_FILE_STEM_JSON]),
            HookAgent::OhMyPi => {
                target.under_home(&[".omp", "agent", "extensions", "hitty", "index.ts"])
            }
            HookAgent::Droid => target.under_home(&[".factory", "settings.json"]),
            // The Open Plugins layout, which Goose implements rather than
            // inventing its own: any `.agents/plugins/<name>/hooks/hooks.json`
            // is picked up at startup.
            HookAgent::Goose => {
                target.under_home(&[".agents", "plugins", "hitty", "hooks", "hooks.json"])
            }
            HookAgent::Kimi => target.kimi_config_path(),
            HookAgent::QoderCLI => target.qoder_settings_path(),
            HookAgent::QoderCLICn => target.qoder_cn_settings_path(),
            HookAgent::CodeBuddy => target.codebuddy_settings_path(),
            HookAgent::Antigravity => target.under_home(&[".gemini", "config", "hooks.json"]),
        }
    }

    fn marker(self) -> String {
        format!("agent-hook {}", self.slug())
    }
}

const MAX_CONFIG_BYTES: u64 = 4 * 1024 * 1024;

pub struct HookTarget<'a> {
    host: &'a dyn Host,
    home: PathBuf,
    exe: PathBuf,
}

impl<'a> HookTarget<'a> {
    pub fn local(host: &'a dyn Host) -> Option<HookTarget<'a>> {
        Self::local_for_exe(host, std::env::current_exe().ok()?)
    }

    /// Build a local target for a known hitty hook runner.
    ///
    /// Most callers use [`Self::local`]. The standalone CLI is the exception:
    /// it supplies the bundled `hitty-app` path so local hook diagnosis matches
    /// the GUI's target (and `hook_exe` still selects sibling `hitty.exe` for
    /// Antigravity on Windows).
    pub fn local_for_exe(host: &'a dyn Host, exe: PathBuf) -> Option<HookTarget<'a>> {
        Some(HookTarget {
            host,
            home: home_dir()?,
            exe,
        })
    }

    pub fn remote(host: &'a dyn Host, home: PathBuf) -> HookTarget<'a> {
        let dialect = crate::daemon::install::RemoteProtocol::of_this_build();
        let binary = crate::daemon::install::asset::remote_paths(
            &home.to_string_lossy(),
            dialect.control,
            dialect.protocol,
        )
        .binary;
        HookTarget {
            host,
            home,
            exe: PathBuf::from(binary),
        }
    }

    fn is_local(&self) -> bool {
        self.host.id().is_local()
    }

    fn under(&self, base: &Path, parts: &[&str]) -> PathBuf {
        let mut p = base.to_path_buf();
        for part in parts {
            p = self.host.join(&p, part);
        }
        p
    }

    fn under_home(&self, parts: &[&str]) -> PathBuf {
        self.under(&self.home, parts)
    }

    fn claude_settings_path(&self) -> PathBuf {
        if self.is_local()
            && let Some(dir) = std::env::var_os("CLAUDE_CONFIG_DIR").filter(|d| !d.is_empty())
        {
            return PathBuf::from(dir).join("settings.json");
        }
        self.under_home(&[".claude", "settings.json"])
    }

    fn xdg_config_dir(&self) -> PathBuf {
        if self.is_local()
            && let Some(dir) = std::env::var_os("XDG_CONFIG_HOME").filter(|d| !d.is_empty())
        {
            return PathBuf::from(dir);
        }
        self.under_home(&[".config"])
    }

    fn kimi_config_path(&self) -> PathBuf {
        if self.is_local()
            && let Some(dir) = std::env::var_os("KIMI_CODE_HOME").filter(|d| !d.is_empty())
        {
            return PathBuf::from(dir).join("config.toml");
        }
        self.under_home(&[".kimi-code", "config.toml"])
    }

    fn qoder_settings_path(&self) -> PathBuf {
        if self.is_local()
            && let Some(dir) = std::env::var_os("QODER_CONFIG_DIR").filter(|d| !d.is_empty())
        {
            return PathBuf::from(dir).join("settings.json");
        }
        self.under_home(&[".qoder", "settings.json"])
    }

    /// The China build keeps its settings in `~/.qoder-cn`. It resolves the
    /// directory the same way the global build does, under a `-cn` name:
    /// `QODERCN_CONFIG_DIR` wins, otherwise the home falls back through
    /// `QODERCN_CLI_HOME` and `GEMINI_CLI_HOME` before the user's own, with
    /// `.qoder-cn` as the directory name. Only the first is honoured here —
    /// local-only, like every other override, so a local env var must not
    /// redirect a remote machine's hooks.
    fn qoder_cn_settings_path(&self) -> PathBuf {
        if self.is_local()
            && let Some(dir) = std::env::var_os("QODERCN_CONFIG_DIR").filter(|d| !d.is_empty())
        {
            return PathBuf::from(dir).join("settings.json");
        }
        self.under_home(&[".qoder-cn", "settings.json"])
    }

    /// CodeBuddy moves its whole home, `settings.json` included, to
    /// `CODEBUDDY_CONFIG_DIR` when that is set and not blank. Local-only, like
    /// the other overrides.
    fn codebuddy_settings_path(&self) -> PathBuf {
        if self.is_local()
            && let Some(dir) = std::env::var_os("CODEBUDDY_CONFIG_DIR")
                .filter(|d| !d.to_string_lossy().trim().is_empty())
        {
            return PathBuf::from(dir).join("settings.json");
        }
        self.under_home(&[".codebuddy", "settings.json"])
    }

    fn hook_command(&self, agent: HookAgent, event: &str) -> String {
        let exe = self.hook_exe(agent);
        if let Some(name) = self.hook_command_exe(&exe) {
            return format!("{name} agent-hook {} {event}", agent.slug());
        }
        format!("\"{}\" agent-hook {} {event}", exe.display(), agent.slug())
    }

    /// Antigravity runs hooks via `cmd /c` on Windows and parses stdout as
    /// protojson. `cmd` neither waits for a GUI-subsystem `hitty-app.exe` nor
    /// gives it a usable pipe stdout, so local Antigravity hooks run through
    /// the console `hitty.exe` beside the app instead.
    fn hook_exe(&self, agent: HookAgent) -> PathBuf {
        if agent == HookAgent::Antigravity && self.is_local() && cfg!(windows) {
            let is_console = self
                .exe
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| {
                    n.eq_ignore_ascii_case("hitty.exe")
                        || n.eq_ignore_ascii_case("hitty-server.exe")
                });
            if is_console {
                return self.exe.clone();
            }
            if let Some(dir) = self.exe.parent() {
                let sibling = dir.join("hitty.exe");
                if sibling.is_file() {
                    return sibling;
                }
            }
        }
        self.exe.clone()
    }

    /// A shell-safe executable path for generated hook commands.
    ///
    /// On Windows, Codex runs hook commands through the session's shell, which
    /// is frequently PowerShell. `pwsh -Command` drops the quotes around a
    /// path containing spaces, so the usual `"C:\Program Files\..."` form is
    /// parsed as `C:\Program` and fails — and even a quoted path without
    /// spaces is a syntax error in PowerShell (invoking a quoted path requires
    /// the `&` call operator). When the executable resolves by its bare file
    /// name from PATH, we can emit the name without any quoting, which every
    /// shell (`cmd.exe`, PowerShell, bash) executes correctly.
    ///
    /// Returns `None` when the executable is not resolvable by name from PATH,
    /// or when the first PATH match is a different binary; callers then fall
    /// back to the quoted full path.
    fn hook_command_exe(&self, exe: &Path) -> Option<String> {
        #[cfg(windows)]
        if self.is_local() {
            if let Some(name) = path_resolvable_name(exe) {
                return Some(name);
            }
        }
        #[cfg(not(windows))]
        let _ = exe;
        None
    }

    fn read(&self, p: &Path) -> io::Result<String> {
        let bytes = self.host.read_file(p, MAX_CONFIG_BYTES)?;
        String::from_utf8(bytes).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
    }

    fn write(&self, p: &Path, bytes: &[u8]) -> anyhow::Result<()> {
        if let Some(parent) = p.parent() {
            self.host.create_dir(parent, true)?;
        }
        if self.is_local() {
            crate::core::config::write_atomic(p, bytes)?;
        } else {
            self.host.write_file(p, bytes)?;
        }
        Ok(())
    }

    fn abbreviate_home(&self, path: &Path) -> String {
        match path.strip_prefix(&self.home) {
            Ok(rest) => format!("~/{}", rest.display()),
            Err(_) => path.display().to_string(),
        }
    }
}

enum HookStrategy {
    JsonMap(&'static [(&'static str, &'static str)]),
    Toml(&'static [(&'static str, &'static str)]),
    AgyNamedGroup,
    OwnedFile,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HooksState {
    NotInstalled,
    Installed,
    Outdated,
}

pub fn hooks_state(target: &HookTarget, agent: HookAgent) -> HooksState {
    let path = agent.target_path(target);
    match agent.strategy() {
        HookStrategy::AgyNamedGroup => agy_hooks_state(target, &path),
        HookStrategy::Toml(events) => toml_hooks_state(target, &path, agent, events),
        HookStrategy::JsonMap(events) => hook_map_state(target, &path, agent, events),
        HookStrategy::OwnedFile => {
            let Some(expected) = owned_file_content(target, agent) else {
                return HooksState::NotInstalled;
            };
            owned_file_state(target, &path, &expected, &agent.marker())
        }
    }
}

/// What an install or uninstall actually did.
///
/// These land in a note the user reads in Settings, and this crate cannot
/// reach `src/ui/i18n`, which owns every user-visible string. Returning a
/// sentence from here meant a Chinese or Japanese UI reported "Installed" in
/// English; returning the outcome lets the caller word it in the user's
/// language.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HookOutcome {
    Installed,
    /// Installed on a remote, where `codex features enable hooks` still has to
    /// be run once by hand.
    InstalledEnableCodexThere,
    /// Installed, but running `codex features enable hooks` here failed.
    InstalledCodexEnableFailed(String),
    Removed,
    /// The agent has no config file at all.
    NothingInstalled,
    /// The config is there, but holds no hitty hooks.
    NoHittyHooks,
}

pub fn install_hooks(target: &HookTarget, agent: HookAgent) -> anyhow::Result<HookOutcome> {
    if crate::preview::ENABLED {
        anyhow::bail!("Global hook changes are disabled in Hitty Preview");
    }
    let path = agent.target_path(target);
    match agent.strategy() {
        HookStrategy::AgyNamedGroup => {
            agy_hooks_install(target, &path)?;
            Ok(HookOutcome::Installed)
        }
        HookStrategy::Toml(events) => {
            toml_hooks_install(target, &path, agent, events)?;
            Ok(HookOutcome::Installed)
        }
        HookStrategy::JsonMap(events) => {
            hook_map_install(target, &path, agent, events)?;
            if agent != HookAgent::Codex {
                return Ok(HookOutcome::Installed);
            }
            if !target.is_local() {
                return Ok(HookOutcome::InstalledEnableCodexThere);
            }
            Ok(match enable_codex_hooks_feature() {
                Ok(()) => HookOutcome::Installed,
                Err(e) => HookOutcome::InstalledCodexEnableFailed(e.to_string()),
            })
        }
        HookStrategy::OwnedFile => {
            let content = owned_file_content(target, agent)
                .ok_or_else(|| anyhow::anyhow!("{agent:?} has no owned file"))?;
            owned_file_install(target, &path, &content, &agent.marker())?;
            Ok(HookOutcome::Installed)
        }
    }
}

pub fn uninstall_hooks(target: &HookTarget, agent: HookAgent) -> anyhow::Result<HookOutcome> {
    if crate::preview::ENABLED {
        anyhow::bail!("Global hook changes are disabled in Hitty Preview");
    }
    let path = agent.target_path(target);
    match agent.strategy() {
        HookStrategy::AgyNamedGroup => agy_hooks_uninstall(target, &path),
        HookStrategy::Toml(_) => toml_hooks_uninstall(target, &path, agent),
        HookStrategy::JsonMap(_) => hook_map_uninstall(target, &path, agent),
        HookStrategy::OwnedFile => owned_file_uninstall(target, &path, &agent.marker()),
    }
}

pub fn refresh_hooks(target: &HookTarget) -> usize {
    if crate::preview::ENABLED {
        return 0;
    }
    let mut refreshed = 0;
    for agent in HookAgent::ALL {
        if hooks_state(target, agent) != HooksState::Outdated {
            continue;
        }
        match install_hooks(target, agent) {
            Ok(summary) => {
                refreshed += 1;
                log::info!(
                    "refreshed stale {} hooks at {}: {summary:?}",
                    agent.display_name(),
                    agent.target_display(target)
                );
            }
            Err(e) => log::warn!(
                "could not refresh stale {} hooks: {e}",
                agent.display_name()
            ),
        }
    }
    refreshed
}

pub fn refresh_remote_hooks(host: &dyn Host, home: PathBuf) -> usize {
    if home_dir().is_some_and(|ours| ours == home) {
        return 0;
    }
    refresh_hooks(&HookTarget::remote(host, home))
}

pub fn refresh_hooks_at_launch() -> usize {
    if cfg!(debug_assertions) {
        return 0;
    }
    let host = crate::host::local::LocalHost::new();
    let Some(target) = HookTarget::local(&*host) else {
        return 0;
    };
    refresh_hooks(&target)
}

fn home_dir() -> Option<PathBuf> {
    #[cfg(unix)]
    {
        std::env::var_os("HOME").map(PathBuf::from)
    }
    #[cfg(not(unix))]
    {
        std::env::var_os("USERPROFILE").map(PathBuf::from)
    }
}

const OWNED_FILE_STEM_JSON: &str = "hitty.json";
const OWNED_FILE_STEM_JS: &str = "hitty.js";

const CLAUDE_HOOK_EVENTS: &[(&str, &str)] = &[
    ("SessionStart", "session-start"),
    ("UserPromptSubmit", "prompt-submit"),
    ("PermissionRequest", "permission-request"),
    ("Notification", "notification"),
    ("PostToolUse", "tool-complete"),
    ("Stop", "stop"),
    ("SessionEnd", "session-end"),
];

const CODEX_HOOK_EVENTS: &[(&str, &str)] = &[
    ("SessionStart", "session-start"),
    ("UserPromptSubmit", "prompt-submit"),
    ("Stop", "stop"),
];

const DROID_HOOK_EVENTS: &[(&str, &str)] = &[
    ("SessionStart", "session-start"),
    ("UserPromptSubmit", "prompt-submit"),
    ("Notification", "notification"),
    ("PostToolUse", "tool-complete"),
    ("Stop", "stop"),
    ("SessionEnd", "session-end"),
];

/// Kimi Code's hooks live as `[[hooks]]` entries in its main `config.toml` —
/// the same file that holds the user's providers and models — so they go
/// through the TOML merge strategy rather than a JSON map or an owned file.
/// It has a first-class permission event, so it needs no `Notification` hook
/// and none of the sniffing in [`effective_event`].
///
/// `Stop` alone does not cover every way a turn ends here: Kimi's own event
/// reference says `Stop` "does not fire on interrupts, so this event fires
/// instead" of `Interrupt`, and a turn that dies on an error reports
/// `StopFailure`. Without those two an <kbd>Esc</kbd> or a failed turn would
/// leave the pane on "working" forever and `hitty wait` would only ever time
/// out, so both report the same end-of-turn as `Stop` does. All three are
/// observation-only events, and a doubled `stop` is idempotent.
const KIMI_HOOK_EVENTS: &[(&str, &str)] = &[
    ("SessionStart", "session-start"),
    ("UserPromptSubmit", "prompt-submit"),
    ("PermissionRequest", "permission-request"),
    ("PostToolUse", "tool-complete"),
    ("Stop", "stop"),
    ("Interrupt", "stop"),
    ("StopFailure", "stop"),
    ("SessionEnd", "session-end"),
];

const GROK_HOOK_TIMEOUT_SECS: u32 = 10;

const GROK_HOOK_EVENTS: &[(&str, &str, Option<&str>)] = &[
    ("SessionStart", "session-start", None),
    ("UserPromptSubmit", "prompt-submit", None),
    ("Notification", "notification", Some("elicitation_dialog")),
    ("PostToolUse", "tool-complete", None),
    ("Stop", "stop", None),
    ("SessionEnd", "session-end", None),
];

const QODER_HOOK_EVENTS: &[(&str, &str)] = &[
    ("SessionStart", "session-start"),
    ("UserPromptSubmit", "prompt-submit"),
    ("PermissionRequest", "permission-request"),
    // An authorized MCP tool can still pause for user input mid-call.
    ("Elicitation", "question-asked"),
    ("PostToolUse", "tool-complete"),
    ("Stop", "stop"),
    ("StopFailure", "stop"),
    ("SessionEnd", "session-end"),
];

/// CodeBuddy's hooks are Claude Code's, file layout and event names alike, but
/// like Qoder it has a first-class `PermissionRequest`, so it takes Qoder's
/// table rather than Claude's `Notification` sniffing. A turn that dies on an
/// API error reports `StopFailure` instead of `Stop`; without it the pane
/// would stay on working.
const CODEBUDDY_HOOK_EVENTS: &[(&str, &str)] = &[
    ("SessionStart", "session-start"),
    ("UserPromptSubmit", "prompt-submit"),
    ("PermissionRequest", "permission-request"),
    // An authorized MCP tool can still pause for user input mid-call.
    ("Elicitation", "question-asked"),
    ("PostToolUse", "tool-complete"),
    ("Stop", "stop"),
    ("StopFailure", "stop"),
    ("SessionEnd", "session-end"),
];

fn hook_map_state(
    target: &HookTarget,
    path: &Path,
    agent: HookAgent,
    events: &[(&str, &str)],
) -> HooksState {
    let Ok(text) = target.read(path) else {
        return HooksState::NotInstalled;
    };
    let Ok(root) = serde_json::from_str::<serde_json::Value>(&text) else {
        return HooksState::NotInstalled;
    };
    let marker = agent.marker();
    let (mut any, mut complete) = (false, true);
    for (hook_event, hitty_event) in events {
        let ours = root
            .get("hooks")
            .and_then(|h| h.get(hook_event))
            .and_then(|e| e.as_array())
            .and_then(|list| list.iter().find_map(|m| marker_command(m, &marker)));
        match ours {
            Some(cmd) => {
                any = true;
                if cmd != target.hook_command(agent, hitty_event) {
                    complete = false;
                }
            }
            None => complete = false,
        }
    }
    match (any, complete) {
        (false, _) => HooksState::NotInstalled,
        (true, true) => HooksState::Installed,
        (true, false) => HooksState::Outdated,
    }
}

fn hook_map_install(
    target: &HookTarget,
    path: &Path,
    agent: HookAgent,
    events: &[(&str, &str)],
) -> anyhow::Result<()> {
    let mut root: serde_json::Value = match target.read(path) {
        Ok(text) => serde_json::from_str(&text).map_err(|e| {
            anyhow::anyhow!(
                "{} is not valid JSON ({e}); not touching it",
                path.display()
            )
        })?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => serde_json::json!({}),
        Err(e) => return Err(anyhow::anyhow!("read {}: {e}", path.display())),
    };
    if !root.is_object() {
        return Err(anyhow::anyhow!(
            "{} is not a JSON object; not touching it",
            path.display()
        ));
    }

    let hooks = root
        .as_object_mut()
        .unwrap()
        .entry("hooks")
        .or_insert_with(|| serde_json::json!({}));
    if !hooks.is_object() {
        return Err(anyhow::anyhow!(
            "\"hooks\" in {} is not an object; not touching it",
            path.display()
        ));
    }

    let marker = agent.marker();
    for (hook_event, hitty_event) in events {
        let command = target.hook_command(agent, hitty_event);
        let entries = hooks
            .as_object_mut()
            .unwrap()
            .entry(*hook_event)
            .or_insert_with(|| serde_json::json!([]));
        let Some(list) = entries.as_array_mut() else {
            continue;
        };
        list.retain(|matcher| marker_command(matcher, &marker).is_none());
        list.push(serde_json::json!({
            "hooks": [{ "type": "command", "command": command }]
        }));
    }

    target.write(path, serde_json::to_string_pretty(&root)?.as_bytes())
}

fn hook_map_uninstall(
    target: &HookTarget,
    path: &Path,
    agent: HookAgent,
) -> anyhow::Result<HookOutcome> {
    let text = match target.read(path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Ok(HookOutcome::NothingInstalled);
        }
        Err(e) => return Err(anyhow::anyhow!("read {}: {e}", path.display())),
    };
    let mut root: serde_json::Value = serde_json::from_str(&text).map_err(|e| {
        anyhow::anyhow!(
            "{} is not valid JSON ({e}); not touching it",
            path.display()
        )
    })?;

    let marker = agent.marker();
    let mut removed = 0;
    if let Some(hooks) = root.get_mut("hooks").and_then(|h| h.as_object_mut()) {
        for entries in hooks.values_mut() {
            if let Some(list) = entries.as_array_mut() {
                let before = list.len();
                list.retain(|matcher| marker_command(matcher, &marker).is_none());
                removed += before - list.len();
            }
        }
        hooks.retain(|_, entries| entries.as_array().is_none_or(|list| !list.is_empty()));
    }
    if removed == 0 {
        return Ok(HookOutcome::NoHittyHooks);
    }
    target.write(path, serde_json::to_string_pretty(&root)?.as_bytes())?;
    Ok(HookOutcome::Removed)
}

fn marker_command<'a>(matcher: &'a serde_json::Value, marker: &str) -> Option<&'a str> {
    matcher
        .get("hooks")
        .and_then(|h| h.as_array())?
        .iter()
        .find_map(|h| {
            h.get("command")
                .and_then(|c| c.as_str())
                .filter(|c| c.contains(marker))
        })
}

const AGY_HOOKS_KEY: &str = "hitty";
const AGY_HOOK_TIMEOUT_SECS: u32 = 5;

/// Antigravity's `hooks.json` holds top-level named groups rather than a
/// `hooks` map, and flat handler lists for non-tool events. Only these three
/// are installed: there is no permission event, and `PreInvocation` covers
/// every model call (including steps after tools) without adding a hook
/// process to `PreToolUse`'s critical path.
///
/// `PreInvocation` maps to `prompt-submit` when `invocationNum == 0` (or
/// absent) and to `tool-complete` for follow-up model calls inside a turn;
/// `Stop` is routed through `agy_event` by `fullyIdle`.
const AGY_HOOK_EVENTS: &[(&str, &str)] = &[
    ("SessionStart", "session-start"),
    ("PreInvocation", "prompt-submit"),
    ("Stop", "stop"),
];

fn agy_hooks_spec(target: &HookTarget) -> serde_json::Value {
    let mut spec = serde_json::Map::new();
    spec.insert("enabled".to_string(), serde_json::json!(true));
    for (hook_event, hitty_event) in AGY_HOOK_EVENTS {
        spec.insert(
            (*hook_event).to_string(),
            serde_json::json!([{
                "type": "command",
                "command": target.hook_command(HookAgent::Antigravity, hitty_event),
                "timeout": AGY_HOOK_TIMEOUT_SECS,
            }]),
        );
    }
    serde_json::Value::Object(spec)
}

// Refresh and uninstall replace a whole group. Never claim a mixed group.
fn agy_group_is_ours(group: &serde_json::Value) -> bool {
    let Some(fields) = group.as_object() else {
        return false;
    };
    let marker = HookAgent::Antigravity.marker();
    let mut found = false;
    for (name, value) in fields {
        if name == "enabled" {
            continue;
        }
        let Some(handlers) = value.as_array() else {
            return false;
        };
        for handler in handlers {
            if !handler["command"]
                .as_str()
                .is_some_and(|cmd| cmd.contains(&marker))
            {
                return false;
            }
            found = true;
        }
    }
    found
}

fn read_agy_hooks_root(
    target: &HookTarget,
    path: &Path,
) -> anyhow::Result<Option<serde_json::Value>> {
    let text = match target.read(path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(anyhow::anyhow!("read {}: {e}", path.display())),
    };
    let root: serde_json::Value = serde_json::from_str(crate::core::config::strip_bom(&text))
        .map_err(|e| {
            anyhow::anyhow!(
                "{} is not valid JSON ({e}); not touching it",
                path.display()
            )
        })?;
    if !root.is_object() {
        return Err(anyhow::anyhow!(
            "{} is not a JSON object; not touching it",
            path.display()
        ));
    }
    Ok(Some(root))
}

fn agy_hooks_state(target: &HookTarget, path: &Path) -> HooksState {
    let root = match read_agy_hooks_root(target, path) {
        Ok(Some(root)) => root,
        _ => return HooksState::NotInstalled,
    };
    let Some(existing) = root.get(AGY_HOOKS_KEY) else {
        return HooksState::NotInstalled;
    };
    if existing == &agy_hooks_spec(target) {
        HooksState::Installed
    } else if agy_group_is_ours(existing) {
        HooksState::Outdated
    } else {
        HooksState::NotInstalled
    }
}

fn agy_hooks_install(target: &HookTarget, path: &Path) -> anyhow::Result<()> {
    let mut root = read_agy_hooks_root(target, path)?.unwrap_or_else(|| serde_json::json!({}));
    let obj = root.as_object_mut().unwrap();
    if obj
        .get(AGY_HOOKS_KEY)
        .is_some_and(|existing| !agy_group_is_ours(existing))
    {
        return Err(anyhow::anyhow!(
            "\"{AGY_HOOKS_KEY}\" in {} is not a hitty hook group; not touching it",
            path.display()
        ));
    }
    obj.insert(AGY_HOOKS_KEY.to_string(), agy_hooks_spec(target));
    target.write(path, serde_json::to_string_pretty(&root)?.as_bytes())
}

fn agy_hooks_uninstall(target: &HookTarget, path: &Path) -> anyhow::Result<HookOutcome> {
    let Some(mut root) = read_agy_hooks_root(target, path)? else {
        return Ok(HookOutcome::NothingInstalled);
    };
    let obj = root.as_object_mut().unwrap();
    if !obj.get(AGY_HOOKS_KEY).is_some_and(agy_group_is_ours) {
        return Ok(HookOutcome::NoHittyHooks);
    }
    obj.remove(AGY_HOOKS_KEY);
    target.write(path, serde_json::to_string_pretty(&root)?.as_bytes())?;
    Ok(HookOutcome::Removed)
}

fn toml_hooks_state(
    target: &HookTarget,
    path: &Path,
    agent: HookAgent,
    events: &[(&str, &str)],
) -> HooksState {
    let Ok(text) = target.read(path) else {
        return HooksState::NotInstalled;
    };
    let Ok(doc) = text.parse::<toml_edit::DocumentMut>() else {
        return HooksState::NotInstalled;
    };
    let marker = agent.marker();
    let marked: Vec<&toml_edit::Table> = doc
        .get("hooks")
        .and_then(|h| h.as_array_of_tables())
        .into_iter()
        .flatten()
        .filter(|entry| toml_command_is_marked(entry, &marker))
        .collect();
    if marked.is_empty() {
        return HooksState::NotInstalled;
    }
    // Every marked entry counts towards the total, `event` or no `event`: a
    // hand-edit that drops the key leaves an entry that is ours and is broken,
    // which is exactly what Outdated means. Reporting NotInstalled instead
    // would hide it from `refresh_hooks`, which only ever revisits Outdated.
    let complete = marked.len() == events.len()
        && events.iter().all(|(hook_event, hitty_event)| {
            let command = target.hook_command(agent, hitty_event);
            marked.iter().any(|entry| {
                entry.get("event").and_then(|e| e.as_str()) == Some(*hook_event)
                    && entry.get("command").and_then(|c| c.as_str()) == Some(command.as_str())
            })
        });
    if complete {
        HooksState::Installed
    } else {
        HooksState::Outdated
    }
}

fn toml_hooks_install(
    target: &HookTarget,
    path: &Path,
    agent: HookAgent,
    events: &[(&str, &str)],
) -> anyhow::Result<()> {
    let mut doc: toml_edit::DocumentMut = match target.read(path) {
        Ok(text) => text.parse().map_err(|e| {
            anyhow::anyhow!(
                "{} is not valid TOML ({e}); not touching it",
                path.display()
            )
        })?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => toml_edit::DocumentMut::new(),
        Err(e) => return Err(anyhow::anyhow!("read {}: {e}", path.display())),
    };

    // `hooks = []` and no `hooks` key at all say the same thing, but toml_edit
    // keeps an empty inline array and an array of tables apart. Promote the
    // one to the other rather than refusing over a difference that carries no
    // configuration and that the user cannot see.
    if doc
        .get("hooks")
        .and_then(|h| h.as_array())
        .is_some_and(|a| a.is_empty())
    {
        doc.remove("hooks");
    }

    let hooks = doc.entry("hooks").or_insert(toml_edit::Item::ArrayOfTables(
        toml_edit::ArrayOfTables::new(),
    ));
    let Some(list) = hooks.as_array_of_tables_mut() else {
        return Err(anyhow::anyhow!(
            "\"hooks\" in {} is not an array of tables; not touching it",
            path.display()
        ));
    };

    let marker = agent.marker();
    list.retain(|entry| !toml_command_is_marked(entry, &marker));
    for (hook_event, hitty_event) in events {
        let mut entry = toml_edit::Table::new();
        entry["event"] = toml_edit::value(*hook_event);
        entry["command"] = toml_edit::value(target.hook_command(agent, hitty_event));
        list.push(entry);
    }

    target.write(path, doc.to_string().as_bytes())
}

fn toml_hooks_uninstall(
    target: &HookTarget,
    path: &Path,
    agent: HookAgent,
) -> anyhow::Result<HookOutcome> {
    let text = match target.read(path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Ok(HookOutcome::NothingInstalled);
        }
        Err(e) => return Err(anyhow::anyhow!("read {}: {e}", path.display())),
    };
    let mut doc: toml_edit::DocumentMut = text.parse().map_err(|e| {
        anyhow::anyhow!(
            "{} is not valid TOML ({e}); not touching it",
            path.display()
        )
    })?;

    let marker = agent.marker();
    let mut removed = 0;
    if let Some(list) = doc
        .get_mut("hooks")
        .and_then(|h| h.as_array_of_tables_mut())
    {
        let before = list.len();
        list.retain(|entry| !toml_command_is_marked(entry, &marker));
        removed = before - list.len();
        if list.is_empty() {
            doc.remove("hooks");
        }
    }
    if removed == 0 {
        return Ok(HookOutcome::NoHittyHooks);
    }
    target.write(path, doc.to_string().as_bytes())?;
    Ok(HookOutcome::Removed)
}

fn toml_command_is_marked(entry: &toml_edit::Table, marker: &str) -> bool {
    entry
        .get("command")
        .and_then(|c| c.as_str())
        .is_some_and(|c| c.contains(marker))
}

/// Returns the bare file name of `exe` when resolving that name from PATH
/// yields the same binary. Returns `None` when the name does not resolve, or
/// when an earlier PATH entry contains a different file with the same name
/// (a bare-name command would then invoke the wrong binary).
#[cfg(windows)]
fn path_resolvable_name(exe: &Path) -> Option<String> {
    let name = exe.file_name()?.to_str()?;
    let path_var = std::env::var_os("PATH")?;
    let exe_canonical = std::fs::canonicalize(exe).ok()?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(name);
        let Ok(candidate_canonical) = std::fs::canonicalize(&candidate) else {
            continue;
        };
        if same_windows_path(&candidate_canonical, &exe_canonical) {
            return Some(name.to_string());
        }
        return None;
    }
    None
}

#[cfg(windows)]
fn same_windows_path(a: &Path, b: &Path) -> bool {
    a.to_string_lossy()
        .eq_ignore_ascii_case(&b.to_string_lossy())
}

fn enable_codex_hooks_feature() -> Result<(), String> {
    let candidates = [
        PathBuf::from("/opt/homebrew/bin/codex"),
        PathBuf::from("/usr/local/bin/codex"),
    ]
    .into_iter()
    .chain(home_dir().map(|h| h.join(".local/bin/codex")))
    .find(|p| p.exists());
    let program = candidates.unwrap_or_else(|| PathBuf::from("codex"));
    let mut cmd = std::process::Command::new(&program);
    cmd.args(["features", "enable", "hooks"]);
    match crate::core::proc::hide_console(&mut cmd).output() {
        Ok(out) if out.status.success() => Ok(()),
        Ok(out) => Err(format!(
            "codex exited with {}: {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        )),
        Err(e) => Err(format!("{}: {e}", program.display())),
    }
}

fn owned_file_content(target: &HookTarget, agent: HookAgent) -> Option<String> {
    match agent {
        HookAgent::OpenCode => opencode_plugin_js(target),
        HookAgent::Pi | HookAgent::OhMyPi => pi_extension_ts(target, agent),
        HookAgent::Grok => grok_hooks_json(target),
        HookAgent::Goose => goose_hooks_json(target),
        HookAgent::Claude
        | HookAgent::Codex
        | HookAgent::Droid
        | HookAgent::QoderCLI
        | HookAgent::QoderCLICn
        | HookAgent::CodeBuddy
        | HookAgent::Kimi
        | HookAgent::Antigravity => None,
    }
}

fn owned_file_state(target: &HookTarget, path: &Path, expected: &str, marker: &str) -> HooksState {
    let Ok(contents) = target.read(path) else {
        return HooksState::NotInstalled;
    };
    if contents == expected {
        HooksState::Installed
    } else if contents.contains(marker) {
        HooksState::Outdated
    } else {
        HooksState::NotInstalled
    }
}

fn owned_file_install(
    target: &HookTarget,
    path: &Path,
    content: &str,
    marker: &str,
) -> anyhow::Result<()> {
    if let Ok(existing) = target.read(path)
        && !existing.contains(marker)
    {
        return Err(anyhow::anyhow!(
            "{} exists but wasn't written by hitty; not touching it",
            path.display()
        ));
    }
    target.write(path, content.as_bytes())
}

fn owned_file_uninstall(
    target: &HookTarget,
    path: &Path,
    marker: &str,
) -> anyhow::Result<HookOutcome> {
    let contents = match target.read(path) {
        Ok(c) => c,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Ok(HookOutcome::NothingInstalled);
        }
        Err(e) => return Err(anyhow::anyhow!("read {}: {e}", path.display())),
    };
    if !contents.contains(marker) {
        return Err(anyhow::anyhow!(
            "{} wasn't written by hitty; not touching it",
            path.display()
        ));
    }
    target.host.remove(path, false)?;
    // Take the directories hitty generated with it, innermost first, stopping at
    // the one named after hitty. `remove` is not recursive, so a directory still
    // holding someone else's file simply survives the attempt. Goose nests one
    // level deeper than the rest (`.../hitty/hooks/hooks.json`), which is why
    // this walks rather than checking a single parent.
    let mut dir = path.parent();
    while let Some(d) = dir {
        if d.file_name().is_some_and(|n| n == "hitty") {
            let _ = target.host.remove(d, false);
            break;
        }
        if !d
            .parent()
            .and_then(|p| p.file_name())
            .is_some_and(|n| n == "hitty")
        {
            break;
        }
        let _ = target.host.remove(d, false);
        dir = d.parent();
    }
    Ok(HookOutcome::Removed)
}

fn grok_hooks_json(target: &HookTarget) -> Option<String> {
    let mut hooks = serde_json::Map::new();
    for (event, sentinel, matcher) in GROK_HOOK_EVENTS {
        let mut group = serde_json::json!({
            "hooks": [{
                "type": "command",
                "command": target.hook_command(HookAgent::Grok, sentinel),
                "timeout": GROK_HOOK_TIMEOUT_SECS,
            }]
        });
        if let Some(matcher) = matcher {
            group["matcher"] = serde_json::Value::String((*matcher).to_string());
        }
        hooks.insert((*event).to_string(), serde_json::json!([group]));
    }
    serde_json::to_string_pretty(&serde_json::json!({ "hooks": hooks })).ok()
}

/// Goose has no permission hook — `PreToolUse` fires on every call, approved or
/// not, so there is nothing here that could report a blocked turn. The four
/// events it does have still carry the pane from idle to working to done.
const GOOSE_HOOK_EVENTS: &[(&str, &str)] = &[
    ("SessionStart", "session-start"),
    ("UserPromptSubmit", "prompt-submit"),
    ("PostToolUse", "tool-complete"),
    ("Stop", "stop"),
    ("SessionEnd", "session-end"),
];

fn goose_hooks_json(target: &HookTarget) -> Option<String> {
    let mut hooks = serde_json::Map::new();
    for (event, sentinel) in GOOSE_HOOK_EVENTS {
        hooks.insert(
            (*event).to_string(),
            serde_json::json!([{
                "hooks": [{
                    "type": "command",
                    "command": target.hook_command(HookAgent::Goose, sentinel),
                }]
            }]),
        );
    }
    serde_json::to_string_pretty(&serde_json::json!({ "hooks": hooks })).ok()
}

fn opencode_plugin_js(target: &HookTarget) -> Option<String> {
    let prefix = serde_json::to_string(&format!(
        "{} ",
        target.hook_command(HookAgent::OpenCode, "").trim_end()
    ))
    .ok()?;
    Some(format!(
        r#"// hitty agent-hook opencode bridge — generated by hitty, do not edit.
// Bridges OpenCode plugin events onto `hitty agent-hook opencode <event>`,
// which is inert outside hitty (gated on the HITTY env var).
export const HittyPresence = async ({{ $ }}) => {{
  if (!process.env["HITTY"]) return {{}}
  const cmd = {prefix}
  let sessionId = ""
  let announced = ""
  // A subagent runs in a child session on the *same* event stream, and its
  // status events are indistinguishable from the pane's own — only
  // `session.created`/`session.updated` name a parent. Remember the children,
  // so a task tool cannot hand the pane the wrong session to resume, nor call
  // the pane done when only the subagent is.
  const children = new Set()
  const emit = (event) => {{
    // Every event carries the session id (`properties.sessionID`), so a pane
    // that restarts can resume the same session with `opencode --session`.
    const payload = sessionId ? new Response(JSON.stringify({{ session_id: sessionId }})) : undefined
    const proc = payload ? $`sh -c ${{cmd + event}} < ${{payload}}` : $`sh -c ${{cmd + event}}`
    return proc.quiet().nothrow()
  }}
  // The session id is only known once opencode creates the session (the
  // `session.created` event); the session-start report rides on the first
  // event that names one, so a restored pane can reattach to it.
  const capture = async (id) => {{
    if (id && !children.has(id)) sessionId = id
    if (sessionId && sessionId !== announced) {{
      announced = sessionId
      await emit("session-start")
    }}
  }}
  const ACTION = {{
    "session.status.busy": "prompt-submit",
    "session.status.idle": "stop",
    "session.idle": "stop",
    "permission.replied": "prompt-submit",
  }}

  return {{
    dispose: async () => {{
      await emit("session-end")
    }},
    "tool.execute.before": async (input) => {{
      await capture(input?.sessionID)
      await emit("prompt-submit")
    }},
    "permission.ask": async (input) => {{
      await capture(input?.sessionID)
      await emit("permission-request")
    }},
    event: async ({{ event }}) => {{
      const properties = event.properties ?? {{}}
      const info = properties.info
      if (info?.id && info.parentID) children.add(info.id)
      if (properties.sessionID && children.has(properties.sessionID)) return
      await capture(properties.sessionID)
      const key = event.type === "session.status" ? `session.status.${{properties.status?.type}}` : event.type
      const action = ACTION[key]
      if (action) await emit(action)
    }},
  }}
}}
"#
    ))
}

/// The Pi extension bridge, shared with Oh My Pi.
///
/// Oh My Pi is a fork of Pi and kept the extension contract intact — same
/// default-exported factory, same four lifecycle events, same
/// `ctx.sessionManager.getSessionId()`. Only the package it is imported from
/// and the slug the emitter is called with differ, so one template serves both
/// rather than two copies drifting apart.
fn pi_extension_ts(target: &HookTarget, agent: HookAgent) -> Option<String> {
    let (slug, package) = match agent {
        HookAgent::Pi => ("pi", "@mariozechner/pi-coding-agent"),
        HookAgent::OhMyPi => ("omp", "@oh-my-pi/pi-coding-agent"),
        _ => return None,
    };
    let exe = serde_json::to_string(&target.exe.display().to_string()).ok()?;
    Some(format!(
        r#"/* hitty agent-hook {slug} bridge — generated by hitty, do not edit. */
import type {{ ExtensionAPI }} from "{package}";
import {{ spawnSync }} from "node:child_process";

const EXE = {exe};

/** The slice of Pi's handler context we read — structural, so this bridge does
 *  not depend on the context type staying exported. */
type SessionCtx = {{ sessionManager?: {{ getSessionId?(): string | undefined }} }};

function emit(event: string, ctx?: SessionCtx): void {{
  try {{
    let payload = "";
    try {{
      const id = ctx?.sessionManager?.getSessionId?.();
      if (id) payload = JSON.stringify({{ session_id: id }});
    }} catch {{}}
    const args = ["agent-hook", "{slug}", event];
    // Nothing to send → leave stdin closed rather than handing the emitter a
    // pipe it has to read to EOF.
    if (payload) {{
      spawnSync(EXE, args, {{ input: payload, stdio: ["pipe", "ignore", "ignore"] }});
    }} else {{
      spawnSync(EXE, args, {{ stdio: ["ignore", "ignore", "ignore"] }});
    }}
  }} catch {{}}
}}

export default function (pi: ExtensionAPI) {{
  if (!process.env["HITTY"]) return;
  // Extension load = the agent is running in this pane. No context here yet,
  // so the id rides on session_start instead.
  emit("session-start");
  pi.on("agent_start", (_event, ctx) => emit("prompt-submit", ctx));
  pi.on("agent_end", (_event, ctx) => emit("stop", ctx));
  pi.on("session_shutdown", (_event, ctx) => emit("session-end", ctx));
  // Last, and guarded: the three above already worked, so a Pi build that
  // rejects this event name must not take them — or the whole extension —
  // down with it.
  try {{
    pi.on("session_start", (_event, ctx) => emit("session-start", ctx));
  }} catch {{}}
}}
"#
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The exhaustive match keeps every detected agent mapped; this keeps the
    /// other direction honest, so a hooked agent cannot become unreachable
    /// from detection and silently stop being diagnosed.
    #[test]
    fn every_hooked_agent_is_reachable_from_detection() {
        for hooked in HookAgent::ALL {
            assert!(
                CLIAgent::ALL
                    .into_iter()
                    .any(|detected| HookAgent::of_detected(detected) == Some(hooked)),
                "{hooked:?} has hooks but no detected agent maps to it"
            );
        }
        for agent in [CLIAgent::Copilot, CLIAgent::Gemini, CLIAgent::Qwen] {
            assert_eq!(
                HookAgent::of_detected(agent),
                None,
                "{agent:?} stays detected without hook installation support"
            );
        }
    }

    #[test]
    fn qoder_hook_names_drop_the_cli_suffix() {
        assert_eq!(HookAgent::QoderCLI.display_name(), "Qoder");
        assert_eq!(HookAgent::QoderCLICn.display_name(), "Qoder CN");
    }

    #[test]
    fn every_hitty_daemon_host_takes_the_console_fast_path() {
        for name in ["hitty-app.exe", "hitty-server.exe", "hitty.exe"] {
            assert!(is_hitty_host_exe(name), "{name} hosts hitty shells");
        }
        for name in ["explorer.exe", "cmd.exe", "hitty", "hitty-app", "wt.exe"] {
            assert!(
                !is_hitty_host_exe(name),
                "{name} is not a hitty host process"
            );
        }
    }

    #[test]
    fn a_stop_carries_the_final_answer_and_only_a_stop_does() {
        use crate::core::cli_agent::parse_agent_event_body;

        let payload =
            r#"{"session_id":"s-1","last_assistant_message":"  Two issues:\n1. off by one  "}"#;
        let body = build_hook_body("claude", "stop", payload);
        let ev = parse_agent_event_body(body.as_bytes()).expect("the daemon parses a stop");
        assert_eq!(ev.reply.as_deref(), Some("  Two issues:\n1. off by one  "));
        assert_eq!(ev.message, None, "the answer is not a status label");

        let body = build_hook_body("claude", "notification", payload);
        let ev = parse_agent_event_body(body.as_bytes()).unwrap();
        assert_eq!(ev.reply, None, "only the end of a turn has an answer");

        let body = build_hook_body("codex", "stop", r#"{"last_assistant_message":null}"#);
        assert_eq!(parse_agent_event_body(body.as_bytes()).unwrap().reply, None);
    }

    #[test]
    fn the_terminal_fallback_reports_the_stop_without_its_answer() {
        use crate::core::cli_agent::{AgentEventKind, parse_agent_event};

        // Longer than the tokenizer's 8 KiB: written whole, the terminal
        // would drop the event, not just the text.
        let answer = "x".repeat(10_000);
        let payload = format!(r#"{{"session_id":"s-1","last_assistant_message":"{answer}"}}"#);
        let body = build_hook_body("claude", "stop", &payload);
        assert!(body.len() > 10_000);

        let seq = hook_sequence(&without_reply(&body));
        assert!(seq.len() < 200, "nothing unbounded reaches the terminal");
        let ev = parse_agent_event(&seq[2..seq.len() - 1]).expect("the stop still parses");
        assert_eq!(ev.kind, AgentEventKind::Stop);
        assert_eq!(ev.session_id.as_deref(), Some("s-1"));
        assert_eq!(ev.reply, None);

        let plain = build_hook_body("claude", "prompt-submit", r#"{"session_id":"s-1"}"#);
        assert_eq!(
            without_reply(&plain),
            plain,
            "nothing to strip, nothing rewritten"
        );
    }

    #[test]
    fn hook_sequence_round_trips_through_the_daemon_parser() {
        use crate::core::cli_agent::{AgentEventKind, CLIAgent, parse_agent_event};

        let seq = build_hook_sequence(
            "claude",
            "notification",
            r#"{"session_id":"abc-123","message":"Claude needs your permission","cwd":"/w"}"#,
        );
        let payload = &seq[2..seq.len() - 1];
        let ev = parse_agent_event(payload).expect("daemon parses the emitted event");
        assert_eq!(ev.agent, Some(CLIAgent::Claude));
        assert_eq!(ev.kind, AgentEventKind::Notification);
        assert_eq!(ev.session_id.as_deref(), Some("abc-123"));
        assert!(ev.message.as_deref().unwrap().contains("permission"));
        assert_eq!(ev.cwd.as_deref(), Some(std::path::Path::new("/w")));

        let seq = build_hook_sequence("claude", "stop", "not json at all");
        let ev = parse_agent_event(&seq[2..seq.len() - 1]).expect("bare event still parses");
        assert_eq!(ev.kind, AgentEventKind::Stop);
        assert_eq!(ev.session_id, None);

        let seq = build_hook_sequence(
            "grok",
            "session-start",
            r#"{"hookEventName":"session_start","sessionId":"g-42","cwd":"/w"}"#,
        );
        let ev = parse_agent_event(&seq[2..seq.len() - 1]).expect("daemon parses the grok event");
        assert_eq!(ev.agent, Some(CLIAgent::Grok));
        assert_eq!(ev.session_id.as_deref(), Some("g-42"));
        assert_eq!(ev.cwd.as_deref(), Some(std::path::Path::new("/w")));
    }

    /// Parses a built sequence back the way the terminal's scanner does.
    fn round_trip(
        agent: &str,
        event: &str,
        stdin_json: &str,
    ) -> crate::core::cli_agent::AgentEvent {
        let seq = build_hook_sequence(agent, event, stdin_json);
        crate::core::cli_agent::parse_agent_event(&seq[2..seq.len() - 1]).expect("parses")
    }

    #[test]
    fn a_submitted_prompt_rides_back_as_the_turns_label() {
        let ev = round_trip(
            "claude",
            "prompt-submit",
            r#"{"prompt":"restore the outline","session_id":"s-1"}"#,
        );
        assert_eq!(ev.prompt.as_deref(), Some("restore the outline"));
        assert_eq!(
            ev.message, None,
            "a prompt is not a message; the turn starts with nothing said back"
        );
    }

    #[test]
    fn antigravity_events_stay_working_until_fully_idle() {
        use crate::core::cli_agent::{AgentEventKind, AgentSessionState, AgentStatus, CLIAgent};

        let apply_hook = |state: &mut AgentSessionState, hook: &str, input: &str| {
            let event = AGY_HOOK_EVENTS
                .iter()
                .find_map(|(name, event)| (*name == hook).then_some(*event))
                .unwrap_or_else(|| panic!("Antigravity installs no {hook} hook"));
            let body = hook_body("antigravity", event, input).unwrap();
            let ev = crate::core::cli_agent::parse_agent_event_body(body.as_bytes()).unwrap();
            assert_eq!(ev.agent, Some(CLIAgent::Antigravity));
            state.apply_event(&ev);
            ev
        };

        let mut state = AgentSessionState::default();
        let ev = apply_hook(
            &mut state,
            "SessionStart",
            r#"{"conversationId":"conv-1","cwd":"/repo","hookEventName":"SessionStart","lastUserInput":"stale"}"#,
        );
        assert_eq!(ev.kind, AgentEventKind::SessionStart);
        assert_eq!(ev.prompt, None);
        assert_eq!(state.status, AgentStatus::Idle);
        assert_eq!(state.session_id.as_deref(), Some("conv-1"));
        assert!(state.rich);

        let ev = apply_hook(
            &mut state,
            "PreInvocation",
            r#"{"conversationId":"conv-1","cwd":"/repo","invocationNum":0,"lastUserInput":"继续看多语言过滤\n第二行"}"#,
        );
        assert_eq!(ev.kind, AgentEventKind::PromptSubmit);
        assert_eq!(ev.prompt.as_deref(), Some("继续看多语言过滤"));
        assert_eq!(state.status, AgentStatus::Working);

        // Follow-up model calls within the same turn keep Working, lift
        // Waiting, bump activity, and do not re-emit a prompt label.
        let activity_before = state.activity;
        state.status = AgentStatus::Waiting;
        let ev = apply_hook(
            &mut state,
            "PreInvocation",
            r#"{"conversationId":"conv-1","invocationNum":2,"lastUserInput":"继续看多语言过滤"}"#,
        );
        assert_eq!(ev.kind, AgentEventKind::ToolComplete);
        assert_eq!(ev.prompt, None);
        assert_eq!(state.status, AgentStatus::Working);
        assert!(state.activity > activity_before);

        let ev = apply_hook(
            &mut state,
            "Stop",
            r#"{"conversationId":"conv-1","terminationReason":"NO_TOOL_CALL","fullyIdle":false,"lastUserInput":"继续看多语言过滤"}"#,
        );
        assert_eq!(ev.kind, AgentEventKind::ToolComplete);
        assert_eq!(ev.prompt, None);
        assert_eq!(
            state.status,
            AgentStatus::Working,
            "a main-loop stop with running subagents is not turn completion"
        );

        // BOM-prefixed Stop payloads (PowerShell piping) still read fullyIdle.
        let ev = apply_hook(
            &mut state,
            "Stop",
            "\u{feff}{\"conversationId\":\"conv-1\",\"fullyIdle\":false}",
        );
        assert_eq!(ev.kind, AgentEventKind::ToolComplete);
        assert_eq!(state.status, AgentStatus::Working);

        let ev = apply_hook(
            &mut state,
            "Stop",
            r#"{"conversationId":"conv-1","terminationReason":"NO_TOOL_CALL","fullyIdle":true,"lastUserInput":"继续看多语言过滤"}"#,
        );
        assert_eq!(ev.kind, AgentEventKind::Stop);
        assert_eq!(ev.prompt, None);
        assert_eq!(state.status, AgentStatus::Done);

        // A new turn or background wake-up (invocationNum: 0) lifts Done back to Working.
        let ev = apply_hook(
            &mut state,
            "PreInvocation",
            r#"{"conversationId":"conv-1","invocationNum":0,"lastUserInput":"继续看多语言过滤"}"#,
        );
        assert_eq!(ev.kind, AgentEventKind::PromptSubmit);
        assert_eq!(state.status, AgentStatus::Working);

        for input in [
            r#"{"conversationId":"conv-1"}"#,
            r#"{"conversationId":"conv-1","fullyIdle":"true"}"#,
            r#"{"fullyIdle":true}"#,
            r#"{"conversationId":" ","fullyIdle":true}"#,
            "{",
        ] {
            assert!(hook_body("antigravity", "stop", input).is_none());
        }
        for reason in ["USER_CANCELED", "ERROR"] {
            let input = serde_json::json!({"conversationId":"conv-1","fullyIdle":true,"terminationReason":reason});
            apply_hook(&mut state, "Stop", &input.to_string());
            assert_eq!(state.status, AgentStatus::Idle);
        }
    }

    #[test]
    fn antigravity_workers_never_report_into_the_coordinator_pane() {
        let worker = r#"{"conversationId":"w","rootConversationId":"main","fullyIdle":true}"#;
        for &(_, event) in AGY_HOOK_EVENTS {
            assert!(hook_body("antigravity", event, worker).is_none());
        }
        assert_eq!(effective_agent("antigravity", true), "antigravity");
    }

    #[test]
    fn antigravity_hooks_own_only_their_named_group() {
        let dir = std::env::temp_dir().join(format!(
            "hitty-agy-hooks-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let host = FakeRemote::shared();
        let target = HookTarget::remote(&*host, dir.clone());
        assert_eq!(
            HookAgent::Antigravity.target_path(&target),
            dir.join(".gemini").join("config").join("hooks.json")
        );
        let path = HookAgent::Antigravity.target_path(&target);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();

        let herdr = serde_json::json!({
            "PreInvocation": [{ "type": "command", "command": "powershell herdr", "timeout": 10 }]
        });
        let win_island = serde_json::json!({
            "enabled": true,
            "Stop": [{ "command": "win-island-ctl hook agy stop", "timeout": 5 }],
            "PreToolUse": [{ "matcher": "*", "hooks": [{ "command": "win-island-ctl hook agy pre-tool-use" }] }]
        });
        let original = serde_json::json!({ "herdr": herdr, "win-island": win_island });
        std::fs::write(&path, serde_json::to_vec_pretty(&original).unwrap()).unwrap();

        assert_eq!(
            hooks_state(&target, HookAgent::Antigravity),
            HooksState::NotInstalled
        );
        install_hooks(&target, HookAgent::Antigravity).unwrap();
        assert_eq!(
            hooks_state(&target, HookAgent::Antigravity),
            HooksState::Installed
        );

        let root: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(root["herdr"], herdr);
        assert_eq!(root["win-island"], win_island);
        assert!(root.get("hooks").is_none(), "not a Claude-style hooks map");
        let group = root.get(AGY_HOOKS_KEY).unwrap();
        assert_eq!(group["enabled"], serde_json::json!(true));
        for (hook_event, hitty_event) in AGY_HOOK_EVENTS {
            let handlers = group[*hook_event].as_array().unwrap();
            assert_eq!(handlers.len(), 1);
            assert_eq!(
                handlers[0]["command"],
                serde_json::json!(target.hook_command(HookAgent::Antigravity, hitty_event))
            );
            assert_eq!(
                handlers[0]["timeout"],
                serde_json::json!(AGY_HOOK_TIMEOUT_SECS)
            );
        }

        // Tampering with our group (or disabling it) is Outdated, and install repairs it.
        let mut broken = root.clone();
        broken[AGY_HOOKS_KEY]["enabled"] = serde_json::json!(false);
        std::fs::write(&path, serde_json::to_string_pretty(&broken).unwrap()).unwrap();
        assert_eq!(
            hooks_state(&target, HookAgent::Antigravity),
            HooksState::Outdated
        );
        assert_eq!(refresh_hooks(&target), 1);
        assert_eq!(
            hooks_state(&target, HookAgent::Antigravity),
            HooksState::Installed
        );

        assert_eq!(
            uninstall_hooks(&target, HookAgent::Antigravity).unwrap(),
            HookOutcome::Removed
        );
        assert_eq!(
            hooks_state(&target, HookAgent::Antigravity),
            HooksState::NotInstalled
        );
        let after_uninstall: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(after_uninstall, original);
        assert_eq!(
            uninstall_hooks(&target, HookAgent::Antigravity).unwrap(),
            HookOutcome::NoHittyHooks
        );

        let mut mixed = root.clone();
        mixed[AGY_HOOKS_KEY]["Stop"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({"command":"echo mine"}));
        let bytes = serde_json::to_vec(&mixed).unwrap();
        std::fs::write(&path, &bytes).unwrap();
        assert_eq!(refresh_hooks(&target), 0);
        assert!(install_hooks(&target, HookAgent::Antigravity).is_err());
        assert_eq!(
            uninstall_hooks(&target, HookAgent::Antigravity).unwrap(),
            HookOutcome::NoHittyHooks
        );
        assert_eq!(std::fs::read(&path).unwrap(), bytes);

        // A user group that also happens to be named "hitty" but holds no hitty
        // command is neither reported nor overwritten nor deleted.
        let foreign = serde_json::json!({
            AGY_HOOKS_KEY: { "Stop": [{ "command": "echo my-own-stop" }] }
        });
        std::fs::write(&path, serde_json::to_vec_pretty(&foreign).unwrap()).unwrap();
        assert_eq!(
            hooks_state(&target, HookAgent::Antigravity),
            HooksState::NotInstalled
        );
        assert!(install_hooks(&target, HookAgent::Antigravity).is_err());
        assert_eq!(
            uninstall_hooks(&target, HookAgent::Antigravity).unwrap(),
            HookOutcome::NoHittyHooks
        );
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            serde_json::to_string_pretty(&foreign).unwrap()
        );

        std::fs::write(&path, b"{ broken json").unwrap();
        assert!(install_hooks(&target, HookAgent::Antigravity).is_err());
        assert!(uninstall_hooks(&target, HookAgent::Antigravity).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{ broken json");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn antigravity_local_hook_uses_console_cli_beside_gui() {
        let dir = std::env::temp_dir().join(format!(
            "hitty-agy-exe-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let app_exe = dir.join("hitty-app.exe");
        let cli_exe = dir.join("hitty.exe");
        std::fs::write(&app_exe, b"").unwrap();
        std::fs::write(&cli_exe, b"").unwrap();

        let host = local_host();
        let from_app = HookTarget {
            host: &*host,
            home: dir.clone(),
            exe: app_exe.clone(),
        };
        let from_cli = HookTarget {
            host: &*host,
            home: dir.clone(),
            exe: cli_exe.clone(),
        };
        let app_cmd = from_app.hook_command(HookAgent::Antigravity, "stop");
        assert!(app_cmd.contains("hitty.exe"), "{app_cmd}");
        assert!(!app_cmd.contains("hitty-app.exe"), "{app_cmd}");
        assert!(
            app_cmd.ends_with("agent-hook antigravity stop"),
            "{app_cmd}"
        );
        assert_eq!(
            app_cmd,
            from_cli.hook_command(HookAgent::Antigravity, "stop")
        );
        assert!(
            from_app
                .hook_command(HookAgent::Claude, "stop")
                .contains("hitty-app.exe")
        );

        std::fs::remove_file(&cli_exe).unwrap();
        assert!(
            from_app
                .hook_command(HookAgent::Antigravity, "stop")
                .contains("hitty-app.exe")
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_prompt_is_cut_to_its_first_line() {
        let ev = round_trip(
            "claude",
            "prompt-submit",
            r#"{"prompt":"\n\n  what did we decide  \nand then some more\nand more"}"#,
        );
        assert_eq!(
            ev.prompt.as_deref(),
            Some("what did we decide"),
            "later lines wrapped when they were drawn and would only fail the search"
        );
    }

    #[test]
    fn a_pasted_file_cannot_cost_the_whole_event() {
        let prompt = "x".repeat(64 * 1024);
        let ev = round_trip(
            "claude",
            "prompt-submit",
            &serde_json::json!({ "prompt": prompt }).to_string(),
        );
        assert_eq!(
            ev.prompt.map(|p| p.chars().count()),
            Some(PROMPT_LABEL_MAX),
            "the tokenizer abandons an oversized payload rather than truncating it"
        );
    }

    #[test]
    fn a_prompt_of_wide_characters_is_cut_on_a_character_boundary() {
        let prompt = "把大纲恢复一下".repeat(100);
        let ev = round_trip(
            "claude",
            "prompt-submit",
            &serde_json::json!({ "prompt": prompt }).to_string(),
        );
        assert_eq!(ev.prompt.map(|p| p.chars().count()), Some(PROMPT_LABEL_MAX));
    }

    #[test]
    fn an_agent_that_reports_no_prompt_carries_none() {
        assert_eq!(round_trip("codex", "stop", "{}").prompt, None);
        assert_eq!(
            round_trip("claude", "prompt-submit", r#"{"prompt":"   "}"#).prompt,
            None,
            "whitespace is not a label"
        );
    }

    #[test]
    fn grok_run_hooks_are_relabeled_to_grok() {
        assert_eq!(effective_agent("claude", true), "grok");
        assert_eq!(effective_agent("grok", true), "grok");
        assert_eq!(effective_agent("claude", false), "claude");
        assert_eq!(effective_agent("grok", false), "grok");
    }

    #[test]
    fn every_installed_event_parses_as_a_sentinel_kind() {
        use crate::core::cli_agent::parse_agent_event;

        let mut events: Vec<&str> = CLAUDE_HOOK_EVENTS
            .iter()
            .chain(CODEX_HOOK_EVENTS)
            .chain(DROID_HOOK_EVENTS)
            .chain(QODER_HOOK_EVENTS)
            .chain(GOOSE_HOOK_EVENTS)
            .chain(KIMI_HOOK_EVENTS)
            .chain(CODEBUDDY_HOOK_EVENTS)
            .map(|(_, e)| *e)
            .chain(GROK_HOOK_EVENTS.iter().map(|(_, e, _)| *e))
            .collect();
        events.extend([
            "prompt-submit",
            "permission-request",
            "stop",
            "session-end",
            "session-start",
        ]);
        for event in events {
            let seq = build_hook_sequence("codex", event, "{}");
            let ev = parse_agent_event(&seq[2..seq.len() - 1])
                .unwrap_or_else(|| panic!("event {event:?} must parse"));
            let kind_json = serde_json::to_value(ev.kind).unwrap();
            assert_eq!(kind_json, serde_json::Value::String(event.to_string()));
        }
    }

    #[test]
    fn the_new_hook_agents_target_the_paths_their_clis_read() {
        let host = FakeRemote::shared();
        let t = HookTarget::remote(&*host, PathBuf::from("/home/me"));

        for (agent, want) in [
            (HookAgent::Droid, "/home/me/.factory/settings.json"),
            (
                HookAgent::Goose,
                "/home/me/.agents/plugins/hitty/hooks/hooks.json",
            ),
            (HookAgent::Kimi, "/home/me/.kimi-code/config.toml"),
            (HookAgent::QoderCLI, "/home/me/.qoder/settings.json"),
            (HookAgent::QoderCLICn, "/home/me/.qoder-cn/settings.json"),
            (HookAgent::CodeBuddy, "/home/me/.codebuddy/settings.json"),
            (HookAgent::Antigravity, "/home/me/.gemini/config/hooks.json"),
        ] {
            assert_eq!(
                agent.target_path(&t),
                PathBuf::from(want),
                "{} writes somewhere its CLI does not read",
                agent.slug()
            );
        }

        let dir = std::env::temp_dir().join(format!("hitty-new-hooks-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let real = HookTarget::remote(&*host, dir.clone());

        for agent in [
            HookAgent::Droid,
            HookAgent::Goose,
            HookAgent::Kimi,
            HookAgent::QoderCLI,
            HookAgent::QoderCLICn,
            HookAgent::CodeBuddy,
            HookAgent::Antigravity,
        ] {
            assert_eq!(hooks_state(&real, agent), HooksState::NotInstalled);
            install_hooks(&real, agent).unwrap_or_else(|e| panic!("{}: {e}", agent.slug()));
            assert_eq!(
                hooks_state(&real, agent),
                HooksState::Installed,
                "{} does not read back what it wrote",
                agent.slug()
            );
            let written = std::fs::read_to_string(agent.target_path(&real)).unwrap();
            assert!(
                written.contains(&format!("agent-hook {}", agent.slug())),
                "{} wrote a config without its own emitter",
                agent.slug()
            );
            uninstall_hooks(&real, agent).unwrap_or_else(|e| panic!("{}: {e}", agent.slug()));
            assert_eq!(hooks_state(&real, agent), HooksState::NotInstalled);
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn qoder_compaction_preserves_the_active_turn() {
        use crate::core::cli_agent::{AgentSessionState, AgentStatus};

        let mut state = AgentSessionState::default();
        state.apply_event(&round_trip(
            "qodercli",
            "prompt-submit",
            r#"{"session_id":"q-1","cwd":"/repo","prompt":"Continue the task"}"#,
        ));
        let before = state.clone();
        let compact = r#"{"session_id":"q-1","cwd":"/repo","source":"compact"}"#;
        if let Some(event) = effective_event("qodercli", "session-start", compact) {
            state.apply_event(&round_trip("qodercli", event, compact));
        }
        assert_eq!(state, before, "compaction must preserve the active turn");

        state.apply_event(&round_trip("qodercli", "tool-complete", "{}"));
        assert_eq!(state.status, AgentStatus::Working);
        state.apply_event(&round_trip("qodercli", "stop", "{}"));
        assert_eq!(state.status, AgentStatus::Done);

        for input in [
            r#"{"source":"startup","message":"compact"}"#,
            r#"{"source":"resume"}"#,
            r#"{"source":"clear"}"#,
            "{}",
            "not JSON",
        ] {
            let event = effective_event("qodercli", "session-start", input)
                .expect("ordinary session starts still reach the state machine");
            let mut session = before.clone();
            session.apply_event(&round_trip("qodercli", event, input));
            assert_eq!(session.status, AgentStatus::Idle, "{input}");
        }
        assert_eq!(
            effective_event("claude", "session-start", compact),
            Some("session-start"),
            "the filter is specific to Qoder"
        );
        assert_eq!(
            effective_event("qodercli", "prompt-submit", compact),
            Some("prompt-submit")
        );
    }

    #[test]
    fn qoder_mcp_elicitation_waits_for_user_input() {
        use crate::core::cli_agent::{AgentSessionState, AgentStatus};

        let apply_hook = |state: &mut AgentSessionState, hook: &str, input: &str| {
            let event = HookAgent::QoderCLI
                .hook_map_events()
                .unwrap()
                .iter()
                .find_map(|(name, event)| (*name == hook).then_some(*event))
                .and_then(|event| effective_event("qodercli", event, input));
            if let Some(event) = event {
                state.apply_event(&round_trip("qodercli", event, input));
            }
        };
        let mut state = AgentSessionState::default();
        apply_hook(
            &mut state,
            "UserPromptSubmit",
            r#"{"session_id":"q-1","prompt":"Look up my tickets"}"#,
        );
        assert_eq!(state.status, AgentStatus::Working);
        // Qoder says outright when it is blocked — `PermissionRequest` and
        // `Elicitation` — so it must not also carry `Notification`, which
        // fires for non-blocking alerts and would strand the pane on
        // "waiting". Asserting the map has no seat for it is the check; a
        // `Notification` payload put through `apply_hook` would be dropped
        // for want of one and prove nothing.
        assert!(
            !HookAgent::QoderCLI
                .hook_map_events()
                .unwrap()
                .iter()
                .any(|(hook, _)| *hook == "Notification"),
            "an unblocking alert must not read as a question"
        );

        // The MCP tool is already authorized, so no PermissionRequest precedes
        // its request for more information from the user.
        apply_hook(
            &mut state,
            "Elicitation",
            r#"{
                "session_id":"q-1",
                "hook_event_name":"Elicitation",
                "mcp_server_name":"tickets",
                "message":"Choose a project",
                "mode":"form"
            }"#,
        );
        assert_eq!(state.status, AgentStatus::Waiting);
        assert_eq!(state.message.as_deref(), Some("Choose a project"));
        assert_eq!(state.session_id.as_deref(), Some("q-1"));

        apply_hook(&mut state, "PostToolUse", r#"{"session_id":"q-1"}"#);
        assert_eq!(state.status, AgentStatus::Working);
        assert_eq!(state.message, None);
        apply_hook(&mut state, "Stop", r#"{"session_id":"q-1"}"#);
        assert_eq!(state.status, AgentStatus::Done);
    }

    /// CodeBuddy reuses Claude Code's hook shape and payload, so a turn walks
    /// the same way — but it fires `SessionStart` with `source: "compact"`
    /// in the middle of a turn, which must not reset the pane to idle.
    #[test]
    fn codebuddy_turns_survive_compaction_and_record_the_session() {
        use crate::core::cli_agent::{AgentSessionState, AgentStatus, CLIAgent};

        let apply_hook = |state: &mut AgentSessionState, hook: &str, input: &str| {
            let event = HookAgent::CodeBuddy
                .hook_map_events()
                .unwrap()
                .iter()
                .find_map(|(name, event)| (*name == hook).then_some(*event))
                .unwrap_or_else(|| panic!("CodeBuddy installs no {hook} hook"));
            if let Some(event) = effective_event("codebuddy", event, input) {
                let ev = round_trip("codebuddy", event, input);
                assert_eq!(ev.agent, Some(CLIAgent::CodeBuddy));
                state.apply_event(&ev);
            }
        };
        let mut state = AgentSessionState::default();
        apply_hook(
            &mut state,
            "SessionStart",
            r#"{"session_id":"cb-1","cwd":"/repo","source":"startup"}"#,
        );
        assert_eq!(state.status, AgentStatus::Idle);
        apply_hook(
            &mut state,
            "UserPromptSubmit",
            r#"{"session_id":"cb-1","cwd":"/repo","prompt":"Fix the build"}"#,
        );
        assert_eq!(state.status, AgentStatus::Working);

        let before = state.clone();
        apply_hook(
            &mut state,
            "SessionStart",
            r#"{"session_id":"cb-1","cwd":"/repo","source":"compact"}"#,
        );
        assert_eq!(state, before, "compaction must preserve the active turn");

        apply_hook(
            &mut state,
            "PermissionRequest",
            r#"{"session_id":"cb-1","tool_name":"Bash"}"#,
        );
        assert_eq!(state.status, AgentStatus::Waiting);
        apply_hook(&mut state, "PostToolUse", r#"{"session_id":"cb-1"}"#);
        assert_eq!(state.status, AgentStatus::Working);
        apply_hook(&mut state, "StopFailure", r#"{"session_id":"cb-1"}"#);
        assert_eq!(state.status, AgentStatus::Done, "a failed turn still ends");
        assert_eq!(state.session_id.as_deref(), Some("cb-1"));
        assert_eq!(state.cwd.as_deref(), Some(Path::new("/repo")));

        assert!(
            !HookAgent::CodeBuddy
                .hook_map_events()
                .unwrap()
                .iter()
                .any(|(hook, _)| *hook == "Notification"),
            "PermissionRequest reports the block; Notification would only muddy it"
        );
    }

    #[test]
    fn droid_notifications_filter_to_permission_requests() {
        assert_eq!(
            effective_event(
                "droid",
                "notification",
                r#"{"notification_type":"permission_prompt"}"#
            ),
            Some("permission-request")
        );
        // A non-blocking alert must not strand the pane on "waiting".
        assert_eq!(
            effective_event(
                "droid",
                "notification",
                r#"{"notification_type":"auth_success"}"#
            ),
            None,
            "droid reported an idle notification as a block"
        );
    }

    #[test]
    fn uninstalling_goose_takes_its_generated_plugin_dirs_with_it() {
        let root = std::env::temp_dir().join(format!("hitty-goose-test-{}", std::process::id()));
        let plugins = root.join("plugins");
        let plugin = plugins.join("hitty");
        let hooks_dir = plugin.join("hooks");
        std::fs::create_dir_all(&hooks_dir).unwrap();
        let path = hooks_dir.join("hooks.json");

        let host = local_host();
        let t = HookTarget::local(&*host).expect("home resolves in tests");
        let content = goose_hooks_json(&t).expect("goose content builds");
        assert!(content.contains("agent-hook goose"));
        let marker = "agent-hook goose";

        owned_file_install(&t, &path, &content, marker).expect("install");
        owned_file_uninstall(&t, &path, marker).expect("uninstall");

        assert!(!path.exists());
        assert!(!hooks_dir.exists(), "the generated hooks/ dir goes too");
        assert!(!plugin.exists(), "and the hitty plugin dir above it");
        assert!(plugins.exists(), "but never the shared plugins/ dir");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn grok_notifications_filter_to_permission_requests() {
        assert_eq!(
            effective_event(
                "grok",
                "notification",
                r#"{"notificationType":"elicitation_dialog","message":"User question requested"}"#
            ),
            Some("permission-request")
        );
        for noisy in ["permission_prompt", "task_complete", "agent_error"] {
            assert_eq!(
                effective_event(
                    "grok",
                    "notification",
                    &format!(r#"{{"notificationType":"{noisy}"}}"#)
                ),
                None,
                "grok {noisy} is not a block"
            );
        }
        assert_eq!(effective_event("claude", "notification", "{}"), None);
        assert_eq!(effective_event("grok", "stop", "{}"), Some("stop"));
    }

    #[cfg(unix)]
    #[test]
    fn ancestor_tty_device_is_none_or_a_dev_path() {
        match ancestor_tty_device() {
            None => {}
            Some(dev) => assert!(
                dev.starts_with("/dev/"),
                "a resolved tty must be an openable device path, got {dev:?}"
            ),
        }
    }

    #[test]
    fn marker_detection_matches_our_entries_only() {
        let ours = serde_json::json!({
            "hooks": [{ "type": "command", "command": "\"/x/hitty\" agent-hook claude stop" }]
        });
        assert!(marker_command(&ours, "agent-hook claude").is_some());
        assert!(marker_command(&ours, "agent-hook codex").is_none());
        let theirs = serde_json::json!({
            "hooks": [{ "type": "command", "command": "afplay /System/Library/Sounds/Glass.aiff" }]
        });
        assert!(marker_command(&theirs, "agent-hook claude").is_none());
        assert!(marker_command(&serde_json::json!({}), "agent-hook claude").is_none());
    }

    fn local_host() -> crate::host::SharedHost {
        crate::host::local::LocalHost::new()
    }

    struct FakeRemote(crate::host::SharedHost);

    impl FakeRemote {
        fn shared() -> crate::host::SharedHost {
            std::sync::Arc::new(FakeRemote(local_host()))
        }
    }

    impl Host for FakeRemote {
        fn id(&self) -> crate::host::HostId {
            crate::host::HostId::from_connection_key("ssh-direct:me@box:22")
        }
        fn separator(&self) -> char {
            '/'
        }
        fn is_absolute(&self, p: &Path) -> bool {
            p.to_string_lossy().starts_with('/')
        }
        fn read_dir(&self, dir: &Path, root: Option<&Path>) -> io::Result<Vec<crate::host::Entry>> {
            self.0.read_dir(dir, root)
        }
        fn stat(&self, p: &Path) -> io::Result<crate::host::Meta> {
            self.0.stat(p)
        }
        fn read_file(&self, p: &Path, max_bytes: u64) -> io::Result<Vec<u8>> {
            self.0.read_file(p, max_bytes)
        }
        fn canonicalize(&self, p: &Path) -> io::Result<PathBuf> {
            self.0.canonicalize(p)
        }
        fn search(
            &self,
            roots: &[PathBuf],
            query: &str,
            limit: usize,
            max_dirs: usize,
            show_hidden: bool,
        ) -> io::Result<Vec<crate::host::SearchHit>> {
            self.0.search(roots, query, limit, max_dirs, show_hidden)
        }
        fn write_file(&self, p: &Path, bytes: &[u8]) -> io::Result<crate::host::Meta> {
            self.0.write_file(p, bytes)
        }
        fn create_file_new(&self, p: &Path) -> io::Result<()> {
            self.0.create_file_new(p)
        }
        fn create_dir(&self, p: &Path, recursive: bool) -> io::Result<()> {
            self.0.create_dir(p, recursive)
        }
        fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
            self.0.rename(from, to)
        }
        fn remove(&self, p: &Path, recursive: bool) -> io::Result<()> {
            self.0.remove(p, recursive)
        }
        fn repo_root(&self, p: &Path) -> io::Result<Option<PathBuf>> {
            self.0.repo_root(p)
        }
        fn git(&self, cwd: &Path, args: &[&str]) -> io::Result<crate::host::Output> {
            self.0.git(cwd, args)
        }
        fn shells(&self) -> io::Result<crate::host::ShellInventory> {
            self.0.shells()
        }
        fn watch(&self, dirs: &[PathBuf]) -> io::Result<crate::host::WatchSub> {
            self.0.watch(dirs)
        }
    }

    #[test]
    fn hook_command_quotes_the_exe_path() {
        let host = local_host();
        let target = HookTarget::local(&*host).expect("home resolves in tests");
        let cmd = target.hook_command(HookAgent::Claude, "stop");
        // On Windows the executable may be emitted as a bare PATH-resolvable
        // name: PowerShell cannot invoke a quoted path without the `&` call
        // operator, so quoting is avoided whenever possible.
        #[cfg(not(windows))]
        assert!(cmd.starts_with('"'));
        assert!(cmd.ends_with("agent-hook claude stop"));
    }

    #[test]
    fn remote_paths_are_built_in_the_remote_machine_s_spelling() {
        let host = FakeRemote::shared();
        let target = HookTarget::remote(&*host, PathBuf::from("/home/me"));

        for (agent, expected) in [
            (HookAgent::Claude, "/home/me/.claude/settings.json"),
            (HookAgent::Codex, "/home/me/.codex/hooks.json"),
            (
                HookAgent::OpenCode,
                "/home/me/.config/opencode/plugins/hitty.js",
            ),
            (
                HookAgent::Pi,
                "/home/me/.pi/agent/extensions/hitty/index.ts",
            ),
            (HookAgent::Grok, "/home/me/.grok/hooks/hitty.json"),
            (
                HookAgent::OhMyPi,
                "/home/me/.omp/agent/extensions/hitty/index.ts",
            ),
            (HookAgent::Kimi, "/home/me/.kimi-code/config.toml"),
            (HookAgent::QoderCLI, "/home/me/.qoder/settings.json"),
            (HookAgent::QoderCLICn, "/home/me/.qoder-cn/settings.json"),
            (HookAgent::CodeBuddy, "/home/me/.codebuddy/settings.json"),
            (HookAgent::Antigravity, "/home/me/.gemini/config/hooks.json"),
        ] {
            assert_eq!(
                agent.target_path(&target),
                PathBuf::from(expected),
                "{agent:?} target path"
            );
            assert_eq!(
                agent.target_display(&target),
                expected.replacen("/home/me/", "~/", 1),
                "{agent:?} display path"
            );
        }
    }

    #[test]
    fn the_hook_command_names_the_binary_on_that_machine() {
        let host = FakeRemote::shared();
        let target = HookTarget::remote(&*host, PathBuf::from("/home/me"));
        let dialect = crate::daemon::install::RemoteProtocol::of_this_build();
        let name = format!("hitty-server-c{}p{}", dialect.control, dialect.protocol);
        assert_eq!(
            target.hook_command(HookAgent::Claude, "stop"),
            format!("\"/home/me/.local/share/hitty/bin/{name}\" agent-hook claude stop")
        );

        let local = local_host();
        let here = HookTarget::local(&*local).expect("home resolves in tests");
        let exe = std::env::current_exe().unwrap();
        let command_exe = here
            .hook_command_exe(&exe)
            .unwrap_or_else(|| format!("\"{}\"", exe.display()));
        assert_eq!(
            here.hook_command(HookAgent::Claude, "stop"),
            format!("{command_exe} agent-hook claude stop")
        );
    }

    #[test]
    fn a_remote_install_round_trips_through_the_host() {
        let dir = std::env::temp_dir().join(format!("hitty-remote-hooks-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let host = FakeRemote::shared();
        let target = HookTarget::remote(&*host, dir.clone());

        for agent in [
            HookAgent::Claude,
            HookAgent::Grok,
            HookAgent::OhMyPi,
            HookAgent::Antigravity,
        ] {
            assert_eq!(hooks_state(&target, agent), HooksState::NotInstalled);
            install_hooks(&target, agent).expect("install succeeds");
            assert_eq!(hooks_state(&target, agent), HooksState::Installed);
            let path = agent.target_path(&target);
            let dialect = crate::daemon::install::RemoteProtocol::of_this_build();
            assert!(std::fs::read_to_string(&path).unwrap().contains(&format!(
                "hitty-server-c{}p{}",
                dialect.control, dialect.protocol
            )));
            uninstall_hooks(&target, agent).expect("uninstall succeeds");
            assert_eq!(hooks_state(&target, agent), HooksState::NotInstalled);
        }

        let summary = install_hooks(&target, HookAgent::Codex).expect("codex install succeeds");
        assert_eq!(
            summary,
            HookOutcome::InstalledEnableCodexThere,
            "a remote codex install has to hand the leftover step back to the caller"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn owned_file_contents_carry_marker_and_exe() {
        let exe_raw = std::env::current_exe().unwrap().display().to_string();
        let exe_json = serde_json::to_string(&exe_raw).unwrap();
        let exe = exe_json.trim_matches('"').to_string();
        let host = local_host();
        let target = HookTarget::local(&*host).expect("home resolves in tests");
        let hook_exe_raw = target
            .hook_command_exe(&target.exe)
            .unwrap_or_else(|| exe_raw.clone());
        let hook_exe_json = serde_json::to_string(&hook_exe_raw).unwrap();
        let hook_exe = hook_exe_json.trim_matches('"');

        let opencode = opencode_plugin_js(&target).expect("opencode content builds");
        assert!(opencode.contains("agent-hook opencode"));
        assert!(opencode.contains(hook_exe));
        assert!(opencode.contains(r#"process.env["HITTY"]"#));
        for (needle, message) in [
            (
                "properties.sessionID",
                "opencode captures the session id from event properties",
            ),
            (
                r#"session_id: sessionId"#,
                "opencode forwards the session id to the emitter",
            ),
            (
                "session.status",
                "opencode maps session.status busy/idle to prompt-submit/stop",
            ),
            (
                "session.idle",
                "opencode still maps the session.idle event to stop",
            ),
            (
                "info.parentID",
                "opencode tells a subagent's child session apart from the pane's own",
            ),
            (
                "children.has(properties.sessionID)",
                "opencode lets a child session's events pass without touching the pane",
            ),
        ] {
            assert!(opencode.contains(needle), "{message}");
        }

        for (agent, slug, package) in [
            (HookAgent::Pi, "pi", "@mariozechner/pi-coding-agent"),
            (HookAgent::OhMyPi, "omp", "@oh-my-pi/pi-coding-agent"),
        ] {
            let bridge =
                pi_extension_ts(&target, agent).unwrap_or_else(|| panic!("{slug} content builds"));
            assert!(bridge.contains(&format!("agent-hook {slug}")));
            assert!(bridge.contains(&format!(r#"["agent-hook", "{slug}", event]"#)));
            assert!(bridge.contains(&format!(r#"from "{package}""#)));
            assert!(bridge.contains(&exe));
            assert!(bridge.contains(r#"process.env["HITTY"]"#));
            assert!(bridge.contains("getSessionId"));
            assert!(bridge.contains("session_id"));
            assert!(bridge.contains(r#"stdio: ["pipe", "ignore", "ignore"]"#));
            for event in [
                "session_start",
                "agent_start",
                "agent_end",
                "session_shutdown",
            ] {
                assert!(
                    bridge.contains(&format!(r#"pi.on("{event}""#)),
                    "{slug} bridge subscribes to {event}"
                );
            }
        }
        assert!(
            pi_extension_ts(&target, HookAgent::Claude).is_none(),
            "only the two Pi-shaped agents get this bridge"
        );

        let grok = grok_hooks_json(&target).expect("grok content builds");
        let parsed: serde_json::Value = serde_json::from_str(&grok).expect("valid JSON");
        for (event, sentinel, matcher) in GROK_HOOK_EVENTS {
            let group = &parsed["hooks"][*event][0];
            let cmd = group["hooks"][0]["command"]
                .as_str()
                .unwrap_or_else(|| panic!("grok {event} carries a command"));
            assert!(
                cmd.ends_with(&format!("agent-hook grok {sentinel}")),
                "grok {event} runs the emitter with {sentinel}, got {cmd}"
            );
            assert_eq!(
                group.get("matcher").and_then(|m| m.as_str()),
                *matcher,
                "grok {event} matcher"
            );
        }
        assert!(grok.contains(hook_exe));
    }

    #[test]
    fn owned_file_round_trip_and_ownership_guard() {
        let dir = std::env::temp_dir().join(format!("hitty-owned-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("hitty.json");
        let marker = "agent-hook grok";
        let host = local_host();
        let t = HookTarget::local(&*host).expect("home resolves in tests");
        let content = grok_hooks_json(&t).unwrap();

        assert_eq!(
            owned_file_state(&t, &path, &content, marker),
            HooksState::NotInstalled
        );
        owned_file_install(&t, &path, &content, marker).expect("fresh install succeeds");
        assert_eq!(
            owned_file_state(&t, &path, &content, marker),
            HooksState::Installed
        );

        std::fs::write(&path, content.replace(marker, "agent-hook grok --old")).unwrap();
        assert_eq!(
            owned_file_state(&t, &path, &content, marker),
            HooksState::Outdated
        );
        owned_file_install(&t, &path, &content, marker).expect("reinstall over our own file");
        assert_eq!(
            owned_file_state(&t, &path, &content, marker),
            HooksState::Installed
        );

        std::fs::write(&path, "// my own hooks, hands off").unwrap();
        assert!(owned_file_install(&t, &path, &content, marker).is_err());
        assert!(owned_file_uninstall(&t, &path, marker).is_err());

        std::fs::write(&path, &content).unwrap();
        owned_file_uninstall(&t, &path, marker).expect("uninstall succeeds");
        assert!(!path.exists());
        owned_file_uninstall(&t, &path, marker).expect("uninstall is idempotent");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn qoder_config_dir_controls_local_hook_lifecycle() {
        const CASE_ENV: &str = "HITTY_TEST_QODER_CONFIG_CASE";
        const ROOT_ENV: &str = "HITTY_TEST_QODER_CONFIG_ROOT";
        let Ok(case) = std::env::var(CASE_ENV) else {
            // Each case gets its own environment, without changing the one
            // shared by the other tests or touching the user's settings.
            for case in ["override", "empty", "unset"] {
                let sandbox = tempfile::tempdir().unwrap();
                let mut child = std::process::Command::new(std::env::current_exe().unwrap());
                child
                    .args([
                        "--exact",
                        "core::agent_hooks::tests::qoder_config_dir_controls_local_hook_lifecycle",
                        "--nocapture",
                    ])
                    .env(CASE_ENV, case)
                    .env(ROOT_ENV, sandbox.path());
                match case {
                    "override" => {
                        child.env("QODER_CONFIG_DIR", sandbox.path().join("custom config"))
                    }
                    "empty" => child.env("QODER_CONFIG_DIR", ""),
                    _ => child.env_remove("QODER_CONFIG_DIR"),
                };
                let output = crate::core::proc::output_within(
                    crate::core::proc::hide_console(&mut child),
                    std::time::Duration::from_secs(30),
                )
                .expect("run the isolated Qoder hook test");
                assert!(
                    output.status.success(),
                    "{case}:\n{}\n{}",
                    String::from_utf8_lossy(&output.stdout),
                    String::from_utf8_lossy(&output.stderr),
                );
            }
            return;
        };

        let root = PathBuf::from(std::env::var_os(ROOT_ENV).unwrap());
        let host = local_host();
        let target = HookTarget {
            host: &*host,
            home: root.join("home"),
            exe: std::env::current_exe().unwrap(),
        };
        let default_settings = target.home.join(".qoder").join("settings.json");
        let custom_settings = root.join("custom config").join("settings.json");
        let (settings, untouched) = if case == "override" {
            (&custom_settings, &default_settings)
        } else {
            (&default_settings, &custom_settings)
        };
        let user_config = serde_json::json!({
            "model": "qoder-test",
            "hooks": {
                "Stop": [{ "hooks": [{ "type": "command", "command": "echo user-hook" }] }]
            }
        });
        for path in [settings, untouched] {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, user_config.to_string()).unwrap();
        }

        let agent = HookAgent::QoderCLI;
        assert_eq!(agent.target_path(&target), *settings);
        let remote_host = FakeRemote::shared();
        let remote = HookTarget::remote(&*remote_host, PathBuf::from("/home/me"));
        assert_eq!(
            agent.target_path(&remote),
            PathBuf::from("/home/me/.qoder/settings.json"),
            "a local override must not redirect remote hooks"
        );

        assert_eq!(hooks_state(&target, agent), HooksState::NotInstalled);
        assert_eq!(
            install_hooks(&target, agent).unwrap(),
            HookOutcome::Installed
        );
        assert_eq!(hooks_state(&target, agent), HooksState::Installed);
        assert!(
            std::fs::read_to_string(settings)
                .unwrap()
                .contains("agent-hook qodercli")
        );
        assert_eq!(
            uninstall_hooks(&target, agent).unwrap(),
            HookOutcome::Removed
        );
        assert_eq!(hooks_state(&target, agent), HooksState::NotInstalled);
        for path in [settings, untouched] {
            let actual: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
            assert_eq!(actual, user_config, "{}", path.display());
        }
    }

    #[test]
    fn qoder_cn_config_dir_controls_local_hook_lifecycle() {
        const CASE_ENV: &str = "HITTY_TEST_QODER_CN_CONFIG_CASE";
        const ROOT_ENV: &str = "HITTY_TEST_QODER_CN_CONFIG_ROOT";
        let Ok(case) = std::env::var(CASE_ENV) else {
            for case in ["override", "empty", "unset"] {
                let sandbox = tempfile::tempdir().unwrap();
                let mut child = std::process::Command::new(std::env::current_exe().unwrap());
                child
                    .args([
                        "--exact",
                        "core::agent_hooks::tests::qoder_cn_config_dir_controls_local_hook_lifecycle",
                        "--nocapture",
                    ])
                    .env(CASE_ENV, case)
                    .env(ROOT_ENV, sandbox.path());
                match case {
                    "override" => {
                        child.env("QODERCN_CONFIG_DIR", sandbox.path().join("custom config"))
                    }
                    "empty" => child.env("QODERCN_CONFIG_DIR", ""),
                    _ => child.env_remove("QODERCN_CONFIG_DIR"),
                };
                let output = crate::core::proc::output_within(
                    crate::core::proc::hide_console(&mut child),
                    std::time::Duration::from_secs(30),
                )
                .expect("run the isolated Qoder CN hook test");
                assert!(
                    output.status.success(),
                    "{case}:\n{}\n{}",
                    String::from_utf8_lossy(&output.stdout),
                    String::from_utf8_lossy(&output.stderr),
                );
            }
            return;
        };

        let root = PathBuf::from(std::env::var_os(ROOT_ENV).unwrap());
        let host = local_host();
        let target = HookTarget {
            host: &*host,
            home: root.join("home"),
            exe: std::env::current_exe().unwrap(),
        };
        let default_settings = target.home.join(".qoder-cn").join("settings.json");
        let custom_settings = root.join("custom config").join("settings.json");
        let (settings, untouched) = if case == "override" {
            (&custom_settings, &default_settings)
        } else {
            (&default_settings, &custom_settings)
        };
        let user_config = serde_json::json!({
            "model": "qoder-cn-test",
            "hooks": {
                "Stop": [{ "hooks": [{ "type": "command", "command": "echo user-hook" }] }]
            }
        });
        for path in [settings, untouched] {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, user_config.to_string()).unwrap();
        }

        let agent = HookAgent::QoderCLICn;
        assert_eq!(agent.target_path(&target), *settings);
        let remote_host = FakeRemote::shared();
        let remote = HookTarget::remote(&*remote_host, PathBuf::from("/home/me"));
        assert_eq!(
            agent.target_path(&remote),
            PathBuf::from("/home/me/.qoder-cn/settings.json"),
            "a local override must not redirect remote hooks"
        );

        assert_eq!(hooks_state(&target, agent), HooksState::NotInstalled);
        assert_eq!(
            install_hooks(&target, agent).unwrap(),
            HookOutcome::Installed
        );
        assert_eq!(hooks_state(&target, agent), HooksState::Installed);
        assert!(
            std::fs::read_to_string(settings)
                .unwrap()
                .contains("agent-hook qoderclicn")
        );
        assert_eq!(
            uninstall_hooks(&target, agent).unwrap(),
            HookOutcome::Removed
        );
        assert_eq!(hooks_state(&target, agent), HooksState::NotInstalled);
        for path in [settings, untouched] {
            let actual: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
            assert_eq!(actual, user_config, "{}", path.display());
        }
    }

    #[test]
    fn codebuddy_config_dir_controls_local_hook_lifecycle() {
        const CASE_ENV: &str = "HITTY_TEST_CODEBUDDY_CONFIG_CASE";
        const ROOT_ENV: &str = "HITTY_TEST_CODEBUDDY_CONFIG_ROOT";
        let Ok(case) = std::env::var(CASE_ENV) else {
            // Each case gets its own environment, without changing the one
            // shared by the other tests or touching the user's settings.
            for case in ["override", "blank", "unset"] {
                let sandbox = tempfile::tempdir().unwrap();
                let mut child = std::process::Command::new(std::env::current_exe().unwrap());
                child
                    .args([
                        "--exact",
                        "core::agent_hooks::tests::codebuddy_config_dir_controls_local_hook_lifecycle",
                        "--nocapture",
                    ])
                    .env(CASE_ENV, case)
                    .env(ROOT_ENV, sandbox.path());
                match case {
                    "override" => {
                        child.env("CODEBUDDY_CONFIG_DIR", sandbox.path().join("custom config"))
                    }
                    // CodeBuddy trims the value, so whitespace is as unset as empty.
                    "blank" => child.env("CODEBUDDY_CONFIG_DIR", "  "),
                    _ => child.env_remove("CODEBUDDY_CONFIG_DIR"),
                };
                let output = crate::core::proc::output_within(
                    crate::core::proc::hide_console(&mut child),
                    std::time::Duration::from_secs(30),
                )
                .expect("run the isolated CodeBuddy hook test");
                assert!(
                    output.status.success(),
                    "{case}:\n{}\n{}",
                    String::from_utf8_lossy(&output.stdout),
                    String::from_utf8_lossy(&output.stderr),
                );
            }
            return;
        };

        let root = PathBuf::from(std::env::var_os(ROOT_ENV).unwrap());
        let host = local_host();
        let target = HookTarget {
            host: &*host,
            home: root.join("home"),
            exe: std::env::current_exe().unwrap(),
        };
        let default_settings = target.home.join(".codebuddy").join("settings.json");
        let custom_settings = root.join("custom config").join("settings.json");
        let (settings, untouched) = if case == "override" {
            (&custom_settings, &default_settings)
        } else {
            (&default_settings, &custom_settings)
        };
        let user_config = serde_json::json!({
            "model": "codebuddy-test",
            "hooks": {
                "Stop": [{ "hooks": [{ "type": "command", "command": "echo user-hook" }] }]
            }
        });
        for path in [settings, untouched] {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, user_config.to_string()).unwrap();
        }

        let agent = HookAgent::CodeBuddy;
        assert_eq!(agent.target_path(&target), *settings);
        let remote_host = FakeRemote::shared();
        let remote = HookTarget::remote(&*remote_host, PathBuf::from("/home/me"));
        assert_eq!(
            agent.target_path(&remote),
            PathBuf::from("/home/me/.codebuddy/settings.json"),
            "a local override must not redirect remote hooks"
        );

        assert_eq!(hooks_state(&target, agent), HooksState::NotInstalled);
        assert_eq!(
            install_hooks(&target, agent).unwrap(),
            HookOutcome::Installed
        );
        assert_eq!(hooks_state(&target, agent), HooksState::Installed);
        assert!(
            std::fs::read_to_string(settings)
                .unwrap()
                .contains("agent-hook codebuddy")
        );
        assert_eq!(
            uninstall_hooks(&target, agent).unwrap(),
            HookOutcome::Removed
        );
        assert_eq!(hooks_state(&target, agent), HooksState::NotInstalled);
        for path in [settings, untouched] {
            let actual: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
            assert_eq!(actual, user_config, "{}", path.display());
        }
    }

    #[test]
    fn install_is_idempotent_and_preserves_user_hooks() {
        let dir = std::env::temp_dir().join(format!("hitty-hooks-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let settings = dir.join("settings.json");
        std::fs::write(
            &settings,
            serde_json::json!({
                "model": "opus",
                "hooks": {
                    "Stop": [{ "hooks": [{ "type": "command", "command": "afplay ding.aiff" }] }]
                }
            })
            .to_string(),
        )
        .unwrap();
        unsafe { std::env::set_var("CLAUDE_CONFIG_DIR", &dir) };

        let host = local_host();
        let t = HookTarget::local(&*host).expect("home resolves in tests");
        let remote_host = FakeRemote::shared();
        let remote = HookTarget::remote(&*remote_host, PathBuf::from("/home/me"));
        assert_eq!(
            HookAgent::Claude.target_path(&remote),
            PathBuf::from("/home/me/.claude/settings.json")
        );

        assert_eq!(hooks_state(&t, HookAgent::Claude), HooksState::NotInstalled);
        install_hooks(&t, HookAgent::Claude).expect("install succeeds");
        assert_eq!(hooks_state(&t, HookAgent::Claude), HooksState::Installed);

        install_hooks(&t, HookAgent::Claude).expect("re-install succeeds");
        let root: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&settings).unwrap()).unwrap();
        assert_eq!(root["model"], "opus");
        let stop = root["hooks"]["Stop"].as_array().unwrap();
        assert_eq!(
            stop.iter()
                .filter(|m| marker_command(m, "agent-hook claude").is_some())
                .count(),
            1,
            "exactly one hitty entry after two installs"
        );
        assert!(
            stop.iter()
                .any(|m| m.to_string().contains("afplay ding.aiff")),
            "the user's own Stop hook survives"
        );
        for (event, _) in CLAUDE_HOOK_EVENTS {
            assert!(
                root["hooks"][*event]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|m| marker_command(m, "agent-hook claude").is_some()),
                "{event} carries the hitty hook"
            );
        }

        let healthy = std::fs::read_to_string(&settings).unwrap();
        std::fs::write(
            &settings,
            healthy.replace("agent-hook claude stop", "agent-hook claude stop --stale"),
        )
        .unwrap();
        assert_eq!(hooks_state(&t, HookAgent::Claude), HooksState::Outdated);
        install_hooks(&t, HookAgent::Claude).expect("reinstall over an outdated entry succeeds");
        assert_eq!(hooks_state(&t, HookAgent::Claude), HooksState::Installed);

        uninstall_hooks(&t, HookAgent::Claude).expect("uninstall succeeds");
        assert_eq!(hooks_state(&t, HookAgent::Claude), HooksState::NotInstalled);
        let root: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&settings).unwrap()).unwrap();
        assert_eq!(root["model"], "opus");
        let stop = root["hooks"]["Stop"].as_array().unwrap();
        assert!(
            stop.iter()
                .any(|m| m.to_string().contains("afplay ding.aiff")),
            "the user's own Stop hook survives uninstall"
        );
        assert!(
            root["hooks"].get("SessionStart").is_none(),
            "an event list that held only the hitty hook is dropped"
        );
        uninstall_hooks(&t, HookAgent::Claude).expect("uninstall is idempotent");

        unsafe { std::env::remove_var("CLAUDE_CONFIG_DIR") };
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Kimi's hooks share `config.toml` with the user's providers and models,
    /// so the merge must leave everything that is not ours — including
    /// comments and formatting — byte-for-byte alone.
    #[test]
    fn kimi_install_preserves_the_user_s_config_toml() {
        let dir =
            std::env::temp_dir().join(format!("hitty-kimi-hooks-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let config = dir.join("config.toml");
        let user_half = concat!(
            "# my providers\n",
            "default_model = \"kimi-k2\"\n",
            "\n",
            "[[hooks]]\n",
            "event = \"Stop\"\n",
            "command = \"afplay ding.aiff\"\n",
        );
        std::fs::write(&config, user_half).unwrap();
        unsafe { std::env::set_var("KIMI_CODE_HOME", &dir) };

        let host = local_host();
        let t = HookTarget::local(&*host).expect("home resolves in tests");
        assert_eq!(HookAgent::Kimi.target_path(&t), config);

        assert_eq!(hooks_state(&t, HookAgent::Kimi), HooksState::NotInstalled);
        install_hooks(&t, HookAgent::Kimi).expect("install succeeds");
        assert_eq!(hooks_state(&t, HookAgent::Kimi), HooksState::Installed);
        install_hooks(&t, HookAgent::Kimi).expect("re-install succeeds");

        let written = std::fs::read_to_string(&config).unwrap();
        assert!(
            written.starts_with(user_half),
            "the user's half of config.toml — comment included — survives untouched"
        );
        let doc: toml_edit::DocumentMut = written.parse().expect("still valid TOML");
        let hooks = doc["hooks"].as_array_of_tables().unwrap();
        assert_eq!(
            hooks
                .iter()
                .filter(|e| toml_command_is_marked(e, "agent-hook kimi"))
                .count(),
            KIMI_HOOK_EVENTS.len(),
            "exactly one hitty entry per event after two installs"
        );
        for (event, _) in KIMI_HOOK_EVENTS {
            assert!(
                hooks.iter().any(|e| {
                    toml_command_is_marked(e, "agent-hook kimi")
                        && e.get("event").and_then(|v| v.as_str()) == Some(*event)
                }),
                "{event} carries the hitty hook"
            );
        }

        let healthy = std::fs::read_to_string(&config).unwrap();
        std::fs::write(
            &config,
            healthy.replace("agent-hook kimi stop", "agent-hook kimi stop --stale"),
        )
        .unwrap();
        assert_eq!(hooks_state(&t, HookAgent::Kimi), HooksState::Outdated);
        install_hooks(&t, HookAgent::Kimi).expect("reinstall over an outdated entry succeeds");
        assert_eq!(hooks_state(&t, HookAgent::Kimi), HooksState::Installed);

        uninstall_hooks(&t, HookAgent::Kimi).expect("uninstall succeeds");
        assert_eq!(hooks_state(&t, HookAgent::Kimi), HooksState::NotInstalled);
        let after = std::fs::read_to_string(&config).unwrap();
        assert!(
            after.contains("afplay ding.aiff"),
            "the user's own Stop hook survives uninstall"
        );
        assert!(!after.contains("agent-hook kimi"));
        uninstall_hooks(&t, HookAgent::Kimi).expect("uninstall is idempotent");

        std::fs::write(&config, "not = valid = toml").unwrap();
        assert!(
            install_hooks(&t, HookAgent::Kimi).is_err(),
            "a config.toml that does not parse is left alone"
        );
        assert_eq!(
            std::fs::read_to_string(&config).unwrap(),
            "not = valid = toml",
            "and is not rewritten on the way out"
        );
        assert!(
            uninstall_hooks(&t, HookAgent::Kimi).is_err(),
            "uninstall refuses the same file"
        );
        assert_eq!(
            std::fs::read_to_string(&config).unwrap(),
            "not = valid = toml"
        );

        unsafe { std::env::remove_var("KIMI_CODE_HOME") };
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A `config.toml` that parses but spells `hooks` as something other than
    /// an array of tables is a file we do not understand. Every one of these
    /// must come back as a refusal with the file untouched — the one thing
    /// that must never happen to the file holding the user's API keys is a
    /// silent rewrite.
    #[test]
    fn kimi_refuses_a_hooks_key_of_the_wrong_toml_type() {
        let host = FakeRemote::shared();
        let base = std::env::temp_dir().join(format!("hitty-kimi-shapes-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);

        for (name, text) in [
            ("a_string", "hooks = \"nope\"\n"),
            ("a_table", "[hooks]\nfoo = 1\n"),
            (
                "an_inline_array",
                "hooks = [{ event = \"Stop\", command = \"afplay a.aiff\" }]\n",
            ),
        ] {
            let home = base.join(name);
            let t = HookTarget::remote(&*host, home.clone());
            let config = HookAgent::Kimi.target_path(&t);
            std::fs::create_dir_all(config.parent().unwrap()).unwrap();
            std::fs::write(&config, text).unwrap();

            assert_eq!(
                hooks_state(&t, HookAgent::Kimi),
                HooksState::NotInstalled,
                "{name}: nothing of ours is in there"
            );
            assert!(
                install_hooks(&t, HookAgent::Kimi).is_err(),
                "{name}: install refuses"
            );
            assert_eq!(
                uninstall_hooks(&t, HookAgent::Kimi).unwrap(),
                HookOutcome::NoHittyHooks,
                "{name}: uninstall finds nothing of ours"
            );
            assert_eq!(
                std::fs::read_to_string(&config).unwrap(),
                text,
                "{name}: the file is byte-for-byte what it was"
            );
        }

        // `hooks = []` is the one shape that carries no configuration at all,
        // so it is promoted instead of refused.
        let home = base.join("an_empty_array");
        let t = HookTarget::remote(&*host, home.clone());
        let config = HookAgent::Kimi.target_path(&t);
        std::fs::create_dir_all(config.parent().unwrap()).unwrap();
        std::fs::write(&config, "model = \"k2\"\nhooks = []\n").unwrap();
        install_hooks(&t, HookAgent::Kimi).expect("an empty inline array is promoted, not refused");
        assert_eq!(hooks_state(&t, HookAgent::Kimi), HooksState::Installed);
        let written = std::fs::read_to_string(&config).unwrap();
        assert!(written.starts_with("model = \"k2\"\n"), "{written}");
        assert!(!written.contains("hooks = []"), "{written}");
        assert_eq!(
            uninstall_hooks(&t, HookAgent::Kimi).unwrap(),
            HookOutcome::Removed
        );
        assert!(
            !std::fs::read_to_string(&config).unwrap().contains("hooks"),
            "the key goes when the last entry in it does"
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    /// The rest of the TOML merge contract: a file that does not exist yet, a
    /// second install that changes nothing, entries a hand-edit has mangled,
    /// and an uninstall that has to thread its removals between the user's own
    /// entries and the tables that follow them.
    #[test]
    fn kimi_toml_merge_holds_up_across_the_awkward_shapes() {
        let host = FakeRemote::shared();
        let base = std::env::temp_dir().join(format!("hitty-kimi-merge-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let marker = "agent-hook kimi";

        // Nothing there at all: install creates the directory and the file.
        let t = HookTarget::remote(&*host, base.join("fresh"));
        let config = HookAgent::Kimi.target_path(&t);
        assert!(!config.exists());
        assert_eq!(hooks_state(&t, HookAgent::Kimi), HooksState::NotInstalled);
        assert_eq!(
            uninstall_hooks(&t, HookAgent::Kimi).unwrap(),
            HookOutcome::NothingInstalled,
            "there is no file to take anything out of"
        );
        install_hooks(&t, HookAgent::Kimi).expect("install writes a fresh config.toml");
        assert_eq!(hooks_state(&t, HookAgent::Kimi), HooksState::Installed);
        let once = std::fs::read_to_string(&config).unwrap();
        install_hooks(&t, HookAgent::Kimi).expect("re-install succeeds");
        assert_eq!(
            std::fs::read_to_string(&config).unwrap(),
            once,
            "a second install is byte-for-byte the first — no churn, no growth"
        );

        // A hand-edit that drops `event` leaves an entry that is ours and is
        // broken. That is Outdated, not NotInstalled: `refresh_hooks` only
        // ever revisits Outdated, so anything else hides the damage.
        let mangled = once.replacen("event = \"SessionStart\"\n", "", 1);
        assert_ne!(mangled, once);
        std::fs::write(&config, &mangled).unwrap();
        assert_eq!(hooks_state(&t, HookAgent::Kimi), HooksState::Outdated);
        install_hooks(&t, HookAgent::Kimi).expect("install repairs it");
        assert_eq!(hooks_state(&t, HookAgent::Kimi), HooksState::Installed);
        assert_eq!(std::fs::read_to_string(&config).unwrap(), once);

        // One marked entry too many is Outdated too, and install prunes it.
        // This one has no `event` at all, so counting only the entries that
        // still name one would find the full roster and call it Installed
        // while a broken ninth entry sat there.
        let mut extra = std::fs::read_to_string(&config).unwrap();
        extra.push_str("\n[[hooks]]\ncommand = \"hitty agent-hook kimi stop\"\n");
        std::fs::write(&config, &extra).unwrap();
        assert_eq!(hooks_state(&t, HookAgent::Kimi), HooksState::Outdated);
        install_hooks(&t, HookAgent::Kimi).expect("install prunes the stray");
        assert_eq!(hooks_state(&t, HookAgent::Kimi), HooksState::Installed);
        let doc: toml_edit::DocumentMut =
            std::fs::read_to_string(&config).unwrap().parse().unwrap();
        assert_eq!(
            doc["hooks"]
                .as_array_of_tables()
                .unwrap()
                .iter()
                .filter(|e| toml_command_is_marked(e, marker))
                .count(),
            KIMI_HOOK_EVENTS.len()
        );

        // The user's own entry comes first and another table follows ours:
        // uninstall has to take out the middle and leave both ends alone.
        let t = HookTarget::remote(&*host, base.join("sandwich"));
        let config = HookAgent::Kimi.target_path(&t);
        std::fs::create_dir_all(config.parent().unwrap()).unwrap();
        let user_half = concat!(
            "# mine\n",
            "[[hooks]]\n",
            "event = \"Stop\"\n",
            "command = \"afplay a.aiff\"  # ding\n",
            "\n",
            "[providers.moonshot]\n",
            "api_key = \"secret\"\n",
        );
        std::fs::write(&config, user_half).unwrap();
        install_hooks(&t, HookAgent::Kimi).expect("install");
        assert_eq!(hooks_state(&t, HookAgent::Kimi), HooksState::Installed);
        let merged = std::fs::read_to_string(&config).unwrap();
        assert!(
            merged.starts_with(
                "# mine\n[[hooks]]\nevent = \"Stop\"\ncommand = \"afplay a.aiff\"  # ding\n"
            ),
            "the user's entry and its trailing comment come through verbatim:\n{merged}"
        );
        assert!(merged.contains("[providers.moonshot]\napi_key = \"secret\"\n"));
        assert_eq!(
            uninstall_hooks(&t, HookAgent::Kimi).unwrap(),
            HookOutcome::Removed
        );
        assert_eq!(
            std::fs::read_to_string(&config).unwrap(),
            user_half,
            "uninstall puts the file back exactly as the user left it"
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    /// Kimi's `Stop` does not fire when the user interrupts a turn or when one
    /// dies on an error, so the pane would sit on "working" forever without
    /// the two events that do.
    #[test]
    fn kimi_reports_every_way_a_turn_ends() {
        for event in ["Stop", "Interrupt", "StopFailure"] {
            assert_eq!(
                KIMI_HOOK_EVENTS
                    .iter()
                    .find(|(hook_event, _)| *hook_event == event)
                    .map(|(_, hitty_event)| *hitty_event),
                Some("stop"),
                "{event} has to end the turn like Stop does"
            );
        }
        assert!(
            !KIMI_HOOK_EVENTS
                .iter()
                .any(|(hook_event, _)| *hook_event == "Notification"),
            "Notification fires for background-task chatter and would strand the pane on waiting"
        );
    }

    #[test]
    fn claude_reply_is_bound_to_its_transcript_prompt() {
        let dir = tempfile::tempdir().unwrap();
        let transcript = dir.path().join("session.jsonl");
        let prompt = "[hitty ask request=00000000-0000-4000-8000-000000000002] task";
        let lines = [
            serde_json::json!({"type":"user", "sessionId":"s-1", "message":{"content":prompt}}),
            serde_json::json!({"type":"user", "sessionId":"s-1", "message":{"content":[{"type":"tool_result", "content":"tool output"}]}}),
            serde_json::json!({"type":"assistant", "sessionId":"s-1", "message":{"content":[{"type":"text", "text":"complete answer"}]}}),
            serde_json::json!({"type":"user", "sessionId":"s-1", "message":{"content":"later human question"}}),
        ];
        std::fs::write(
            &transcript,
            lines
                .iter()
                .map(serde_json::Value::to_string)
                .collect::<Vec<_>>()
                .join("\n"),
        )
        .unwrap();
        let payload = serde_json::json!({"session_id":"s-1", "transcript_path":transcript, "last_assistant_message":"complete answer"});
        let body = build_hook_body("claude", "stop", &payload.to_string());
        let event = crate::core::cli_agent::parse_agent_event_body(body.as_bytes()).unwrap();
        assert_eq!(event.prompt.as_deref(), Some(prompt));
        assert_eq!(event.reply.as_deref(), Some("complete answer"));
    }

    #[test]
    fn claude_background_notifications_do_not_publish_blocked_state() {
        for kind in ["idle_prompt", "auth_success", "setup_complete"] {
            assert_eq!(
                effective_event(
                    "claude",
                    "notification",
                    &serde_json::json!({"notification_type":kind}).to_string()
                ),
                None
            );
        }
        assert_eq!(
            effective_event(
                "claude",
                "notification",
                r#"{"notification_type":"permission_prompt"}"#
            ),
            Some("permission-request")
        );
        assert_eq!(
            effective_event(
                "claude",
                "notification",
                r#"{"notification_type":"elicitation_dialog"}"#
            ),
            Some("question-asked")
        );
    }

    #[test]
    fn socket_and_terminal_reports_keep_codex_new_session_metadata() {
        let input = r#"{"session_id":"new-session","cwd":"C:/work/hitty","source":"clear","prompt":"first message"}"#;
        let body = build_hook_body("codex", "session-start", input);
        let event = crate::core::cli_agent::parse_agent_event_body(body.as_bytes()).unwrap();
        let sequence = hook_sequence(&body);
        let terminal =
            crate::core::cli_agent::parse_agent_event(&sequence[2..sequence.len() - 1]).unwrap();
        assert_eq!(event, terminal);
        assert_eq!(event.source.as_deref(), Some("clear"));
        assert_eq!(event.prompt.as_deref(), Some("first message"));
        assert_eq!(event.cwd.as_deref(), Some(Path::new("C:/work/hitty")));
    }
}
