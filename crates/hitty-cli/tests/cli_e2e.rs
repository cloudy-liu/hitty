use std::io::{BufRead as _, Read as _, Write as _};
use std::path::PathBuf;
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

use hitty_core::client::{ControlClient, PaneClient};
use hitty_core::daemon::control::ControlHello;
use hitty_core::daemon::protocol::{DaemonMsg, PROTOCOL_VERSION, ShellSpec, WinSize};

const DAEMON_ENV: &str = "HITTY_CLI_E2E_DAEMON";
const PASTE_AWARE_FIXTURE_ARG: &str = "--hitty-e2e-paste-aware-fixture";
const PASTE_AWARE_TEXT: &str = "hitty paste aware input";
const PASTE_BURST_WINDOW: Duration = Duration::from_millis(120);
const AGENT_FIXTURE_ARG: &str = "--hitty-e2e-agent-fixture";
/// Longer than the 8 KiB an OSC may carry: an answer of this size reaches the
/// caller only if it never travels through the terminal.
const AGENT_ANSWER_PADDING: usize = 9_000;
const READY_WITHIN: Duration = Duration::from_secs(30);
const SETTLE_WITHIN: Duration = Duration::from_secs(60);
const CLOSE_WITHIN: Duration = Duration::from_secs(5);

fn main() {
    if matches!(
        std::env::args().nth(1).as_deref(),
        Some("--version" | "connect")
    ) {
        if let Some(binary) = std::env::var_os("HITTY_CLI_E2E_HC") {
            let profile = std::env::var_os("HITTY_DATA_DIR").expect("isolated core profile");
            let session = format!(
                "hitty-c-e2e-{:x}",
                hitty_core::host::fnv1a64(profile.to_string_lossy().as_bytes())
            );
            let status = Command::new(binary)
                .args(std::env::args().skip(1))
                .env("HC_SESSION", session)
                .env_remove("HC_SOCKET")
                .env_remove("HC_TERMINAL_ID")
                .env("XDG_CONFIG_HOME", PathBuf::from(&profile).join("hc-config"))
                .env("XDG_STATE_HOME", PathBuf::from(&profile).join("hc-state"))
                .status()
                .expect("isolated hc shim");
            std::process::exit(status.code().unwrap_or(1));
        }
    }
    if std::env::args().nth(1).as_deref() == Some("agent-state-output") {
        let ok = std::env::args()
            .nth(2)
            .is_some_and(|p| hitty_core::core::agent_hooks::run_state_output(&p));
        std::process::exit(if ok { 0 } else { 1 });
    }
    if std::env::args().any(|arg| arg == PASTE_AWARE_FIXTURE_ARG) {
        run_paste_aware_fixture();
        return;
    }
    if std::env::args().any(|arg| arg == AGENT_FIXTURE_ARG) {
        run_agent_fixture();
        return;
    }
    if std::env::var(DAEMON_ENV).as_deref() == Ok("1") {
        if let Err(e) = hitty_core::daemon::server::run_daemon() {
            eprintln!("e2e daemon exited with error: {e}");
            std::process::exit(1);
        }
        return;
    }

    let tests: &[(&str, fn(&Daemon))] = &[
        ("ls_on_an_empty_server", ls_on_an_empty_server),
        (
            "new_builds_a_workspace_with_a_live_pane",
            new_builds_a_workspace_with_a_live_pane,
        ),
        (
            "tab_close_terminates_every_pane_in_the_tab",
            tab_close_terminates_every_pane_in_the_tab,
        ),
        (
            "every_pane_the_cli_files_names_its_workspace_as_owner",
            every_pane_the_cli_files_names_its_workspace_as_owner,
        ),
        (
            "run_streams_output_and_passes_the_exit_code",
            run_streams_output_and_passes_the_exit_code,
        ),
        (
            "run_keep_files_the_pane_so_ls_shows_it",
            run_keep_files_the_pane_so_ls_shows_it,
        ),
        ("send_then_capture_round_trip", send_then_capture_round_trip),
        (
            "send_enter_submits_in_a_paste_aware_raw_mode_tui",
            send_enter_submits_in_a_paste_aware_raw_mode_tui,
        ),
        (
            "ask_reaches_the_agent_on_the_right_and_returns_its_answer",
            ask_reaches_the_agent_on_the_right_and_returns_its_answer,
        ),
        (
            "prompt_reaches_the_agent_cleanly_and_settles_from_done",
            prompt_reaches_the_agent_cleanly_and_settles_from_done,
        ),
        (
            "hc_background_workers_list_show_park_and_end_with_ownership_isolation",
            hc_background_workers_list_show_park_and_end_with_ownership_isolation,
        ),
        (
            "screen_only_permission_cancels_a_queued_ask",
            screen_only_permission_cancels_a_queued_ask,
        ),
        (
            "screen_only_permission_preserves_completed_delivery",
            screen_only_permission_preserves_completed_delivery,
        ),
        (
            "status_reports_the_live_server",
            status_reports_the_live_server,
        ),
        (
            "config_dir_alone_resolves_both_endpoints",
            config_dir_alone_resolves_both_endpoints,
        ),
        (
            "events_stream_reports_a_workspace_creation",
            events_stream_reports_a_workspace_creation,
        ),
        (
            "a_reader_that_hung_up_ends_the_pipeline_quietly",
            a_reader_that_hung_up_ends_the_pipeline_quietly,
        ),
        (
            "capture_plain_returns_text_not_escapes",
            capture_plain_returns_text_not_escapes,
        ),
    ];

    let mut failed = 0;
    for (name, test) in tests {
        if std::env::var("HITTY_TEST_FILTER").is_ok_and(|filter| !name.contains(&filter)) {
            continue;
        }
        let daemon = Daemon::start();
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| test(&daemon)));
        drop(daemon);
        match outcome {
            Ok(()) => println!("test {name} ... ok"),
            Err(_) => {
                failed += 1;
                println!("test {name} ... FAILED");
            }
        }
    }
    if failed > 0 {
        eprintln!("{failed} e2e test(s) failed");
        std::process::exit(1);
    }
}

fn run_paste_aware_fixture() {
    let _raw = raw_mode::enable();
    println!("HITTY_PASTE_AWARE_READY");
    std::io::stdout().flush().expect("flush fixture readiness");

    let mut input = Vec::new();
    let mut last_text_at = None;
    let mut chunk = [0_u8; 256];
    loop {
        let read = std::io::stdin()
            .read(&mut chunk)
            .expect("read fixture input");
        assert_ne!(read, 0, "fixture input ended before Enter");
        let read_at = Instant::now();
        for &byte in &chunk[..read] {
            if byte == b'\r' {
                let submitted = input == PASTE_AWARE_TEXT.as_bytes()
                    && last_text_at.is_some_and(|at| {
                        read_at.saturating_duration_since(at) > PASTE_BURST_WINDOW
                    });
                if submitted {
                    println!("HITTY_PASTE_AWARE_SUBMITTED");
                } else {
                    println!("HITTY_PASTE_AWARE_NOT_SUBMITTED");
                }
                std::io::stdout().flush().expect("flush fixture verdict");
                return;
            }
            input.push(byte);
            last_text_at = Some(read_at);
        }
    }
}

/// A stand-in for a coding agent, as far as hitty can tell one from outside:
/// a raw-mode program that takes a pasted prompt and an Enter, and reports its
/// turns through the same socket message the real hook command sends.
///
/// Each prompt is answered with its own last line, so the test can tell that
/// what came back is the answer to what it asked.
fn run_agent_fixture() {
    let _raw = raw_mode::enable();
    let pane: u64 = std::env::var("HITTY_PANE")
        .expect("the fixture runs in a hitty pane")
        .parse()
        .expect("HITTY_PANE is a pane id");
    // A core terminal starts before Hitty has attached and registered its pane.
    // This small executable can reach its first hook inside that gap, especially
    // on Unix. Keep it alive until the public pane registry can receive the hook.
    let client = PaneClient::local();
    let deadline = Instant::now() + READY_WITHIN;
    loop {
        if client
            .list()
            .expect("read the fixture's pane registry")
            .iter()
            .any(|registered| registered.pane_id == pane)
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the fixture's pane was not registered within {READY_WITHIN:?}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let report = |event: serde_json::Value| {
        client
            .report_agent_event(pane, std::process::id(), &event.to_string())
            .expect("report an agent event to the pane's server");
    };
    report(serde_json::json!({
        "v": 1, "agent": "claude", "event": "session-start", "session_id": "e2e-session",
    }));
    println!("\x1b[?2004hHITTY_AGENT_READY");
    std::io::stdout().flush().expect("flush fixture readiness");

    let screen_block = std::env::args().any(|arg| arg == "--screen-block");
    let profile = PathBuf::from(std::env::var_os("HITTY_DATA_DIR").unwrap());
    if screen_block {
        let profile = profile.clone();
        std::thread::spawn(move || {
            while !profile.join("show-permission").exists() {
                std::thread::sleep(Duration::from_millis(10));
            }
            // Neither a permission hook nor a native status report accompanies
            // this screen: the CLI safeguard must stop the queued delivery.
            print!(
                "\x1b[2J\x1b[HDo you want to proceed?\r\n1. Yes\r\n2. No\r\nEnter to confirm\r\nEsc to cancel\r\n"
            );
            std::io::stdout().flush().unwrap();
        });
    }
    let mut input = Vec::new();
    let mut chunk = [0_u8; 1024];
    loop {
        let read = std::io::stdin()
            .read(&mut chunk)
            .expect("read fixture input");
        if read == 0 {
            return;
        }
        input.extend_from_slice(&chunk[..read]);
        if screen_block {
            std::fs::write(profile.join("fixture-input"), &input).unwrap();
            continue;
        }
        if input
            .windows(b"HITTY_REPLACE_SESSION".len())
            .any(|s| s == b"HITTY_REPLACE_SESSION")
        {
            report(serde_json::json!({
                "v": 1, "agent": "claude", "event": "session-start", "session_id": "e2e-replacement",
            }));
            input.clear();
            continue;
        }
        // Submitted means what it means to an agent's editor: a complete paste
        // and then an Enter of its own. A newline inside the paste is text.
        const PASTE_END: &[u8] = b"\x1b[201~";
        let Some(end) = input
            .windows(PASTE_END.len())
            .position(|window| window == PASTE_END)
        else {
            continue;
        };
        if !input[end + PASTE_END.len()..].contains(&b'\r') {
            continue;
        }
        let pasted = String::from_utf8_lossy(&input[..end]).into_owned();
        input.clear();
        let prompt = pasted.trim_start_matches("\x1b[200~");
        let question = prompt.lines().last().unwrap_or_default();
        let from_a_peer = prompt.starts_with("[hitty ask — from pane %");

        report(serde_json::json!({
            "v": 1, "agent": "claude", "event": "prompt-submit", "session_id": "e2e-session",
            "prompt": prompt,
        }));
        if question == "SLOW_QUESTION" {
            std::thread::sleep(Duration::from_secs(1));
        }
        if matches!(question, "CORE_ERROR" | "CORE_CLEAR") {
            let state = if question == "CORE_ERROR" {
                "error"
            } else {
                "clear"
            };
            print!("\x1b]7501;state={state}\x1b\\");
            std::io::stdout().flush().expect("flush core state");
            std::thread::sleep(Duration::from_secs(2));
        }
        if question == "PERMISSION" {
            report(
                serde_json::json!({"agent":"claude", "event":"permission-request", "session_id":"e2e-session", "message":"human approval required"}),
            );
            std::thread::sleep(Duration::from_secs(2));
            report(
                serde_json::json!({"agent":"claude", "event":"tool-complete", "session_id":"e2e-session"}),
            );
        }
        if question == "HUMAN_INTERVENTION" {
            report(
                serde_json::json!({"agent":"claude", "event":"prompt-submit", "session_id":"e2e-session", "prompt":"intervening human question"}),
            );
            report(
                serde_json::json!({"agent":"claude", "event":"stop", "session_id":"e2e-session", "prompt":"intervening human question", "reply":"HUMAN_ONLY_ANSWER"}),
            );
            continue;
        }
        if question == "STALE_STOP" {
            report(
                serde_json::json!({"agent":"claude", "event":"stop", "session_id":"e2e-session", "prompt":"[hitty ask request=00000000-0000-4000-8000-000000000001]", "reply":"STALE_ANSWER"}),
            );
        }
        if question == "STALE_HUMAN_STOP" {
            // A hook adapter can report the human turn's completion twice,
            // with the duplicate arriving after this peer request began.
            report(
                serde_json::json!({"agent":"claude", "event":"stop", "session_id":"e2e-session", "prompt":"intervening human question", "reply":"HUMAN_ONLY_ANSWER"}),
            );
            std::thread::sleep(Duration::from_secs(2));
        }
        // Repaint, as a TUI does: what is on screen is not the answer.
        if prompt.starts_with("PLAIN_PROMPT_") {
            println!("GOT_PROMPT:{prompt}");
        }
        println!("thinking about it…");
        std::io::stdout().flush().expect("flush fixture output");
        let mut stop = serde_json::json!({
            "v": 1, "agent": "claude", "event": "stop", "session_id": "e2e-session",
            "prompt": prompt,
            "reply": format!(
                "ANSWER[{question}] peer={from_a_peer} lines={} {}",
                prompt.lines().count(),
                "x".repeat(AGENT_ANSWER_PADDING),
            ),
        });
        if question == "NO_REPLY" {
            stop.as_object_mut().unwrap().remove("reply");
        }
        if question == "OVERSIZED_REPLY" {
            stop["reply"] = "x".repeat(1_048_577).into();
        }
        report(stop.clone());
        if prompt == "PLAIN_PROMPT_FIRST" {
            print!("\x1b]7501;state=done\x1b\\");
            std::io::stdout().flush().expect("flush done state");
        }
        if question == "DUPLICATE_STOP" {
            stop["reply"] = "DUPLICATE_ANSWER".into();
            report(stop);
        }
    }
}

#[cfg(unix)]
mod raw_mode {
    pub struct Guard(libc::termios);

    pub fn enable() -> Guard {
        let mut original = unsafe { std::mem::zeroed() };
        assert_eq!(
            unsafe { libc::tcgetattr(libc::STDIN_FILENO, &mut original) },
            0,
            "read fixture terminal mode"
        );
        let mut raw = original;
        unsafe { libc::cfmakeraw(&mut raw) };
        assert_eq!(
            unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &raw) },
            0,
            "enable fixture raw mode"
        );
        Guard(original)
    }

    impl Drop for Guard {
        fn drop(&mut self) {
            unsafe {
                libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &self.0);
            }
        }
    }
}

#[cfg(windows)]
mod raw_mode {
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::System::Console::{
        ENABLE_ECHO_INPUT, ENABLE_LINE_INPUT, ENABLE_PROCESSED_INPUT,
        ENABLE_VIRTUAL_TERMINAL_INPUT, GetConsoleMode, GetStdHandle, STD_INPUT_HANDLE,
        SetConsoleMode,
    };

    pub struct Guard {
        input: HANDLE,
        mode: u32,
    }

    pub fn enable() -> Guard {
        let input = unsafe { GetStdHandle(STD_INPUT_HANDLE) };
        let mut mode = 0;
        assert_ne!(
            unsafe { GetConsoleMode(input, &mut mode) },
            0,
            "read fixture terminal mode"
        );
        let raw = (mode & !(ENABLE_ECHO_INPUT | ENABLE_LINE_INPUT | ENABLE_PROCESSED_INPUT))
            | ENABLE_VIRTUAL_TERMINAL_INPUT;
        assert_ne!(
            unsafe { SetConsoleMode(input, raw) },
            0,
            "enable fixture raw mode"
        );
        Guard { input, mode }
    }

    impl Drop for Guard {
        fn drop(&mut self) {
            unsafe {
                SetConsoleMode(self.input, self.mode);
            }
        }
    }
}

struct Daemon {
    child: Child,
    dir: tempfile::TempDir,
    #[cfg(windows)]
    _job: job::Job,
}

impl Daemon {
    fn start() -> Daemon {
        let dir = tempfile::TempDir::new().expect("a temp dir for the isolated server");
        let own = std::env::current_exe().expect("own test binary path");
        let mut command = Command::new(&own);
        if std::env::var_os("HITTY_CLI_E2E_HC").is_some() {
            let config = dir.path().join("hc-config/herdr-core");
            std::fs::create_dir_all(&config).unwrap();
            std::fs::write(
                config.join("config.toml"),
                "notes = false\ndraft_wait = 10\n",
            )
            .unwrap();
            std::fs::write(
                dir.path().join("config.json"),
                r#"{"pane_engine":"herdr-core"}"#,
            )
            .unwrap();
            command.env("HITTY_HC_BIN", &own);
        }
        let child = command
            .env(DAEMON_ENV, "1")
            .env("HITTY_CONFIG_DIR", dir.path())
            .env("HITTY_DATA_DIR", dir.path())
            .env_remove("HITTY_PANE_ENGINE")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("start the in-test hitty server");
        #[cfg(windows)]
        let _job = job::Job::kill_on_close(&child);
        let daemon = Daemon {
            child,
            dir,
            #[cfg(windows)]
            _job,
        };
        daemon.await_ready();
        daemon
    }

    fn control_endpoint(&self) -> PathBuf {
        let file = if cfg!(windows) {
            "control.port"
        } else {
            "control.sock"
        };
        self.dir.path().join(file)
    }

    fn pane_endpoint(&self) -> PathBuf {
        let file = if cfg!(windows) {
            "daemon.port"
        } else {
            "daemon.sock"
        };
        self.dir.path().join(file)
    }

    fn await_ready(&self) {
        let hello = ControlHello::host_rpc("e2e-probe", "e2e-probe");
        let deadline = Instant::now() + READY_WITHIN;
        loop {
            let control_up = ControlClient::connect_at(&self.control_endpoint(), &hello).is_ok();
            let panes_up = PaneClient::at(self.pane_endpoint()).version().is_ok();
            if control_up && panes_up {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "the isolated server did not open its endpoints within {READY_WITHIN:?}"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn cli(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_hitty"));
        cmd.args(args)
            .env("HITTY_CONFIG_DIR", self.dir.path())
            .env("HITTY_DATA_DIR", self.dir.path())
            .env_remove("HITTY_PANE")
            .env_remove("HITTY_WS")
            .env_remove("HITTY_SOCKET");
        cmd
    }

    fn run(&self, args: &[&str]) -> Output {
        self.cli(args)
            .output()
            .unwrap_or_else(|e| panic!("could not run hitty {args:?}: {e}"))
    }

    fn run_ok(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert!(
            out.status.success(),
            "hitty {args:?} failed ({}): {}{}",
            out.status,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr),
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    fn run_json(&self, args: &[&str]) -> serde_json::Value {
        let mut with_json: Vec<&str> = args.to_vec();
        with_json.push("--json");
        let out = self.run_ok(&with_json);
        serde_json::from_str(&out)
            .unwrap_or_else(|e| panic!("hitty {args:?} --json printed no JSON ({e}): {out}"))
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        if std::env::var_os("HITTY_CLI_E2E_HC").is_some() {
            // Shut down only this fixture's core session, never the shared one.
            if let Ok(panes) = PaneClient::at(self.pane_endpoint()).list() {
                for pane in panes {
                    let _ = PaneClient::at(self.pane_endpoint()).kill(pane.pane_id);
                }
            }
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(windows)]
mod job {
    use std::os::windows::io::AsRawHandle as _;
    use std::process::Child;

    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject,
    };

    pub struct Job(HANDLE);

    impl Job {
        pub fn kill_on_close(child: &Child) -> Job {
            unsafe {
                let handle = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                assert!(!handle.is_null(), "CreateJobObjectW failed");
                let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                assert_ne!(
                    SetInformationJobObject(
                        handle,
                        JobObjectExtendedLimitInformation,
                        (&raw const info).cast(),
                        size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                    ),
                    0,
                    "SetInformationJobObject failed"
                );
                assert_ne!(
                    AssignProcessToJobObject(handle, child.as_raw_handle()),
                    0,
                    "AssignProcessToJobObject failed"
                );
                Job(handle)
            }
        }
    }

    impl Drop for Job {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

fn workdir() -> String {
    std::env::temp_dir().display().to_string()
}

fn one_shot(command: &str) -> Vec<String> {
    if cfg!(windows) {
        vec!["cmd.exe".into(), "/d".into(), "/c".into(), command.into()]
    } else {
        vec!["/bin/sh".into(), "-c".into(), command.into()]
    }
}

fn ls_on_an_empty_server(daemon: &Daemon) {
    let out = daemon.run_ok(&["ls"]);
    assert!(out.contains("no workspaces"), "{out}");
}

fn new_builds_a_workspace_with_a_live_pane(daemon: &Daemon) {
    let created = daemon.run_json(&["new", &workdir()]);
    let ws_id = created["id"].as_str().expect("new prints the workspace id");
    let pane = created["pane"].as_u64().expect("new prints the pane id");
    assert!(pane >= 1, "the daemon names panes from 1, got {pane}");

    let listed = daemon.run_json(&["ls"]);
    let workspaces = listed["workspaces"]
        .as_array()
        .expect("ls --json lists workspaces");
    assert_eq!(workspaces.len(), 1, "{listed}");
    assert_eq!(workspaces[0]["id"].as_str(), Some(ws_id), "{listed}");
    assert_eq!(workspaces[0]["panes"].as_u64(), Some(1), "{listed}");

    let panes = daemon.run_ok(&["pane", "ls"]);
    assert!(panes.contains(&format!("%{pane}")), "{panes}");
}

fn tab_close_terminates_every_pane_in_the_tab(daemon: &Daemon) {
    let created = daemon.run_json(&["new", &workdir()]);
    let ws_id = created["id"].as_str().expect("new prints the workspace id");
    let tab = daemon.run_json(&["tab", "new", ws_id, "--cwd", &workdir()]);
    let tab_id = tab["tab"].as_str().expect("tab new prints the tab id");
    let first = tab["pane"].as_u64().expect("tab new prints the pane id");
    let first_addr = format!("%{first}");
    let split = daemon.run_json(&["split", &first_addr, "--horizontal"]);
    let second = split["pane"]
        .as_u64()
        .expect("split prints the new pane id");

    let tab_addr = format!("@{tab_id}");
    daemon.run_ok(&["tab", "close", &tab_addr]);

    let deadline = Instant::now() + CLOSE_WITHIN;
    loop {
        let listed = daemon.run_json(&["pane", "ls", "--all"]);
        let running = listed["panes"]
            .as_array()
            .expect("pane ls --all prints the daemon registry");
        let closed_are_gone = running
            .iter()
            .all(|pane| !matches!(pane["pane"].as_u64(), Some(id) if id == first || id == second));
        if closed_are_gone {
            assert_eq!(listed["orphans"].as_u64(), Some(0), "{listed}");
            return;
        }
        assert!(
            Instant::now() < deadline,
            "tab close left one of panes %{first} and %{second} live: {listed}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// A pane's owner is the workspace allowed to attach to it, and the GUI
/// respawns over anything else — so every way the CLI makes a pane has to
/// stamp that id, not a name of its own. It used to write a literal
/// "hitty-cli", which left a CLI-built workspace rebuilt from scratch the
/// first time a window opened on it: fresh shells, the live ones orphaned.
fn every_pane_the_cli_files_names_its_workspace_as_owner(daemon: &Daemon) {
    let created = daemon.run_json(&["new", &workdir()]);
    let ws_id = created["id"]
        .as_str()
        .expect("new prints the workspace id")
        .to_string();

    let tab = daemon.run_json(&["tab", "new", &ws_id, "--cwd", &workdir()]);
    let tabbed = tab["pane"].as_u64().expect("tab new prints the pane id");
    daemon.run_json(&["split", &format!("%{tabbed}"), "--horizontal"]);

    let listed = daemon.run_json(&["pane", "ls", "--all"]);
    let panes = listed["panes"]
        .as_array()
        .expect("pane ls --all prints the daemon registry");
    let ours: Vec<&serde_json::Value> = panes
        .iter()
        .filter(|p| p["workspace"].as_str() == Some(ws_id.as_str()))
        .collect();
    // `run --keep` files a pane the same way, but its command has to exit for
    // the CLI to return, and the registry drops the pane with it — so the
    // three that outlive their command are what can be read back here.
    assert_eq!(
        ours.len(),
        3,
        "new, tab new and split each filed one pane: {listed}"
    );
    for pane in ours {
        assert_eq!(
            pane["owner"].as_str(),
            Some(ws_id.as_str()),
            "a pane its workspace holds must name that workspace as owner: {pane}"
        );
    }
}

fn run_streams_output_and_passes_the_exit_code(daemon: &Daemon) {
    let echo = one_shot("echo hitty_e2e_run_marker");
    let mut args: Vec<&str> = vec!["run", "--"];
    args.extend(echo.iter().map(String::as_str));
    let out = daemon.run(&args);
    assert!(
        out.status.success(),
        "run failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("hitty_e2e_run_marker"), "{stdout}");

    let exit = one_shot("exit 7");
    let mut args: Vec<&str> = vec!["run", "--"];
    args.extend(exit.iter().map(String::as_str));
    let out = daemon.run(&args);
    assert_eq!(
        out.status.code(),
        Some(7),
        "the child's exit code must pass through: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn run_keep_files_the_pane_so_ls_shows_it(daemon: &Daemon) {
    let ws = daemon.run_json(&["ws", "new", "runws"]);
    let ws_id = ws["id"].as_str().expect("ws new prints the id").to_string();

    let mut args: Vec<String> = vec![
        "run".into(),
        "--keep".into(),
        "--ws".into(),
        ws_id.clone(),
        "--".into(),
    ];
    args.extend(one_shot("echo hitty_e2e_keep_marker"));
    let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let out = daemon.run(&arg_refs);
    assert!(
        out.status.success(),
        "run --keep failed ({}): {}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );

    let listed = daemon.run_json(&["ls"]);
    let workspaces = listed["workspaces"]
        .as_array()
        .expect("ls --json lists workspaces");
    let ours = workspaces
        .iter()
        .find(|w| w["id"].as_str() == Some(ws_id.as_str()))
        .unwrap_or_else(|| panic!("the target workspace is missing from ls: {listed}"));
    assert_eq!(
        ours["panes"].as_u64(),
        Some(1),
        "the kept pane must be filed where every listing sees it: {listed}"
    );

    let panes = daemon.run_json(&["pane", "ls", &ws_id]);
    let filed = panes["panes"]
        .as_array()
        .expect("pane ls --json lists panes");
    assert_eq!(filed.len(), 1, "{panes}");
    assert!(filed[0]["pane"].as_u64().is_some_and(|p| p >= 1), "{panes}");
}

fn config_dir_alone_resolves_both_endpoints(daemon: &Daemon) {
    let out = Command::new(env!("CARGO_BIN_EXE_hitty"))
        .args(["status", "--json"])
        .env_remove("HITTY_DATA_DIR")
        .env_remove("HITTY_CONTROL_SOCK")
        .env_remove("HITTY_PANE")
        .env_remove("HITTY_WS")
        .env_remove("HITTY_SOCKET")
        .env("HITTY_CONFIG_DIR", daemon.dir.path())
        .output()
        .expect("run hitty status with only HITTY_CONFIG_DIR");
    assert!(
        out.status.success(),
        "status over HITTY_CONFIG_DIR failed ({}): {}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    let status: serde_json::Value = serde_json::from_str(&String::from_utf8_lossy(&out.stdout))
        .expect("status --json prints one JSON object");
    assert_eq!(
        status["pid"].as_u64(),
        Some(u64::from(daemon.child.id())),
        "the answer must come from the daemon HITTY_CONFIG_DIR names: {status}"
    );

    // The control endpoint alone proves nothing: the bug this pins had `status`
    // working while every pane verb reached the wrong socket, because the two
    // endpoints were derived by different rules. Exercise a pane verb over the
    // same lone variable.
    let out = Command::new(env!("CARGO_BIN_EXE_hitty"))
        .args(["run", "--json", "--"])
        .args(one_shot("exit 9"))
        .env_remove("HITTY_DATA_DIR")
        .env_remove("HITTY_CONTROL_SOCK")
        .env_remove("HITTY_PANE")
        .env_remove("HITTY_WS")
        .env_remove("HITTY_SOCKET")
        .env("HITTY_CONFIG_DIR", daemon.dir.path())
        .output()
        .expect("run hitty run with only HITTY_CONFIG_DIR");
    assert_eq!(
        out.status.code(),
        Some(9),
        "a pane verb must reach the same server the control verb did: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn send_then_capture_round_trip(daemon: &Daemon) {
    let created = daemon.run_json(&["new", &workdir()]);
    let pane = created["pane"].as_u64().expect("new prints the pane id");
    let address = format!("%{pane}");

    daemon.run_ok(&["send", &address, "echo hitty_e2e_capture_marker", "--enter"]);

    let deadline = Instant::now() + SETTLE_WITHIN;
    loop {
        let seen = daemon.run_ok(&["capture", &address, "--scrollback"]);
        if seen.contains("hitty_e2e_capture_marker") {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "the sent text never showed up in the capture; last capture:\n{seen}"
        );
        std::thread::sleep(Duration::from_millis(200));
    }
}

fn send_enter_submits_in_a_paste_aware_raw_mode_tui(daemon: &Daemon) {
    let fixture = std::env::current_exe().expect("locate the paste-aware fixture");
    let shell = ShellSpec {
        program: fixture.display().to_string(),
        args: vec![PASTE_AWARE_FIXTURE_ARG.into()],
        args_are_hitty_defaults: false,
    };
    let mut pane = PaneClient::at(daemon.pane_endpoint())
        .spawn(
            None,
            WinSize {
                cols: 80,
                rows: 24,
                cell_w: 8,
                cell_h: 16,
            },
            Some(shell),
            Some("paste-aware-e2e".into()),
            None,
        )
        .expect("spawn the paste-aware raw-mode fixture");
    pane.set_recv_timeout(Some(SETTLE_WITHIN))
        .expect("bound fixture output reads");
    collect_pane_output_until(&mut pane, b"HITTY_PASTE_AWARE_READY");

    let address = format!("%{}", pane.pane_id());
    daemon.run_ok(&["send", &address, PASTE_AWARE_TEXT, "--enter"]);

    collect_pane_output_until(&mut pane, b"HITTY_PASTE_AWARE_SUBMITTED");
}

fn screen_only_permission_cancels_a_queued_ask(daemon: &Daemon) {
    screen_only_permission(daemon, true);
}

fn screen_only_permission_preserves_completed_delivery(daemon: &Daemon) {
    screen_only_permission(daemon, false);
}

fn screen_only_permission(daemon: &Daemon, hold_draft: bool) {
    if std::env::var_os("HITTY_CLI_E2E_HC").is_none() {
        eprintln!("queued draft regression requires HITTY_CLI_E2E_HC");
        return;
    }
    use hitty_core::core::machine::{Axis, PaneSeed};
    use hitty_core::daemon::control::ControlRequest;

    let created = daemon.run_json(&["new", &workdir()]);
    let workspace = created["id"].as_str().unwrap();
    let caller = created["pane"].as_u64().unwrap();
    let fixture = std::env::current_exe().unwrap();
    #[cfg(unix)]
    let fixture = {
        let named = daemon.dir.path().join("claude");
        std::os::unix::fs::symlink(&fixture, &named).unwrap();
        named
    };
    let mut pane = PaneClient::at(daemon.pane_endpoint())
        .spawn(
            None,
            WinSize {
                cols: 80,
                rows: 24,
                cell_w: 8,
                cell_h: 16,
            },
            Some(ShellSpec {
                program: fixture.display().to_string(),
                args: vec![AGENT_FIXTURE_ARG.into(), "--screen-block".into()],
                args_are_hitty_defaults: false,
            }),
            Some(workspace.into()),
            Some(workspace.into()),
        )
        .unwrap();
    pane.set_recv_timeout(Some(SETTLE_WITHIN)).unwrap();
    collect_pane_output_until(&mut pane, b"HITTY_AGENT_READY");
    let id = pane.pane_id();
    let actual = PaneClient::at(daemon.pane_endpoint()).list().unwrap();
    assert_eq!(
        actual
            .iter()
            .find(|p| p.pane_id == id)
            .unwrap()
            .runtime
            .engine,
        "herdr-core"
    );
    ControlClient::connect_at(
        &daemon.control_endpoint(),
        &ControlHello::host_rpc("e2e", "e2e"),
    )
    .unwrap()
    .request(ControlRequest::PaneSplit {
        workspace: workspace.parse().unwrap(),
        pane: caller,
        axis: Axis::Horizontal,
        ratio: 0.5,
        new: PaneSeed {
            pane: id,
            cwd: None,
            ssh_spec: None,
            agent: None,
            shell: None,
        },
        first: false,
    })
    .unwrap();
    let address = format!("%{id}");
    if hold_draft {
        daemon.run_ok(&["send", &address, "unfinished human draft"]);
    }
    let drafted = Instant::now();
    let queued = daemon.run_json(&["ask", &address, "MUST_NOT_REACH_PERMISSION", "--no-wait"]);
    assert_eq!(queued["delivery"], "pending", "{queued}");
    let request = queued["request_id"].as_str().unwrap();
    let wait = || {
        daemon.run(&[
            "wait",
            &address,
            "--request",
            request,
            "--timeout",
            "0",
            "--json",
        ])
    };
    if !hold_draft {
        // hc waits five seconds for Working after typing. This silent fixture
        // deliberately never emits it, so allow the normal send to finish.
        let deadline = Instant::now() + SETTLE_WITHIN;
        loop {
            let output = wait();
            let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
            if result["delivery"] == "delivered" {
                break;
            }
            assert!(Instant::now() < deadline, "send never finished: {result}");
            std::thread::sleep(Duration::from_millis(25));
        }
        let received = loop {
            let received =
                std::fs::read(daemon.dir.path().join("fixture-input")).unwrap_or_default();
            if received.ends_with(b"\r") {
                break received;
            }
            assert!(Instant::now() < deadline, "fixture did not receive Enter");
            std::thread::sleep(Duration::from_millis(10));
        };
        assert!(String::from_utf8_lossy(&received).contains("MUST_NOT_REACH_PERMISSION"));
    }
    std::fs::write(daemon.dir.path().join("show-permission"), "show").unwrap();
    collect_pane_output_until(&mut pane, b"Esc to cancel");
    let observed = wait();
    let observed_json: serde_json::Value = serde_json::from_slice(&observed.stdout).unwrap();
    assert_eq!(observed.status.code(), Some(3), "{observed_json}");
    assert_eq!(observed_json["status"], "waiting");
    assert_eq!(
        observed_json["delivery"],
        if hold_draft { "pending" } else { "delivered" }
    );
    let states = daemon.run_json(&["agents"]);
    assert_eq!(states["agents"][0]["state"]["status"], "idle", "{states}");

    if !hold_draft {
        let settled = wait();
        let result: serde_json::Value = serde_json::from_slice(&settled.stdout).unwrap();
        assert_eq!(settled.status.code(), Some(3), "{result}");
        assert_eq!(
            result["delivery"], "delivered",
            "a late observation cannot claim safe cancellation"
        );
        return;
    }
    // Outlast the real core's ten-second draft guard without any more input.
    // The old bug pasted the queued ask and Enter into this unchanged screen.
    std::thread::sleep(Duration::from_secs(12).saturating_sub(drafted.elapsed()));
    let received = std::fs::read(daemon.dir.path().join("fixture-input")).unwrap();
    assert_eq!(
        received, b"unfinished human draft",
        "queued ask reached a permission screen"
    );
    let settled = wait();
    let settled_json: serde_json::Value = serde_json::from_slice(&settled.stdout).unwrap();
    assert_eq!(settled.status.code(), Some(1), "{settled_json}");
    assert_eq!(settled_json["status"], "rejected");
    assert_eq!(settled_json["delivery"], "cancelled");
    assert_eq!(settled_json["prompt_accepted"], false);
}

/// The whole path a user's "ask the Claude on the right" takes: a direction
/// resolved against the real layout, a multi-line message pasted into a raw-mode
/// program and submitted, the turn awaited, and the agent's own answer — longer
/// than a terminal could have carried — handed back.
fn ask_reaches_the_agent_on_the_right_and_returns_its_answer(daemon: &Daemon) {
    use hitty_core::core::machine::{Axis, PaneSeed};
    use hitty_core::daemon::control::ControlRequest;

    let created = daemon.run_json(&["new", &workdir()]);
    let workspace = created["id"].as_str().expect("new prints the workspace");
    let caller = created["pane"].as_u64().expect("new prints the pane id");

    let fixture = std::env::current_exe().expect("locate the agent fixture");
    // On unix the server also asks the pty which process is in front, on every
    // read, and a pane whose foreground command is not an agent's has its
    // agent cleared — a hook report alone does not outlast that. So the
    // stand-in goes by an agent's name there, as the real one does.
    #[cfg(unix)]
    let fixture = {
        let named = daemon.dir.path().join("claude");
        std::os::unix::fs::symlink(&fixture, &named).expect("name the fixture after an agent");
        named
    };
    let shell = ShellSpec {
        program: fixture.display().to_string(),
        args: vec![AGENT_FIXTURE_ARG.into()],
        args_are_hitty_defaults: false,
    };
    let mut pane = PaneClient::at(daemon.pane_endpoint())
        .spawn(
            None,
            WinSize {
                cols: 80,
                rows: 24,
                cell_w: 8,
                cell_h: 16,
            },
            Some(shell),
            Some(workspace.to_string()),
            Some(workspace.to_string()),
        )
        .expect("spawn the agent fixture");
    pane.set_recv_timeout(Some(SETTLE_WITHIN))
        .expect("bound fixture output reads");
    collect_pane_output_until(&mut pane, b"HITTY_AGENT_READY");
    let agent = pane.pane_id();
    if std::env::var_os("HITTY_CLI_E2E_HC").is_some() {
        let actual = PaneClient::at(daemon.pane_endpoint()).list().unwrap();
        let actual = actual.iter().find(|p| p.pane_id == agent).unwrap();
        assert_eq!(
            actual.runtime.engine, "herdr-core",
            "native fallback cannot pass hc acceptance"
        );
        assert!(actual.runtime.terminal.is_some());
    }

    // File it to the right of the caller, the way `hitty split --h` would.
    let hello = ControlHello::host_rpc("e2e-layout", "e2e-layout");
    ControlClient::connect_at(&daemon.control_endpoint(), &hello)
        .expect("reach the control endpoint")
        .request(ControlRequest::PaneSplit {
            workspace: workspace.parse().expect("a workspace id"),
            pane: caller,
            axis: Axis::Horizontal,
            ratio: 0.5,
            new: PaneSeed {
                pane: agent,
                cwd: None,
                ssh_spec: None,
                agent: None,
                shell: None,
            },
            first: false,
        })
        .expect("file the agent pane beside the caller");

    let from_caller = |args: &[&str]| -> Output {
        daemon
            .cli(args)
            .env("HITTY_PANE", caller.to_string())
            .env("HITTY_WS", workspace)
            .output()
            .unwrap_or_else(|e| panic!("could not run hitty {args:?}: {e}"))
    };
    let json_of = |args: &[&str]| -> serde_json::Value {
        let out = from_caller(args);
        assert!(
            out.status.success(),
            "hitty {args:?} failed ({}): {}{}",
            out.status,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr),
        );
        serde_json::from_slice(&out.stdout)
            .unwrap_or_else(|e| panic!("hitty {args:?} printed no JSON: {e}"))
    };

    let peers = json_of(&["peers", "--json"]);
    assert_eq!(peers["pane"].as_u64(), Some(caller), "{peers}");
    let peer = &peers["peers"][0];
    assert_eq!(peer["pane"].as_u64(), Some(agent), "{peers}");
    assert_eq!(peer["direction"], "right", "{peers}");
    assert_eq!(peer["agent"], "claude", "{peers}");
    assert_eq!(peer["status"], "idle", "{peers}");

    let answer = json_of(&[
        "ask",
        "right",
        "Look at the diff.\nFIRST_QUESTION",
        "--timeout",
        "60",
        "--interval",
        "50",
        "--json",
    ]);
    assert_eq!(answer["pane"].as_u64(), Some(agent), "{answer}");
    assert_eq!(answer["answered"], true, "{answer}");
    assert_eq!(
        answer["delivery"], "delivered",
        "the request retains its delivery outcome"
    );
    assert_eq!(answer["reply_source"], "agent", "{answer}");
    assert_eq!(answer["session_id"], "e2e-session", "{answer}");
    let reply = answer["reply"].as_str().expect("the answer is text");
    assert!(
        reply.starts_with("ANSWER[FIRST_QUESTION] peer=true lines=4 "),
        "the message arrived whole, in one turn, marked as a peer's: {}",
        &reply[..reply.len().min(120)]
    );
    assert!(
        reply.len() > AGENT_ANSWER_PADDING,
        "an answer longer than an OSC may carry comes back complete"
    );

    // A second question, asked of the agent by name while `done` is still
    // standing from the first: the answer must be the new one.
    let answer = json_of(&[
        "ask",
        "claude",
        "SECOND_QUESTION",
        "--timeout",
        "60",
        "--interval",
        "50",
        "--json",
    ]);
    assert_eq!(answer["pane"].as_u64(), Some(agent), "{answer}");
    let reply = answer["reply"].as_str().expect("the answer is text");
    assert!(
        reply.starts_with("ANSWER[SECOND_QUESTION] "),
        "{}",
        &reply[..reply.len().min(120)]
    );

    // The answer is also where `wait` leaves it, and stays out of the survey.
    let request = answer["request_id"]
        .as_str()
        .expect("ask retains its request identity");
    let resumed = json_of(&[
        "wait",
        "right",
        "--request",
        request,
        "--timeout",
        "5",
        "--json",
    ]);
    assert_eq!(resumed["reply"].as_str(), Some(reply), "{resumed}");
    assert_eq!(resumed["request_id"], request, "resume does not send again");
    let waited = json_of(&["wait", "right", "--until", "done", "--json"]);
    assert_eq!(waited["reply"].as_str(), Some(reply), "{waited}");
    let agents = json_of(&["agents", "--json"]);
    assert!(agents["agents"][0].get("reply").is_none(), "{agents}");

    // And the pane itself still reads as a terminal: the stop was recorded as a
    // turn boundary without the answer being replayed into the screen.
    let screen = json_of(&["capture", "right", "--plain", "--json"]);
    let text = screen["text"].as_str().expect("capture prints text");
    assert!(text.contains("thinking about it"), "{text}");
    assert!(!text.contains("ANSWER["), "{text}");

    let timeout = from_caller(&["ask", "right", "SLOW_QUESTION", "--timeout", "0", "--json"]);
    assert_eq!(timeout.status.code(), Some(124));
    let pending: serde_json::Value = serde_json::from_slice(&timeout.stdout).unwrap();
    let resumed = json_of(&[
        "wait",
        "right",
        "--request",
        pending["request_id"].as_str().unwrap(),
        "--timeout",
        "10",
        "--json",
    ]);
    assert!(
        resumed["reply"]
            .as_str()
            .unwrap()
            .starts_with("ANSWER[SLOW_QUESTION]")
    );
    for (question, reason) in [
        ("NO_REPLY", "missing_reply"),
        ("OVERSIZED_REPLY", "oversized_reply"),
    ] {
        let output = from_caller(&["ask", "right", question, "--timeout", "10", "--json"]);
        assert_eq!(output.status.code(), Some(1));
        let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(result["answered"], false);
        assert_eq!(result["reason"], reason);
        assert_eq!(result["reply"], serde_json::Value::Null);
    }

    for question in ["STALE_STOP", "DUPLICATE_STOP"] {
        let reply = json_of(&["ask", "right", question, "--timeout", "10", "--json"]);
        assert!(
            reply["reply"]
                .as_str()
                .unwrap()
                .starts_with(&format!("ANSWER[{question}]"))
        );
    }
    let output = from_caller(&[
        "ask",
        "right",
        "HUMAN_INTERVENTION",
        "--timeout",
        "10",
        "--json",
    ]);
    assert_eq!(output.status.code(), Some(1));
    let superseded: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(superseded["status"], "superseded");
    assert_eq!(superseded["reply"], serde_json::Value::Null);

    let reply = json_of(&[
        "ask",
        "right",
        "STALE_HUMAN_STOP",
        "--timeout",
        "10",
        "--interval",
        "50",
        "--json",
    ]);
    assert_eq!(reply["answered"], true, "{reply}");
    assert!(
        reply["reply"]
            .as_str()
            .unwrap()
            .starts_with("ANSWER[STALE_HUMAN_STOP]"),
        "a delayed human completion must not end the peer request: {reply}"
    );

    let output = from_caller(&["ask", "right", "PERMISSION", "--timeout", "10", "--json"]);
    assert_eq!(output.status.code(), Some(3));
    let blocked: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let rejected = from_caller(&["ask", "right", "MUST_NOT_APPROVE", "--no-wait"]);
    assert_eq!(rejected.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("waiting on its user"));
    std::thread::sleep(Duration::from_secs(2));
    let resumed = json_of(&[
        "wait",
        "right",
        "--request",
        blocked["request_id"].as_str().unwrap(),
        "--timeout",
        "10",
        "--json",
    ]);
    assert!(
        resumed["reply"]
            .as_str()
            .unwrap()
            .starts_with("ANSWER[PERMISSION]")
    );

    if std::env::var_os("HITTY_CLI_E2E_HC").is_some() {
        for (question, expected) in [("CORE_ERROR", "core_error"), ("CORE_CLEAR", "core_cleared")] {
            let output = from_caller(&["ask", "right", question, "--timeout", "10", "--json"]);
            let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
            assert_eq!(output.status.code(), Some(1), "{result}");
            assert_eq!(result["status"], expected, "{result}");
            assert_eq!(result["answered"], false);
            assert_eq!(result["reply"], serde_json::Value::Null);
            assert_eq!(
                result["resume"],
                format!(
                    "hitty wait %{} --request {} --json",
                    result["pane"],
                    result["request_id"].as_str().unwrap()
                ),
                "{result}"
            );
            std::thread::sleep(Duration::from_secs(2));
            let resumed = json_of(&[
                "wait",
                "right",
                "--request",
                result["request_id"].as_str().unwrap(),
                "--timeout",
                "10",
                "--json",
            ]);
            assert!(
                resumed["reply"]
                    .as_str()
                    .unwrap()
                    .starts_with(&format!("ANSWER[{question}]"))
            );
        }
        // A person is editing a draft. The queued request belongs to the old
        // conversation, so replacing that conversation must cancel the send.
        let address = format!("%{agent}");
        daemon.run_ok(&["send", &address, "unfinished human draft"]);
        let queued = json_of(&[
            "ask",
            "right",
            "MUST_NOT_REACH_REPLACEMENT",
            "--no-wait",
            "--json",
        ]);
        std::thread::sleep(Duration::from_millis(100));
        daemon.run_ok(&["send", &address, "HITTY_REPLACE_SESSION"]);
        let request = queued["request_id"].as_str().unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let output = from_caller(&[
                "wait",
                &address,
                "--request",
                request,
                "--timeout",
                "0",
                "--json",
            ]);
            let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
            if result["delivery"] == "cancelled" {
                assert_eq!(result["status"], "replaced");
                assert_eq!(result["prompt_accepted"], false);
                break;
            }
            assert!(
                Instant::now() < deadline,
                "replacement must retain the original send cancellation: {result}"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    let nobody = from_caller(&["ask", "left", "anyone?"]);
    assert_eq!(nobody.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&nobody.stderr).contains("no pane left of"),
        "{}",
        String::from_utf8_lossy(&nobody.stderr)
    );
}

fn prompt_reaches_the_agent_cleanly_and_settles_from_done(daemon: &Daemon) {
    use hitty_core::core::machine::{Axis, PaneSeed};
    use hitty_core::daemon::control::ControlRequest;

    let created = daemon.run_json(&["new", &workdir()]);
    let workspace = created["id"].as_str().expect("new prints the workspace");
    let caller = created["pane"].as_u64().expect("new prints the pane id");

    let fixture = std::env::current_exe().expect("locate the agent fixture");
    #[cfg(unix)]
    let fixture = {
        let named = daemon.dir.path().join("claude");
        std::os::unix::fs::symlink(&fixture, &named).expect("name the fixture after an agent");
        named
    };
    let shell = ShellSpec {
        program: fixture.display().to_string(),
        args: vec![AGENT_FIXTURE_ARG.into()],
        args_are_hitty_defaults: false,
    };
    let mut pane = PaneClient::at(daemon.pane_endpoint())
        .spawn(
            None,
            WinSize {
                cols: 80,
                rows: 24,
                cell_w: 8,
                cell_h: 16,
            },
            Some(shell),
            Some(workspace.to_string()),
            Some(workspace.to_string()),
        )
        .expect("spawn the agent fixture");
    pane.set_recv_timeout(Some(SETTLE_WITHIN))
        .expect("bound fixture output reads");
    collect_pane_output_until(&mut pane, b"HITTY_AGENT_READY");
    let agent = pane.pane_id();
    if std::env::var_os("HITTY_CLI_E2E_HC").is_some() {
        let actual = PaneClient::at(daemon.pane_endpoint()).list().unwrap();
        let actual = actual.iter().find(|p| p.pane_id == agent).unwrap();
        assert_eq!(
            actual.runtime.engine, "herdr-core",
            "native fallback cannot pass hc acceptance"
        );
    }

    let hello = ControlHello::host_rpc("e2e-layout", "e2e-layout");
    ControlClient::connect_at(&daemon.control_endpoint(), &hello)
        .expect("reach the control endpoint")
        .request(ControlRequest::PaneSplit {
            workspace: workspace.parse().expect("a workspace id"),
            pane: caller,
            axis: Axis::Horizontal,
            ratio: 0.5,
            new: PaneSeed {
                pane: agent,
                cwd: None,
                ssh_spec: None,
                agent: None,
                shell: None,
            },
            first: false,
        })
        .expect("file the agent pane beside the caller");

    let json_of = |args: &[&str]| -> serde_json::Value {
        let out = daemon
            .cli(args)
            .env("HITTY_PANE", caller.to_string())
            .env("HITTY_WS", workspace)
            .output()
            .unwrap_or_else(|e| panic!("could not run hitty {args:?}: {e}"));
        assert!(
            out.status.success(),
            "hitty {args:?} failed ({}): {}{}",
            out.status,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr),
        );
        serde_json::from_slice(&out.stdout)
            .unwrap_or_else(|e| panic!("hitty {args:?} printed no JSON: {e}"))
    };

    let first = json_of(&[
        "prompt",
        "right",
        "PLAIN_PROMPT_FIRST",
        "--wait",
        "--timeout",
        "60",
        "--interval",
        "50",
        "--json",
    ]);
    assert_eq!(first["pane"].as_u64(), Some(agent), "{first}");
    assert_eq!(first["sent"], true, "{first}");
    assert_eq!(first["settled"], true, "{first}");
    assert!(
        matches!(first["status"].as_str(), Some("done" | "idle")),
        "{first}"
    );

    let screen = json_of(&["capture", "right", "--plain", "--json"]);
    let text = screen["text"].as_str().expect("capture prints text");
    assert!(text.contains("GOT_PROMPT:PLAIN_PROMPT_FIRST"), "{text}");
    assert!(!text.contains("<hc from="), "{text}");
    assert!(!text.contains("[hitty ask"), "{text}");

    if std::env::var_os("HITTY_CLI_E2E_HC").is_some() {
        std::thread::sleep(Duration::from_millis(200));
    }

    // Immediately prompt again from standing `done` state.
    let second = json_of(&[
        "prompt",
        "claude",
        "PLAIN_PROMPT_SECOND",
        "--wait",
        "--timeout",
        "60",
        "--interval",
        "50",
        "--json",
    ]);
    assert_eq!(second["pane"].as_u64(), Some(agent), "{second}");
    assert_eq!(second["sent"], true, "{second}");
    assert_eq!(second["settled"], true, "{second}");
    assert!(
        matches!(second["status"].as_str(), Some("done" | "idle")),
        "{second}"
    );

    let screen = json_of(&["capture", "right", "--plain", "--json"]);
    let text = screen["text"].as_str().expect("capture prints text");
    assert!(text.contains("GOT_PROMPT:PLAIN_PROMPT_SECOND"), "{text}");
    assert!(!text.contains("<hc from="), "{text}");
    assert!(!text.contains("[hitty ask"), "{text}");

    if std::env::var_os("HITTY_CLI_E2E_HC").is_some() {
        for (question, expected_code) in [("CORE_ERROR", 1), ("CORE_CLEAR", 1), ("PERMISSION", 3)] {
            let output = daemon
                .cli(&[
                    "prompt",
                    "right",
                    question,
                    "--wait",
                    "--timeout",
                    "10",
                    "--json",
                ])
                .env("HITTY_PANE", caller.to_string())
                .env("HITTY_WS", workspace)
                .output()
                .expect("run a plain prompt that cannot complete successfully");
            let result: serde_json::Value = serde_json::from_slice(&output.stdout)
                .unwrap_or_else(|error| panic!("{question}: {error}: {output:?}"));
            assert_eq!(
                output.status.code(),
                Some(expected_code),
                "{question}: {result}"
            );
            assert_eq!(result["sent"], true, "{question}: {result}");
            assert_eq!(result["settled"], false, "{question}: {result}");

            // The fixture finishes its original turn independently. Inspect it;
            // do not submit the task again or inject a key to unblock the wait.
            let finished = json_of(&[
                "wait",
                "right",
                "--until",
                "done",
                "--timeout",
                "10",
                "--json",
            ]);
            assert_eq!(finished["status"], "done", "{finished}");
            std::thread::sleep(Duration::from_millis(200));
        }
    }
}

fn collect_pane_output_until(session: &mut hitty_core::client::PaneSession, marker: &[u8]) {
    let mut seen = Vec::new();
    loop {
        match session.recv() {
            Ok(DaemonMsg::Output(bytes)) | Ok(DaemonMsg::Snapshot(bytes)) => {
                seen.extend_from_slice(&bytes);
                if seen.windows(marker.len()).any(|window| window == marker) {
                    return;
                }
            }
            Ok(DaemonMsg::Exited { code }) => panic!(
                "paste-aware fixture exited ({code:?}) before {:?}; saw {:?}",
                String::from_utf8_lossy(marker),
                String::from_utf8_lossy(&seen)
            ),
            Ok(_) => {}
            Err(error) => panic!(
                "paste-aware fixture ended before {:?}: {error}; saw {:?}",
                String::from_utf8_lossy(marker),
                String::from_utf8_lossy(&seen)
            ),
        }
    }
}

fn status_reports_the_live_server(daemon: &Daemon) {
    let status = daemon.run_json(&["status"]);
    assert!(
        status["pid"].as_u64().is_some_and(|pid| pid > 0),
        "{status}"
    );
    assert_eq!(
        status["protocol_version"].as_u64(),
        Some(u64::from(PROTOCOL_VERSION)),
        "{status}"
    );

    let human = daemon.run_ok(&["server", "status"]);
    assert!(human.contains("pid"), "{human}");
}

fn events_stream_reports_a_workspace_creation(daemon: &Daemon) {
    let mut watcher = daemon
        .cli(&["events", "--json"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("start hitty events");
    let stdout = watcher.stdout.take().expect("piped stdout");
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    std::thread::spawn(move || {
        let reader = std::io::BufReader::new(stdout);
        for line in reader.lines() {
            let Ok(line) = line else { break };
            if tx.send(line).is_err() {
                break;
            }
        }
    });

    let deadline = Instant::now() + SETTLE_WITHIN;
    let mut seen = Vec::new();
    let verdict = 'outer: loop {
        if Instant::now() >= deadline {
            break false;
        }
        daemon.run_ok(&["ws", "new", "evtws"]);
        let round = Instant::now() + Duration::from_secs(5);
        while let Ok(line) = rx.recv_timeout(round.saturating_duration_since(Instant::now())) {
            let is_event = serde_json::from_str::<serde_json::Value>(&line).is_ok();
            seen.push(line);
            if is_event {
                break 'outer true;
            }
        }
    };
    let _ = watcher.kill();
    let _ = watcher.wait();
    assert!(
        verdict,
        "no event line arrived within {SETTLE_WITHIN:?}; saw {seen:?}"
    );
}

/// `hitty … | head -1` must end the way `cat … | head -1` ends. Rust ignores
/// SIGPIPE and `println!` panics on the resulting error, so without the fix
/// this printed a panic and a backtrace note on a correct invocation.
///
/// Both write paths are covered: `ls` goes through the report emitter, `run`
/// through the loop that streams a child's output. The reader is dropped
/// immediately, long before either has anything to say, so the very first
/// write lands on a pipe with no other end — no need to guess at a buffer size.
fn a_reader_that_hung_up_ends_the_pipeline_quietly(daemon: &Daemon) {
    daemon.run_ok(&["ws", "new", "pipews"]);

    let printer = one_shot("echo hitty_e2e_pipe_marker");
    let mut streaming: Vec<&str> = vec!["run", "--"];
    streaming.extend(printer.iter().map(String::as_str));

    for args in [vec!["ls"], streaming] {
        let mut child = daemon
            .cli(&args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap_or_else(|e| panic!("could not spawn hitty {args:?}: {e}"));
        drop(child.stdout.take().expect("stdout was piped"));

        let mut stderr = String::new();
        child
            .stderr
            .take()
            .expect("stderr was piped")
            .read_to_string(&mut stderr)
            .expect("reading hitty's stderr");
        let status = child.wait().expect("waiting for hitty");

        assert!(
            !stderr.contains("panicked"),
            "hitty {args:?} panicked when its reader hung up: {stderr}"
        );
        assert!(
            !stderr.to_lowercase().contains("broken pipe"),
            "a hung-up reader is how a pipeline ends, not something to report: \
             hitty {args:?} said {stderr}"
        );
        // Unix dies of SIGPIPE, so there is no code at all; Windows exits 0.
        // Either way it must not be the failure exit, which is what the error
        // path used to produce.
        assert_ne!(
            status.code(),
            Some(1),
            "hitty {args:?} treated a hung-up reader as a failure: {stderr}"
        );
    }
}

/// `--plain` against a real pane, end to end through a real daemon.
///
/// The discriminator is the PTY's own line ending: a terminal ends lines with
/// CRLF, so every raw capture carries `\r`, and a rendered one carries none —
/// that CR was an instruction to the grid, not text. It holds whatever the test
/// machine's shell decorates its prompt with, which a check for escape bytes
/// would not: the isolated daemon's shell prints no colour at all.
///
/// What the grid *does* with those bytes (wraps, overwrites, cursor moves) is
/// pinned by the unit tests in `screen.rs`, which can craft the byte stream
/// exactly. This one proves the flag reaches them.
fn capture_plain_returns_text_not_escapes(daemon: &Daemon) {
    let created = daemon.run_json(&["new", &workdir()]);
    let pane = created["pane"].as_u64().expect("new prints the pane id");
    let address = format!("%{pane}");

    daemon.run_ok(&["send", &address, "echo hitty_e2e_plain_marker", "--enter"]);

    let deadline = Instant::now() + SETTLE_WITHIN;
    loop {
        let raw = daemon.run_ok(&["capture", &address, "--scrollback"]);
        let plain = daemon.run_ok(&["capture", &address, "--scrollback", "--plain"]);
        // The marker renders as soon as the shell echoes the typed command,
        // which can be before the pane has seen a single CR — ConPTY repaints
        // the input line in escape-laden bursts, and `raw` is a separate,
        // slightly earlier snapshot besides. The CR is part of what must
        // settle, not something the marker's arrival already proves.
        if plain.contains("hitty_e2e_plain_marker") && raw.contains('\r') {
            assert!(
                !plain.contains('\r'),
                "a carriage return is an instruction to the grid, not text:\n{plain:?}"
            );
            assert!(
                !plain.contains('\u{1b}'),
                "an escape survived the grid:\n{plain:?}"
            );
            return;
        }
        assert!(
            Instant::now() < deadline,
            "the captures never settled (marker rendered, CRLF in the raw \
             bytes); last plain was:\n{plain}\nlast raw was:\n{raw:?}"
        );
        std::thread::sleep(Duration::from_millis(200));
    }
}

fn hc_background_workers_list_show_park_and_end_with_ownership_isolation(daemon: &Daemon) {
    let Some(hc_bin) = std::env::var_os("HITTY_CLI_E2E_HC") else {
        let listed = daemon.run_json(&["worker", "ls"]);
        assert_eq!(
            listed["workers"],
            serde_json::json!([]),
            "passive worker listing without hc should return empty: {listed}"
        );
        return;
    };

    let profile = daemon.dir.path().to_path_buf();
    let session = format!(
        "hitty-c-e2e-{:x}",
        hitty_core::host::fnv1a64(profile.to_string_lossy().as_bytes())
    );
    let xdg_config = profile.join("hc-config");
    let xdg_state = profile.join("hc-state");

    struct IsolatedHcGuard {
        hc_bin: std::ffi::OsString,
        session: String,
        xdg_config: PathBuf,
        xdg_state: PathBuf,
    }

    impl Drop for IsolatedHcGuard {
        fn drop(&mut self) {
            let _ = Command::new(&self.hc_bin)
                .args(["server", "stop"])
                .env("HC_SESSION", &self.session)
                .env_remove("HC_SOCKET")
                .env_remove("HC_TERMINAL_ID")
                .env("XDG_CONFIG_HOME", &self.xdg_config)
                .env("XDG_STATE_HOME", &self.xdg_state)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
    }

    let _hc_guard = IsolatedHcGuard {
        hc_bin: hc_bin.clone(),
        session: session.clone(),
        xdg_config: xdg_config.clone(),
        xdg_state: xdg_state.clone(),
    };

    let hc_json = |args: &[&str]| -> serde_json::Value {
        let out = Command::new(&hc_bin)
            .args(args)
            .env("HC_SESSION", &session)
            .env_remove("HC_SOCKET")
            .env_remove("HC_TERMINAL_ID")
            .env("XDG_CONFIG_HOME", &xdg_config)
            .env("XDG_STATE_HOME", &xdg_state)
            .output()
            .unwrap_or_else(|e| panic!("failed running isolated hc {args:?}: {e}"));
        assert!(
            out.status.success(),
            "isolated hc {args:?} failed ({}): {}{}",
            out.status,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
            panic!(
                "isolated hc {args:?} did not emit JSON ({e}): {}",
                String::from_utf8_lossy(&out.stdout)
            )
        })
    };

    let created = daemon.run_json(&["new", &workdir()]);
    let ws_id = created["id"]
        .as_str()
        .expect("new prints workspace id")
        .to_string();
    let caller = created["pane"].as_u64().expect("new prints pane id");

    let panes = daemon.run_json(&["pane", "ls", "--all"]);
    let caller_entry = panes["panes"]
        .as_array()
        .and_then(|arr| arr.iter().find(|p| p["pane"].as_u64() == Some(caller)))
        .unwrap_or_else(|| panic!("caller pane %{caller} missing from pane ls --all: {panes}"));
    assert_eq!(
        caller_entry["runtime"]["engine"].as_str(),
        Some("herdr-core"),
        "{caller_entry}"
    );
    let caller_terminal = caller_entry["runtime"]["terminal"]
        .as_str()
        .expect("caller pane carries hc terminal address")
        .to_string();

    let tree_before = daemon.run_json(&["ws", "tree", &ws_id]);
    let initial_active_tab = tree_before["active_tab"]
        .as_str()
        .expect("new workspace has initial active_tab")
        .to_string();

    let worker_a_cmd = if cfg!(windows) {
        vec![
            "cmd.exe",
            "/d",
            "/c",
            "echo BG_WORKER_MARKER_1 & ping -n 120 127.0.0.1 >nul",
        ]
    } else {
        vec!["/bin/sh", "-c", "printf 'BG_WORKER_MARKER_1\\n'; sleep 120"]
    };
    let sleep_cmd = if cfg!(windows) {
        vec!["cmd.exe", "/d", "/c", "ping -n 120 127.0.0.1 >nul"]
    } else {
        vec!["/bin/sh", "-c", "sleep 120"]
    };

    let mut run_a = vec![
        "run",
        "--bg",
        "--no-notify",
        "--name",
        "worker-a",
        "--parent",
        &caller_terminal,
        "--json",
        "--",
    ];
    run_a.extend(worker_a_cmd.iter().copied());
    let started_a = hc_json(&run_a);
    let worker_a_addr = started_a["address"]
        .as_str()
        .expect("worker-a address")
        .to_string();

    let worker_a_pid = {
        let deadline = Instant::now() + READY_WITHIN;
        loop {
            let info = hc_json(&["get", &worker_a_addr, "--json"]);
            if info["state"].as_str() == Some("live")
                && let Some(pid) = info["pid"].as_u64()
            {
                break pid;
            }
            assert!(
                Instant::now() < deadline,
                "worker-a never reported live pid: {info}"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    };

    let mut run_grandchild = vec![
        "run",
        "--bg",
        "--no-notify",
        "--name",
        "grandchild",
        "--parent",
        "worker-a",
        "--json",
        "--",
    ];
    run_grandchild.extend(sleep_cmd.iter().copied());
    let started_gc = hc_json(&run_grandchild);
    let grandchild_addr = started_gc["address"]
        .as_str()
        .expect("grandchild address")
        .to_string();

    let mut run_foreign = vec![
        "run",
        "--bg",
        "--no-notify",
        "--no-parent",
        "--name",
        "foreign",
        "--json",
        "--",
    ];
    run_foreign.extend(sleep_cmd.iter().copied());
    let started_foreign = hc_json(&run_foreign);
    let foreign_addr = started_foreign["address"]
        .as_str()
        .expect("foreign address")
        .to_string();

    // 1. Passive discovery lists owned descendants only, never primary or foreign terminals.
    let listed = daemon.run_json(&["worker", "ls"]);
    let workers = listed["workers"]
        .as_array()
        .expect("worker ls returns array");
    let worker_a_info = workers
        .iter()
        .find(|w| w["terminal"].as_str() == Some(worker_a_addr.as_str()))
        .unwrap_or_else(|| panic!("worker-a missing from worker ls: {listed}"));
    assert_eq!(
        worker_a_info["parent"].as_str(),
        Some(caller_terminal.as_str())
    );
    assert_eq!(worker_a_info["parent_pane"].as_u64(), Some(caller));
    assert_eq!(worker_a_info["visible"], false);
    assert!(worker_a_info["pane"].is_null());
    assert_eq!(worker_a_info["pid"].as_u64(), Some(worker_a_pid));
    assert!(
        worker_a_info["live_dependent_children"]
            .as_array()
            .is_some_and(|c| c
                .iter()
                .any(|x| x.as_str() == Some(grandchild_addr.as_str()))),
        "{worker_a_info}"
    );
    assert!(
        workers
            .iter()
            .any(|w| w["terminal"].as_str() == Some(grandchild_addr.as_str())),
        "owned grandchild missing from worker ls: {listed}"
    );
    assert!(
        workers
            .iter()
            .all(|w| w["terminal"].as_str() != Some(caller_terminal.as_str())),
        "primary pane leaked into worker ls: {listed}"
    );
    assert!(
        workers
            .iter()
            .all(|w| w["terminal"].as_str() != Some(foreign_addr.as_str())),
        "foreign terminal leaked into worker ls: {listed}"
    );

    // 2. Ownership isolation refuses foreign terminals on show and end.
    let bad_show = daemon.run(&["worker", "show", "foreign", "--ws", &ws_id, "--json"]);
    assert!(!bad_show.status.success(), "foreign show must fail");
    let bad_end = daemon.run(&["worker", "end", "foreign", "--json"]);
    assert!(!bad_end.status.success(), "foreign end must fail");
    assert_eq!(
        hc_json(&["get", &foreign_addr, "--json"])["state"].as_str(),
        Some("live")
    );

    // 3. Show worker-a as an inactive tab, verify PID & active_tab preserved, and capture marker.
    let show1 = daemon.run_json(&["worker", "show", "worker-a", "--ws", &ws_id]);
    assert_eq!(show1["already_visible"], false, "{show1}");
    assert_eq!(
        show1["worker"]["terminal"].as_str(),
        Some(worker_a_addr.as_str()),
        "{show1}"
    );
    assert_eq!(
        show1["worker"]["pid"].as_u64(),
        Some(worker_a_pid),
        "{show1}"
    );
    let pane_w1 = show1["pane"].as_u64().expect("worker show pane id");

    let tree_after_show = daemon.run_json(&["ws", "tree", &ws_id]);
    assert_eq!(
        tree_after_show["active_tab"].as_str(),
        Some(initial_active_tab.as_str()),
        "worker show without --activate must preserve active_tab: {tree_after_show}"
    );
    assert_eq!(
        tree_after_show["tabs"].as_array().map(|t| t.len()),
        Some(2),
        "{tree_after_show}"
    );

    let w1_addr = format!("%{pane_w1}");
    let deadline = Instant::now() + SETTLE_WITHIN;
    loop {
        let cap = daemon.run_json(&["capture", &w1_addr, "--plain"]);
        let text = cap["text"].as_str().unwrap_or_default();
        if text.contains("BG_WORKER_MARKER_1") {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "worker-a output never reached captured pane %{pane_w1}: {cap}"
        );
        std::thread::sleep(Duration::from_millis(100));
    }

    // 4. Re-showing an already visible worker returns already_visible: true and the same pane.
    let show2 = daemon.run_json(&["worker", "show", "worker-a", "--ws", &ws_id]);
    assert_eq!(show2["already_visible"], true, "{show2}");
    assert_eq!(show2["pane"].as_u64(), Some(pane_w1), "{show2}");

    // 5. Park detaches the view pane without killing worker-a or changing its PID.
    let parked = daemon.run_json(&["worker", "park", "worker-a"]);
    assert_eq!(parked["parked"], true, "{parked}");
    assert_eq!(parked["pane"].as_u64(), Some(pane_w1), "{parked}");
    assert_eq!(parked["worker"]["visible"], false, "{parked}");
    assert_eq!(parked["worker"]["state"].as_str(), Some("live"), "{parked}");
    assert_eq!(
        parked["worker"]["pid"].as_u64(),
        Some(worker_a_pid),
        "{parked}"
    );

    let panes_after_park = daemon.run_json(&["pane", "ls", &ws_id]);
    assert!(
        panes_after_park["panes"]
            .as_array()
            .is_some_and(|arr| arr.iter().all(|p| p["pane"].as_u64() != Some(pane_w1))),
        "parked pane %{pane_w1} remained in workspace: {panes_after_park}"
    );
    let hc_after_park = hc_json(&["get", &worker_a_addr, "--json"]);
    assert_eq!(hc_after_park["state"].as_str(), Some("live"));
    assert_eq!(hc_after_park["pid"].as_u64(), Some(worker_a_pid));

    let ls_after_park = daemon.run_json(&["worker", "ls"]);
    let a_after_park = ls_after_park["workers"]
        .as_array()
        .and_then(|arr| {
            arr.iter()
                .find(|w| w["terminal"].as_str() == Some(worker_a_addr.as_str()))
        })
        .expect("worker-a still listed after park");
    assert_eq!(a_after_park["visible"], false, "{a_after_park}");

    // 6. Re-show beside caller via --split and confirm the exact same PID & readable output.
    let caller_addr = format!("%{caller}");
    let show_split =
        daemon.run_json(&["worker", "show", "worker-a", "--split", &caller_addr, "--h"]);
    assert_eq!(show_split["already_visible"], false, "{show_split}");
    assert_eq!(
        show_split["worker"]["terminal"].as_str(),
        Some(worker_a_addr.as_str()),
        "{show_split}"
    );
    assert_eq!(
        show_split["worker"]["pid"].as_u64(),
        Some(worker_a_pid),
        "{show_split}"
    );
    let pane_w2 = show_split["pane"].as_u64().expect("split pane id");

    let w2_addr = format!("%{pane_w2}");
    let deadline = Instant::now() + SETTLE_WITHIN;
    loop {
        let cap = daemon.run_json(&["capture", &w2_addr, "--plain"]);
        let text = cap["text"].as_str().unwrap_or_default();
        if text.contains("BG_WORKER_MARKER_1") {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "worker-a split pane %{pane_w2} never replayed marker: {cap}"
        );
        std::thread::sleep(Duration::from_millis(100));
    }

    // 7. Dependent-child guard refuses ending without --force.
    let unforced_end = daemon.run(&["worker", "end", "worker-a", "--json"]);
    assert!(
        !unforced_end.status.success(),
        "ending worker-a with live grandchild must refuse without --force"
    );
    let stderr = String::from_utf8_lossy(&unforced_end.stderr);
    assert!(
        stderr.contains(&grandchild_addr) && stderr.contains("--force"),
        "expected grandchild address and --force hint in stderr: {stderr}"
    );

    // 8. Forced end tears down worker-a + grandchild + view pane while leaving foreign live.
    let ended = daemon.run_json(&["worker", "end", "worker-a", "--force"]);
    assert_eq!(ended["ended"], true, "{ended}");
    assert_eq!(
        ended["terminal"].as_str(),
        Some(worker_a_addr.as_str()),
        "{ended}"
    );
    assert_eq!(ended["detached_pane"].as_u64(), Some(pane_w2), "{ended}");
    assert!(
        ended["affected_children"].as_array().is_some_and(|c| c
            .iter()
            .any(|x| x.as_str() == Some(grandchild_addr.as_str()))),
        "{ended}"
    );

    let ls_after_end = daemon.run_json(&["worker", "ls", "--all"]);
    assert!(
        ls_after_end["workers"].as_array().is_some_and(|arr| arr
            .iter()
            .all(|w| w["terminal"].as_str() != Some(worker_a_addr.as_str()))),
        "ended worker-a still listed: {ls_after_end}"
    );
    let panes_after_end = daemon.run_json(&["pane", "ls", &ws_id]);
    assert!(
        panes_after_end["panes"]
            .as_array()
            .is_some_and(|arr| arr.iter().all(|p| p["pane"].as_u64() != Some(pane_w2))),
        "detached pane %{pane_w2} remained after end: {panes_after_end}"
    );
    assert_eq!(
        hc_json(&["get", &foreign_addr, "--json"])["state"].as_str(),
        Some("live"),
        "foreign terminal must remain untouched"
    );
}
