//! Talking to an agent that is already there.
//!
//! `send`, `wait` and `capture` are enough to hold a conversation with another
//! pane's agent, and stringing them together correctly is a page of the skill:
//! find the pane, check it is not mid-turn or stopped at a permission prompt,
//! type without the Enter being swallowed, wait for *this* turn rather than the
//! last one, then read an answer back off a screen that has since scrolled.
//! Each step has a way to go quietly wrong, and the user asked for one thing:
//! "have the Claude on the right look at this".
//!
//! `ask` is that one thing. `peers` is the look around that precedes it.

use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use hitty_core::core::cli_agent::AgentStatus;
use hitty_core::daemon::collaboration::RequestResult;
use hitty_core::daemon::control::{ControlRequest, ReplyOk, feature};
use serde_json::json;

use crate::address::Context;
use crate::backend::Backend;
use crate::cli::AskArgs;
use crate::commands::{Outcome, Report, agent_states, fetch_machine};
use crate::output;
use crate::status::ScreenReader;
use crate::target::{self, Scene};

/// The asked agent stopped for its human — a permission prompt, a question —
/// instead of answering. Its own code, because neither neighbour fits: nothing
/// failed, and waiting longer will not help.
pub const EXIT_NEEDS_USER: i32 = 3;

pub fn peers(ctx: &Context, backend: &mut dyn Backend) -> Result<Outcome> {
    let scene = Scene::fetch(ctx, backend)?;
    let home = scene.me.and_then(|me| scene.place(me)).map(|(_, tab)| tab);

    let mut rows = Vec::new();
    let mut list = Vec::new();
    for ws in &scene.machine.workspaces {
        for tab in &ws.tabs {
            let ordinal = crate::resolve::ordinal_of(&scene.machine, tab.id).unwrap_or(0);
            let here = home.is_some_and(|home| home.id == tab.id);
            for pane in tab.root.pane_ids() {
                let agent = scene.agent(pane);
                // Around the caller every pane is worth seeing — the one on
                // the right may be a plain shell. Further off, only agents:
                // this is a list of who can be talked to, not `pane ls`.
                if Some(pane) == scene.me || !scene.is_live(pane) || (!here && agent.is_none()) {
                    continue;
                }
                let side = scene.side_of_me(pane);
                // The status the window shows, not just the hooks' half of it:
                // an agent with no hooks still has one, and one stopped at a
                // prompt its hooks do not announce reads `waiting` here too.
                let status = ScreenReader::new(pane, agent)
                    .status(
                        backend,
                        scene.title(pane),
                        scene.state(pane).map(|s| &s.state),
                    )
                    .map(AgentStatus::name);
                let record = scene.record(pane);
                let title = Some(scene.title(pane).to_string()).filter(|t| !t.trim().is_empty());
                let cwd = record.and_then(|p| p.cwd.clone());
                let place = match (side, here) {
                    (Some(side), _) => side.name().to_string(),
                    (None, true) => "this tab".to_string(),
                    (None, false) => format!("@{ordinal}"),
                };
                rows.push(vec![
                    format!("%{pane}"),
                    place,
                    agent.map_or("-", |a| a.slug()).to_string(),
                    // No status: no hooks, and nothing on its screen that the
                    // rules for this agent recognise. `ask` will refuse it.
                    status.unwrap_or("-").to_string(),
                    title
                        .clone()
                        .or_else(|| cwd.as_deref().map(|c| output::path_leaf(c).to_string()))
                        .unwrap_or_else(|| "-".to_string()),
                ]);
                list.push(json!({
                    "pane": pane,
                    "direction": side.map(|s| s.name()),
                    "same_tab": here,
                    "tab": ordinal,
                    "agent": agent.map(|a| a.slug()),
                    "status": status,
                    "title": title,
                    "cwd": cwd,
                    "runtime": record.map(|p| &p.runtime),
                }));
            }
        }
    }
    let human = if rows.is_empty() {
        "no other panes around this one, and no agents elsewhere\n".to_string()
    } else {
        output::table(&["PANE", "WHERE", "AGENT", "STATUS", "TITLE"], &rows)
    };
    Ok(Outcome::Report(Report {
        human,
        json: json!({
            "pane": scene.me,
            "runtime": scene.me.and_then(|pane| scene.record(pane)).map(|p| &p.runtime),
            "peers": list,
        }),
    }))
}

/// The message as the other agent receives it: who is asking, then what.
///
/// The first line is for the reader on the far side. Without it an agent
/// handed a question out of nowhere either treats it as its own user's — and
/// may act with that user's authority — or goes looking for a way to write
/// back, which is how two agents end up typing into each other forever. It is
/// told both things: who this is from, and that answering here is enough.
fn envelope(scene: &Scene, message: &str, request_id: &str) -> String {
    let from = match scene.me {
        Some(me) => match scene.agent(me) {
            Some(agent) => format!("the {} agent in pane %{me}", agent.display_name()),
            None => format!("pane %{me}"),
        },
        None => "a hitty command line outside this window".to_string(),
    };
    format!(
        "[hitty ask — from {from}; request={request_id}; sent on its user's request. Answer here as usual: your \
         reply is returned to it automatically, so do not message that pane yourself.]\n\n{message}"
    )
}

pub fn ask(args: AskArgs, ctx: &Context, backend: &mut dyn Backend) -> Result<Outcome> {
    let message = args.message.trim();
    if message.is_empty() {
        bail!("ask needs a message to send");
    }
    let scene = Scene::fetch(ctx, backend)?;
    let pane = scene.resolve(target::parse(&args.target)?)?;
    if Some(pane) == scene.me {
        bail!("%{pane} is this pane — ask is for talking to another one");
    }
    if !scene.is_live(pane) {
        bail!("no live pane %{pane} on this machine — `hitty peers` lists who is around");
    }
    // Everything `ask` promises rests on knowing what the agent is doing:
    // without that there is no telling whether it is safe to type, nor when it
    // has answered. Hooks say it, and so does the screen of an agent hitty has
    // rules for — the two the window itself goes by.
    let before = scene.state(pane).cloned();
    let agent = scene.agent(pane);
    let name = agent.map_or("the agent", |a| a.display_name());
    let mut reader = ScreenReader::new(pane, agent);
    let Some(standing) = reader.status(
        backend,
        scene.title(pane),
        before.as_ref().map(|s| &s.state),
    ) else {
        bail!(
            "nothing says what pane %{pane} is doing — it is a plain shell, or an agent with \
             no status hooks (`hitty doctor`) showing a screen hitty cannot read. `hitty send` \
             types into a pane like that; `ask` needs to know when the agent is free and \
             when it is done"
        );
    };
    match standing {
        // Typing into a turn in progress queues behind it at best, and the
        // answer that comes back first belongs to somebody else's question.
        AgentStatus::Working => bail!(
            "{name} in pane %{pane} is in the middle of a turn — wait for it \
             (`hitty wait %{pane} --until done,waiting`) and ask again"
        ),
        // Here keystrokes are the answer to whatever it is asking: a pasted
        // message and an Enter could approve a command nobody read.
        AgentStatus::Waiting => bail!(
            "{name} in pane %{pane} is waiting on its user{} — that prompt is theirs to \
             answer, so nothing was sent",
            before
                .as_ref()
                .and_then(|s| s.state.message.as_deref())
                .map(|m| format!(" ({m})"))
                .unwrap_or_default()
        ),
        AgentStatus::Idle | AgentStatus::Done => {}
    }
    require_collaboration(backend)?;
    let session_id = before
        .as_ref()
        .and_then(|s| s.state.session_id.clone())
        .ok_or_else(|| {
            anyhow::anyhow!(
                "pane %{pane} has no reported agent conversation; install its hooks before asking"
            )
        })?;
    let request_id = hitty_core::daemon::collaboration::new_request_id();
    let sent = request(backend, ControlRequest::AgentSend {
        pane, request_id: request_id.clone(), session_id,
        text: envelope(&scene, message, &request_id),
    }).map_err(|error| anyhow::anyhow!(
        "request {request_id} was not acknowledged: {error}; inspect with `hitty wait %{pane} --request {request_id} --json`; do not resend automatically"))?;
    if args.no_wait {
        return report_request(sent, false);
    }
    wait_request(
        pane,
        &request_id,
        Some(args.timeout),
        args.interval,
        backend,
    )
}

fn require_collaboration(backend: &mut dyn Backend) -> Result<()> {
    let hello = backend.hello()?;
    if !hello.has_feature(feature::AGENT_COLLABORATION)
        || !hello.has_feature(feature::AGENT_SCREEN_BLOCK)
    {
        bail!(
            "this server does not support correlated agent collaboration with screen-block cancellation; update the target server before sending"
        );
    }
    Ok(())
}

fn request(backend: &mut dyn Backend, request: ControlRequest) -> Result<RequestResult> {
    match backend.control(request)? {
        ReplyOk::Output(output) => Ok(serde_json::from_slice(&output.stdout)?),
        other => bail!("unexpected collaboration response: {other:?}"),
    }
}

pub(crate) fn wait_request(
    pane: u64,
    request_id: &str,
    timeout: Option<u64>,
    interval: u64,
    backend: &mut dyn Backend,
) -> Result<Outcome> {
    require_collaboration(backend)?;
    let deadline = timeout.and_then(|t| Instant::now().checked_add(Duration::from_secs(t)));
    loop {
        let began = Instant::now();
        let remaining = deadline.map(|d| d.saturating_duration_since(began));
        let wait_ms = remaining.map_or(interval.min(1000), |d| {
            interval.min(1000).min(d.as_millis() as u64)
        });
        let mut result = request(
            backend,
            ControlRequest::AgentWait {
                pane,
                request_id: request_id.into(),
                timeout_ms: wait_ms,
            },
        )?;
        let states = agent_states(backend)?;
        let state = states.iter().find(|s| s.pane_id == pane);
        let machine = fetch_machine(backend)?;
        let record = machine.panes.iter().find(|p| p.id == pane && p.live);
        if record.is_none() && !result.finished() {
            result.status = "exited".into();
        }
        if let Some(record) = record {
            let agent = hitty_core::core::cli_agent::CLIAgent::from_slug(&result.agent);
            if ScreenReader::new(pane, agent).status(
                backend,
                record.osc_title.as_deref().unwrap_or_default(),
                state.map(|s| &s.state),
            ) == Some(AgentStatus::Waiting)
                && !result.finished()
            {
                result = request(
                    backend,
                    ControlRequest::AgentScreenBlocked {
                        pane,
                        request_id: request_id.into(),
                        session_id: result.session_id.clone(),
                    },
                )?;
            }
        }
        if result.finished() || result.status == "waiting" {
            return report_request(result, false);
        }
        if deadline.is_some_and(|d| Instant::now() >= d) {
            return report_request(result, true);
        }
        let nap = Duration::from_millis(interval).saturating_sub(began.elapsed());
        std::thread::sleep(deadline.map_or(nap, |d| {
            nap.min(d.saturating_duration_since(Instant::now()))
        }));
    }
}

fn report_request(result: RequestResult, timed_out: bool) -> Result<Outcome> {
    let mut json = serde_json::to_value(&result)?;
    let answered = result.status == "answered" && result.reply.is_some();
    json["answered"] = answered.into();
    if answered {
        json["reply_source"] = "agent".into();
    }
    if timed_out {
        json["timed_out"] = true.into();
    }
    let resume = format!(
        "hitty wait %{} --request {} --json",
        result.pane, result.request_id
    );
    if !result.finished() {
        json["resume"] = resume.clone().into();
    }
    let code = if answered {
        0
    } else if result.status == "waiting" {
        EXIT_NEEDS_USER
    } else if result.finished() {
        1
    } else if timed_out {
        124
    } else {
        0
    };
    if result.finished() && !answered && result.reason.is_none() {
        json["reason"] = result.status.clone().into();
    }
    let human = if let Some(reply) = result.reply {
        reply
    } else if result.finished() {
        format!(
            "pane %{}: {}{}",
            result.pane,
            result.status,
            result
                .reason
                .as_deref()
                .map(|reason| format!(": {reason}"))
                .unwrap_or_default(),
        )
    } else {
        format!(
            "pane %{}: {}{}. Continue with `{resume}`; this does not resend the task.",
            result.pane,
            result.status,
            if timed_out { " (timed out)" } else { "" }
        )
    };
    let report = Report { human, json };
    Ok(if code == 0 {
        Outcome::Report(report)
    } else {
        Outcome::Exit(code, report)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::CaptureSegment;
    use crate::backend::mock::MockBackend;
    use crate::cli::Cli;
    use crate::commands::execute;
    use clap::Parser as _;
    use hitty_core::core::cli_agent::{AgentSessionState, CLIAgent};
    use hitty_core::core::machine::{Axis, Machine, PaneNode, PaneRecord, Tab, TabId, Workspace};
    use hitty_core::daemon::control::PaneAgentState;
    use hitty_core::daemon::control::ReplyOk;
    use hitty_core::daemon::protocol::WinSize;
    use serde_json::Value;

    /// `47 | 52`: the caller on the left, Claude on the right.
    fn backend() -> MockBackend {
        let ws = Workspace {
            tabs: vec![Tab {
                id: TabId::new(),
                name: None,
                sidebar_group: None,
                focused_pane: Some(47),
                root: PaneNode::Split {
                    axis: Axis::Horizontal,
                    ratio: 0.58,
                    a: Box::new(PaneNode::Leaf { pane: 47 }),
                    b: Box::new(PaneNode::Leaf { pane: 52 }),
                },
            }],
            ..Default::default()
        };
        let panes = [47, 52]
            .into_iter()
            .map(|id| PaneRecord {
                live: true,
                ..PaneRecord::new(id)
            })
            .collect();
        MockBackend::with_machine(Machine {
            workspaces: vec![ws],
            panes,
        })
    }

    fn ctx() -> Context {
        Context {
            pane: Some("47".into()),
            ..Context::default()
        }
    }

    fn claude(status: AgentStatus, turns: u64, reply: Option<&str>) -> PaneAgentState {
        PaneAgentState {
            pane_id: 52,
            agent: Some(CLIAgent::Claude),
            state: AgentSessionState {
                status,
                session_id: Some("sess-52".into()),
                ..Default::default()
            },
            reply: reply.map(String::from),
            turns,
        }
    }

    fn codex_caller() -> PaneAgentState {
        PaneAgentState {
            pane_id: 47,
            agent: Some(CLIAgent::Codex),
            state: AgentSessionState {
                status: AgentStatus::Working,
                ..Default::default()
            },
            reply: None,
            turns: 0,
        }
    }

    fn script(backend: &mut MockBackend, polls: Vec<Vec<PaneAgentState>>) {
        for states in polls {
            backend.replies.push_back(ReplyOk::AgentStates(states));
        }
    }

    fn run(args: &[&str], backend: &mut MockBackend) -> Result<Outcome> {
        let mut argv = vec!["hitty"];
        argv.extend_from_slice(args);
        execute(Cli::try_parse_from(argv).unwrap(), &ctx(), backend)
    }

    fn json_of(outcome: Outcome) -> (i32, Value) {
        match outcome {
            Outcome::Report(report) => (0, report.json),
            Outcome::Exit(code, report) => (code, report.json),
        }
    }

    /// What a pane shows, as one captured segment.
    fn shows(text: &str) -> Vec<CaptureSegment> {
        vec![CaptureSegment {
            size: WinSize {
                cols: 80,
                rows: 24,
                cell_w: 8,
                cell_h: 16,
            },
            bytes: text.replace('\n', "\r\n").into_bytes(),
        }]
    }

    /// Pane 52 runs `agent` as far as the server's process detection can tell;
    /// no hook has reported from it.
    fn backend_running(agent: CLIAgent) -> MockBackend {
        let mut backend = backend();
        backend.machine.panes[1].agent = Some(hitty_core::core::machine::AgentFacts {
            agent,
            session_id: None,
            launch_argv: None,
            status: None,
            restore_pending: false,
            unstarted: false,
        });
        backend
    }

    const CODEX_READY: &str = "›\n  ? for shortcuts\n";
    const CODEX_APPROVAL: &str = "›\nallow command?\n";

    fn codex(status: AgentStatus, turns: u64) -> PaneAgentState {
        PaneAgentState {
            agent: Some(CLIAgent::Codex),
            ..claude(status, turns, None)
        }
    }

    #[test]
    fn nothing_is_typed_over_a_prompt_only_the_screen_shows() {
        let mut backend = backend();
        backend.capture_segments = shows(CODEX_APPROVAL);
        script(&mut backend, vec![vec![codex(AgentStatus::Working, 3)]]);
        let err = run(&["ask", "right", "hello"], &mut backend)
            .unwrap_err()
            .to_string();
        assert!(err.contains("waiting on its user"), "{err}");
        assert!(backend.sent.is_empty());
    }

    #[test]
    fn a_resized_permission_screen_is_not_mistaken_for_an_idle_agent() {
        for bytes in [Vec::new(), b"\x1b[?25h".to_vec()] {
            let mut backend = backend_running(CLIAgent::Cursor);
            backend.capture_segments = shows("\x1b[?1049hAllow write? (y) (enter)");
            backend.capture_segments.push(CaptureSegment {
                size: WinSize {
                    cols: 60,
                    rows: 30,
                    cell_w: 8,
                    cell_h: 16,
                },
                bytes,
            });
            script(&mut backend, vec![vec![]]);
            let err = run(&["ask", "cursor", "review this", "--no-wait"], &mut backend)
                .unwrap_err()
                .to_string();
            assert!(err.contains("waiting on its user"), "{err}");
            assert!(backend.sent.is_empty(), "resize must not erase the blocker");
        }
    }

    #[test]
    fn a_full_repaint_after_resize_retires_the_old_permission_screen() {
        for (mode, clear) in [("\x1b[?1049h", "\x1b[2J"), ("", "\x1b[2J\x1b[3J")] {
            let mut backend = backend_running(CLIAgent::Cursor);
            backend.capture_segments = shows(&format!("{mode}Allow write? (y) (enter)"));
            backend.capture_segments.push(CaptureSegment {
                size: WinSize {
                    cols: 60,
                    rows: 30,
                    cell_w: 8,
                    cell_h: 16,
                },
                bytes: format!("{clear}\x1b[HReady for the next message\r\n").into_bytes(),
            });
            script(&mut backend, vec![vec![]]);
            let error =
                run(&["ask", "cursor", "review this", "--no-wait"], &mut backend).unwrap_err();
            assert!(error.to_string().contains("does not support correlated"));
            assert!(backend.sent.is_empty());
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_primary_permission_below_the_cursor_survives_conpty_shrinking() {
        let mut backend = backend_running(CLIAgent::Cursor);
        backend.capture_segments =
            shows("\x1b[3;1HPrompt\x1b[4;1HAllow write? (y) (enter)\x1b[3;1H");
        backend.capture_segments.push(CaptureSegment {
            size: WinSize {
                cols: 80,
                rows: 2,
                cell_w: 8,
                cell_h: 16,
            },
            bytes: Vec::new(),
        });
        script(&mut backend, vec![vec![]]);
        let err = run(&["ask", "cursor", "review this", "--no-wait"], &mut backend)
            .unwrap_err()
            .to_string();
        assert!(err.contains("waiting on its user"), "{err}");
        assert!(backend.sent.is_empty());
    }

    /// The survey says what the refusal would.
    #[test]
    fn peers_shows_a_prompt_only_the_screen_shows() {
        let mut backend = backend();
        backend.capture_segments = shows(CODEX_APPROVAL);
        script(&mut backend, vec![vec![codex(AgentStatus::Working, 3)]]);
        let Outcome::Report(report) = run(&["peers"], &mut backend).unwrap() else {
            panic!("peers reports");
        };
        assert_eq!(report.json["peers"][0]["status"], "waiting");
    }

    #[test]
    fn wait_reports_the_same_permission_screen_as_peers() {
        let mut backend = backend();
        backend.capture_segments = shows(CODEX_APPROVAL);
        script(&mut backend, vec![vec![codex(AgentStatus::Working, 3)]]);
        let (code, result) = json_of(
            run(
                &["wait", "%52", "--until", "waiting", "--timeout", "0"],
                &mut backend,
            )
            .unwrap(),
        );
        assert_eq!(code, 0);
        assert_eq!(result["status"], "waiting");
    }

    #[test]
    fn wait_reports_the_same_permission_title_as_peers_with_stale_done_hooks() {
        let mut backend = backend();
        backend.machine.panes[1].osc_title = Some("Action Required".into());
        backend.capture_segments = shows(CODEX_READY);
        script(
            &mut backend,
            vec![
                vec![codex(AgentStatus::Done, 3)],
                vec![codex(AgentStatus::Done, 3)],
                vec![codex(AgentStatus::Done, 3)],
            ],
        );
        let (code, peers) = json_of(run(&["peers"], &mut backend).unwrap());
        assert_eq!(code, 0);
        assert_eq!(peers["peers"][0]["status"], "waiting");

        let (_, agents) = json_of(run(&["agents"], &mut backend).unwrap());
        assert_eq!(agents["agents"][0]["status"], "waiting");
        assert_eq!(agents["agents"][0]["state"]["status"], "done");

        let (code, waited) = json_of(
            run(
                &["wait", "%52", "--until", "waiting", "--timeout", "0"],
                &mut backend,
            )
            .unwrap(),
        );
        assert_eq!(code, 0, "the current title must override stale Done hooks");
        assert_eq!(waited["status"], peers["peers"][0]["status"]);
        assert_eq!(waited["matched"], true);
    }

    #[test]
    fn nothing_is_typed_into_an_agent_that_is_busy_or_waiting_on_its_user() {
        for (status, needle) in [
            (AgentStatus::Working, "in the middle of a turn"),
            (AgentStatus::Waiting, "waiting on its user"),
        ] {
            let mut backend = backend();
            script(&mut backend, vec![vec![claude(status, 1, None)]]);
            let err = run(&["ask", "right", "hello"], &mut backend)
                .unwrap_err()
                .to_string();
            assert!(err.contains(needle), "{err}");
            assert!(backend.sent.is_empty(), "{status:?}: nothing may be sent");
        }
    }

    #[test]
    fn ask_refuses_a_pane_with_no_agent_reporting_and_its_own_pane() {
        let mut backend = backend();
        script(&mut backend, vec![vec![]]);
        let err = run(&["ask", "right", "hello"], &mut backend)
            .unwrap_err()
            .to_string();
        assert!(err.contains("nothing says what pane %52 is doing"), "{err}");
        assert!(err.contains("hitty send"), "the other tool is named: {err}");

        let mut backend = self::backend();
        script(&mut backend, vec![vec![codex_caller()]]);
        let err = run(&["ask", "%47", "hello"], &mut backend)
            .unwrap_err()
            .to_string();
        assert!(err.contains("is this pane"), "{err}");
        assert!(backend.sent.is_empty());
    }

    #[test]
    fn peers_says_who_is_where_and_what_they_are_doing() {
        let mut backend = backend();
        script(
            &mut backend,
            vec![vec![codex_caller(), claude(AgentStatus::Done, 3, None)]],
        );
        let outcome = run(&["peers"], &mut backend).unwrap();
        let Outcome::Report(report) = outcome else {
            panic!("peers reports");
        };
        assert_eq!(report.json["pane"], 47);
        assert_eq!(
            report.json["peers"],
            json!([{
                "pane": 52, "direction": "right", "same_tab": true, "tab": 1,
                "agent": "claude", "status": "done", "title": null, "cwd": null,
                "runtime": {"engine": "native"},
            }])
        );
        let row = report.human.lines().nth(1).unwrap();
        assert_eq!(
            row.split_whitespace().collect::<Vec<_>>(),
            ["%52", "right", "claude", "done", "-"]
        );
    }

    #[test]
    fn peers_exposes_actual_core_identity_without_conversation_hooks() {
        let mut backend = backend_running(CLIAgent::QoderCLI);
        script(&mut backend, vec![vec![]]);
        for (pane, terminal) in backend.machine.panes.iter_mut().zip(["t1", "t7"]) {
            pane.runtime = hitty_core::daemon::protocol::PaneRuntime {
                engine: "herdr-core".into(),
                terminal: Some(terminal.into()),
                owner: Some("preview".into()),
                connection: Some("connected".into()),
                fallback_reason: None,
            };
        }
        let (_, result) = json_of(run(&["peers"], &mut backend).unwrap());
        assert_eq!(result["runtime"]["terminal"], "t1");
        assert_eq!(result["peers"][0]["runtime"]["terminal"], "t7");
        assert_eq!(result["peers"][0]["runtime"]["engine"], "herdr-core");
        assert_eq!(result["peers"][0]["runtime"]["connection"], "connected");
        assert_eq!(result["peers"][0]["direction"], "right");
        assert!(backend.sent.is_empty());
    }

    #[test]
    fn ended_requests_keep_the_failure_reason_without_resume_instructions() {
        let mut request = RequestResult {
            pane: 52,
            request_id: "request-52".into(),
            session_id: "session-52".into(),
            agent: "codex".into(),
            terminal: Some("t7".into()),
            status: "rejected".into(),
            delivery: "rejected".into(),
            prompt_accepted: false,
            turn_id: None,
            reply: None,
            reason: Some("t7 is done, not idle; nothing was typed".into()),
            message: None,
        };
        let outcome = report_request(request.clone(), false).unwrap();
        let Outcome::Exit(1, report) = outcome else {
            panic!("rejected request fails")
        };
        assert_eq!(report.json["reason"], request.reason.as_deref().unwrap());
        assert!(report.json.get("resume").is_none());
        assert!(report.human.starts_with("pane %52: rejected:"));
        assert!(!report.human.contains("Continue with"));
        request.status = "sending".into();
        request.delivery = "pending".into();
        request.reason = None;
        let (code, result) = json_of(report_request(request, true).unwrap());
        assert_eq!(code, 124);
        assert_eq!(
            result["resume"],
            "hitty wait %52 --request request-52 --json"
        );
    }
}
