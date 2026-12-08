//! Request identities and complete replies belong to the pane daemon. A core
//! wait is a wake-up signal, never evidence of which prompt an answer belongs to.

use std::collections::VecDeque;
use std::io;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use serde::{Deserialize, Serialize};

use crate::core::cli_agent::{AgentEvent, AgentEventKind};

pub const MAX_REPLY_BYTES: usize = 1024 * 1024;
const MAX_REQUESTS: usize = 16;

pub fn new_request_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestResult {
    pub pane: u64,
    pub request_id: String,
    pub session_id: String,
    pub agent: String,
    pub terminal: Option<String>,
    pub status: String,
    pub delivery: String,
    pub prompt_accepted: bool,
    pub turn_id: Option<String>,
    pub reply: Option<String>,
    pub reason: Option<String>,
    pub message: Option<String>,
}

impl RequestResult {
    pub fn finished(&self) -> bool {
        matches!(
            self.status.as_str(),
            "answered"
                | "missing_reply"
                | "oversized_reply"
                | "uncorrelated_reply"
                | "replaced"
                | "superseded"
                | "exited"
                | "rejected"
                | "core_error"
                | "core_cleared"
        )
    }

    pub fn resumable(&self) -> bool {
        !self.finished() || matches!(self.status.as_str(), "core_error" | "core_cleared")
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromptSendResult {
    pub pane: u64,
    pub engine: String,
    pub terminal: Option<String>,
    pub status: Option<String>,
    pub turn: Option<u64>,
    pub started: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromptWaitResult {
    pub pane: u64,
    pub engine: String,
    pub terminal: Option<String>,
    pub ended: bool,
    pub reason: Option<String>,
    pub status: Option<String>,
    pub turn: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HcWorkerInfo {
    pub terminal: String,
    pub name: Option<String>,
    pub parent: Option<String>,
    pub parent_pane: Option<u64>,
    pub pane: Option<u64>,
    pub visible: bool,
    pub state: String,
    pub status: Option<String>,
    pub app: Option<String>,
    pub cwd: String,
    pub pid: Option<u32>,
    pub argv: Vec<String>,
    pub template: Option<String>,
    pub die_with_parent: bool,
    pub turn: Option<u64>,
    pub live_dependent_children: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HcWorkerShowResult {
    pub pane: u64,
    pub workspace: String,
    pub tab: String,
    pub already_visible: bool,
    pub worker: HcWorkerInfo,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HcWorkerParkResult {
    pub pane: u64,
    pub parked: bool,
    pub worker: HcWorkerInfo,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HcWorkerEndResult {
    pub terminal: String,
    pub name: Option<String>,
    pub ended: bool,
    pub detached_pane: Option<u64>,
    pub affected_children: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Requests {
    records: VecDeque<RequestResult>,
    active: Option<String>,
    session_id: Option<String>,
    prompt: Option<String>,
    turn_id: Option<String>,
    pending_send: Option<(String, Arc<AtomicBool>)>,
}

pub(crate) enum Delivery {
    Delivered,
    Cancelled,
    Rejected(String),
    Uncertain(String),
}

impl Requests {
    pub(crate) fn begin(&mut self, result: RequestResult) -> io::Result<()> {
        if self
            .records
            .iter()
            .any(|r| r.request_id == result.request_id)
        {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "request already exists; resume it with wait --request, never resend",
            ));
        }
        if self.pending_send.is_some()
            || self
                .records
                .iter()
                .any(|r| !r.finished() || matches!(r.delivery.as_str(), "pending" | "uncertain"))
        {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "this pane has an outstanding collaboration request; resume it before sending again",
            ));
        }
        while self.records.len() >= MAX_REQUESTS {
            self.records.pop_front();
        }
        self.records.push_back(result);
        Ok(())
    }

    pub(crate) fn get(&self, id: &str) -> io::Result<RequestResult> {
        self.records.iter().find(|r| r.request_id == id).cloned().ok_or_else(||
            io::Error::new(io::ErrorKind::NotFound,
                "unknown or expired request; it may predate this daemon; do not resend automatically"))
    }

    pub(crate) fn delivery(&mut self, id: &str, result: Delivery) {
        if self
            .pending_send
            .as_ref()
            .is_some_and(|(request, _)| request == id)
        {
            self.pending_send = None;
        }
        if let Some(record) = self.records.iter_mut().find(|r| r.request_id == id) {
            let finished = record.finished();
            match result {
                Delivery::Delivered => {
                    record.delivery = "delivered".into();
                    if !record.prompt_accepted && !finished && record.status != "waiting" {
                        record.status = "delivered".into();
                    }
                }
                Delivery::Cancelled => {
                    record.delivery = "cancelled".into();
                    if !finished {
                        record.status = "rejected".into();
                    }
                    record.message =
                        Some("send cancelled before typing; nothing was submitted".into());
                }
                Delivery::Rejected(error) => {
                    record.delivery = "rejected".into();
                    if !finished {
                        record.status = "rejected".into();
                    }
                    record.message = Some(error);
                }
                Delivery::Uncertain(error) => {
                    if !record.prompt_accepted {
                        record.delivery = "uncertain".into();
                    }
                    if !record.prompt_accepted && !finished && record.status != "waiting" {
                        record.status = "delivery_uncertain".into();
                    }
                    record.message = Some(error);
                }
            }
        }
    }

    pub(crate) fn ended(&mut self, status: &str) {
        self.cancel_pending();
        for record in &mut self.records {
            if !record.finished() {
                record.status = status.into();
            }
        }
        self.active = None;
        self.session_id = None;
        self.prompt = None;
        self.turn_id = None;
    }

    pub(crate) fn sending(&mut self, request: String, cancelled: Arc<AtomicBool>) {
        self.pending_send = Some((request, cancelled));
    }

    pub(crate) fn screen_blocked(&mut self, id: &str, session: &str) -> io::Result<RequestResult> {
        let record = self
            .records
            .iter_mut()
            .find(|r| r.request_id == id)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    "unknown or expired collaboration request",
                )
            })?;
        if record.session_id != session {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "screen observation belongs to another Agent conversation",
            ));
        }
        if !record.finished() {
            record.status = "waiting".into();
            record.reason = Some("screen_blocked".into());
            record.message = Some("the Agent screen needs human input".into());
            if let Some((request, cancelled)) = &self.pending_send {
                if request == id {
                    cancelled.store(true, Ordering::SeqCst);
                }
            }
        }
        // Only the original delivery worker can say cancelled, delivered or
        // uncertain. An observation is never proof that no bytes were typed.
        Ok(record.clone())
    }

    fn cancel_pending(&self) {
        if let Some((_, cancelled)) = &self.pending_send {
            cancelled.store(true, Ordering::SeqCst);
        }
    }

    pub(crate) fn session(&mut self, session_id: Option<&str>) {
        if self.session_id.as_deref() != session_id {
            self.session_id = session_id.map(str::to_owned);
            self.prompt = None;
            self.turn_id = None;
        }
        if self
            .records
            .iter()
            .any(|r| !r.finished() && session_id != Some(r.session_id.as_str()))
        {
            self.cancel_pending();
        }
        for record in &mut self.records {
            if session_id != Some(record.session_id.as_str()) && !record.finished() {
                record.status = "replaced".into();
            }
        }
        if self.active.as_ref().is_some_and(|id| {
            self.records
                .iter()
                .any(|r| &r.request_id == id && session_id != Some(r.session_id.as_str()))
        }) {
            self.active = None;
            self.turn_id = None;
        }
    }

    pub(crate) fn accepts(&self, event: &AgentEvent) -> bool {
        if event.kind != AgentEventKind::Stop {
            return true;
        }
        if event
            .turn_id
            .as_ref()
            .zip(self.turn_id.as_ref())
            .is_some_and(|(a, b)| a != b)
        {
            return false;
        }
        // Claude has no turn ID, and a delayed completion can belong to a
        // human prompt as well as an older ask. Reject known foreign turns
        // before they mutate the Agent state or publish idle to the core.
        if event
            .prompt
            .as_ref()
            .zip(self.prompt.as_ref())
            .is_some_and(|(a, b)| a != b)
        {
            return false;
        }
        if let Some(active) = &self.active {
            if event
                .prompt
                .as_deref()
                .and_then(request_in_prompt)
                .is_some_and(|id| id != active)
            {
                return false;
            }
        }
        true
    }

    pub(crate) fn event(&mut self, event: &AgentEvent) {
        match event.kind {
            AgentEventKind::SessionStart => {
                self.session(event.session_id.as_deref());
            }
            AgentEventKind::SessionEnd => self.ended("exited"),
            AgentEventKind::PromptSubmit => {
                self.session(event.session_id.as_deref());
                let accepted = event.prompt.as_deref().and_then(request_in_prompt);
                if let Some(previous) = &self.active {
                    if let Some(record) =
                        self.records.iter_mut().find(|r| &r.request_id == previous)
                    {
                        if !record.finished() && accepted != Some(previous.as_str()) {
                            record.status = "superseded".into();
                        }
                    }
                }
                self.active = None;
                self.prompt = event.prompt.clone();
                self.turn_id = event.turn_id.clone();
                if let Some(record) = self.records.iter_mut().find(|r| {
                    Some(r.request_id.as_str()) == accepted
                        && event.session_id.as_deref() == Some(r.session_id.as_str())
                        && !r.finished()
                }) {
                    record.prompt_accepted = true;
                    record.delivery = "delivered".into();
                    record.turn_id = event.turn_id.clone();
                    record.status = "working".into();
                    self.active = Some(record.request_id.clone());
                }
            }
            _ => {
                if matches!(
                    event.kind,
                    AgentEventKind::PermissionRequest | AgentEventKind::QuestionAsked
                ) {
                    self.cancel_pending();
                }
                let Some(record) = self.records.iter_mut().find(|r| {
                    Some(&r.request_id) == self.active.as_ref()
                        && event.session_id.as_deref() == Some(r.session_id.as_str())
                }) else {
                    return;
                };
                match event.kind {
                    AgentEventKind::Stop => {
                        // A duplicate completion can fill missing text, never
                        // replace an answer that has already been returned.
                        if record.status == "answered" {
                            return;
                        }
                        let correlated = event
                            .turn_id
                            .as_ref()
                            .zip(record.turn_id.as_ref())
                            .is_some_and(|(a, b)| a == b)
                            || event.prompt.as_deref().and_then(request_in_prompt)
                                == Some(record.request_id.as_str());
                        if !correlated {
                            record.status = "uncorrelated_reply".into();
                        } else if event.reply_error.as_deref() == Some("oversized_reply")
                            || event
                                .reply
                                .as_ref()
                                .is_some_and(|r| r.len() > MAX_REPLY_BYTES)
                        {
                            record.status = "oversized_reply".into();
                        } else if let Some(reply) = &event.reply {
                            record.status = "answered".into();
                            record.reply = Some(reply.clone());
                        } else {
                            record.status = "missing_reply".into();
                        }
                    }
                    AgentEventKind::PermissionRequest | AgentEventKind::QuestionAsked => {
                        if !record.finished() {
                            record.status = "waiting".into();
                            record.message = event.message.clone();
                        }
                    }
                    AgentEventKind::Notification => {
                        if record.status == "working" {
                            record.status = "waiting".into();
                            record.message = event.message.clone();
                        }
                    }
                    AgentEventKind::ToolComplete => {
                        if record.status == "waiting" {
                            record.status = "working".into();
                        }
                    }
                    _ => {}
                }
            }
        }
    }
}

pub(crate) fn request_in_prompt(prompt: &str) -> Option<&str> {
    let first = prompt.lines().next()?;
    if !first.starts_with("[hitty ask ") {
        return None;
    }
    let id = first
        .split_once("request=")?
        .1
        .split([';', ',', ' ', ']'])
        .next()?;
    uuid::Uuid::parse_str(id).ok()?;
    Some(id)
}
