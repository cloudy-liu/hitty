use std::collections::HashMap;
use std::io::Write;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};

use crate::daemon::pane::DaemonPane;
use crate::daemon::protocol::{ClientMsg, DaemonMsg, DaemonVersion, RemoteKind};
use crate::daemon::ssh::SshConnection;
use crate::daemon::transport::{self, Stream};

struct Registry {
    panes: Arc<Mutex<HashMap<u64, Arc<DaemonPane>>>>,
    next_id: AtomicU64,
    lifecycle: Mutex<()>,
}

impl Registry {
    fn new() -> Self {
        Self {
            panes: Arc::new(Mutex::new(HashMap::new())),
            next_id: AtomicU64::new(1),
            lifecycle: Mutex::new(()),
        }
    }

    fn alloc_id(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::Relaxed)
    }

    /// Resume naming panes where the previous image left off.
    ///
    /// Reusing a number would be worse than skipping one: a client that
    /// reconnects after a handoff is still holding the old ids, and an `Attach`
    /// for one of them has to find the pane it means or nothing at all.
    fn claim_ids_past(&self, next: u64) {
        self.next_id.fetch_max(next, Ordering::Relaxed);
    }

    fn seed_ids_past(&self, machine: &crate::core::machine::Machine) {
        let max = machine
            .panes
            .iter()
            .map(|p| p.id)
            .chain(
                machine
                    .workspaces
                    .iter()
                    .flat_map(|w| w.tabs.iter())
                    .flat_map(|t| t.root.pane_ids()),
            )
            .max()
            .unwrap_or(0);
        let next = max.saturating_add(1);
        let before = self.next_id.fetch_max(next, Ordering::Relaxed);
        if next > before {
            log::info!("pane ids start at {next} (the tree names panes up to {max})");
        }
    }

    fn insert(&self, pane: Arc<DaemonPane>) {
        self.panes.lock().unwrap().insert(pane.id, pane);
    }

    fn get(&self, id: u64) -> Option<Arc<DaemonPane>> {
        self.panes.lock().unwrap().get(&id).cloned()
    }

    fn remove(&self, id: u64) -> Option<Arc<DaemonPane>> {
        self.panes.lock().unwrap().remove(&id)
    }

    fn drain_and_kill(&self) {
        let panes: Vec<Arc<DaemonPane>> = {
            let mut guard = self.panes.lock().unwrap();
            guard.drain().map(|(_, p)| p).collect()
        };
        for pane in panes {
            pane.shutdown();
        }
    }

    fn all(&self) -> Vec<Arc<DaemonPane>> {
        self.panes.lock().unwrap().values().cloned().collect()
    }

    fn list(&self) -> Vec<crate::daemon::protocol::PaneInfo> {
        self.panes
            .lock()
            .unwrap()
            .values()
            .map(|p| p.info())
            .collect()
    }

    fn pane_by_terminal_map(&self) -> HashMap<String, u64> {
        self.panes
            .lock()
            .unwrap()
            .values()
            .filter_map(|p| {
                let addr = p.hc_terminal_address()?;
                p.info().alive.then_some((addr, p.id))
            })
            .collect()
    }

    fn live_pane_by_terminal(&self, address: &str) -> Option<Arc<DaemonPane>> {
        self.panes
            .lock()
            .unwrap()
            .values()
            .find(|p| {
                p.hc_terminal_address().as_deref() == Some(address)
                    && p.is_hc_worker_view()
                    && p.info().alive
            })
            .cloned()
    }
}

fn require_existing_hc_core() -> std::io::Result<Arc<crate::daemon::hc::Core>> {
    crate::daemon::hc::existing_core()
        .map_err(std::io::Error::other)?
        .ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "no herdr-core session is active on this server",
            )
        })
}

fn parse_worker_pane_target(
    target: &str,
    all: &[crate::daemon::hc::Terminal],
    owner: &str,
) -> Option<u64> {
    if let Some(raw) = target.strip_prefix('%') {
        return raw.parse::<u64>().ok();
    }
    if target.bytes().all(|b| b.is_ascii_digit())
        && resolve_worker_terminal(all, owner, target, true).is_err()
    {
        return target.parse::<u64>().ok();
    }
    None
}

fn resolve_worker_terminal(
    all: &[crate::daemon::hc::Terminal],
    owner: &str,
    target: &str,
    prefer_live: bool,
) -> std::io::Result<crate::daemon::hc::Terminal> {
    use crate::daemon::hc::{LABEL_PANE, Terminal, is_owned_terminal};

    if let Some(by_addr) = all.iter().find(|t| t.address == target) {
        if by_addr.labels.get(LABEL_PANE).is_some() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!(
                    "terminal {} is a primary Hitty pane, not a background worker",
                    by_addr.address
                ),
            ));
        }
        if !is_owned_terminal(by_addr, all, owner) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                format!(
                    "terminal {} does not belong to this Hitty profile",
                    by_addr.address
                ),
            ));
        }
        return Ok(by_addr.clone());
    }

    let matches: Vec<&Terminal> = all
        .iter()
        .filter(|t| t.name.as_deref() == Some(target))
        .collect();
    if matches.is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("no owned background worker matches '{target}'"),
        ));
    }
    let owned: Vec<&Terminal> = matches
        .iter()
        .copied()
        .filter(|t| t.labels.get(LABEL_PANE).is_none() && is_owned_terminal(t, all, owner))
        .collect();
    if owned.is_empty() {
        let is_primary = matches
            .iter()
            .any(|t| t.labels.get(LABEL_PANE).is_some() && is_owned_terminal(t, all, owner));
        return Err(std::io::Error::new(
            if is_primary {
                std::io::ErrorKind::InvalidInput
            } else {
                std::io::ErrorKind::PermissionDenied
            },
            if is_primary {
                format!("'{target}' names a primary Hitty pane, not a background worker")
            } else {
                format!("worker '{target}' does not belong to this Hitty profile")
            },
        ));
    }
    let live: Vec<&Terminal> = owned
        .iter()
        .copied()
        .filter(|t| t.state == "live")
        .collect();
    let pool = if (prefer_live || owned.len() > 1) && !live.is_empty() {
        &live
    } else {
        &owned
    };
    if pool.len() > 1 {
        let candidates: Vec<&str> = pool.iter().map(|t| t.address.as_str()).collect();
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!(
                "worker name '{target}' is ambiguous across {}",
                candidates.join(", ")
            ),
        ));
    }
    Ok(pool[0].clone())
}

fn worker_info_for(
    all: &[crate::daemon::hc::Terminal],
    owner: &str,
    pane_by_terminal: &HashMap<String, u64>,
    address: &str,
) -> std::io::Result<crate::daemon::collaboration::HcWorkerInfo> {
    crate::daemon::hc::collect_owned_workers(all, owner, pane_by_terminal, true)
        .into_iter()
        .find(|w| w.terminal == address)
        .ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("owned worker {address} is no longer listed"),
            )
        })
}

fn reaper_callback(registry: &Registry, id: u64) -> impl FnOnce() + Send + 'static {
    let panes = registry.panes.clone();
    move || {
        std::thread::Builder::new()
            .name("hitty-daemon-pane-reap".to_string())
            .spawn(move || {
                panes.lock().unwrap().remove(&id);
            })
            .ok();
    }
}

impl crate::host::server::PaneDirectory for Registry {
    fn supports_collaboration(&self) -> bool {
        true
    }

    fn supports_screen_block(&self) -> bool {
        true
    }

    fn supports_prompt(&self) -> bool {
        true
    }

    fn supports_hc_workers(&self) -> bool {
        true
    }

    fn hc_workers(
        &self,
        include_finished: bool,
    ) -> std::io::Result<Vec<crate::daemon::collaboration::HcWorkerInfo>> {
        let Some(core) = crate::daemon::hc::existing_core().map_err(std::io::Error::other)? else {
            return Ok(Vec::new());
        };
        let all = core.list_all(true).map_err(std::io::Error::other)?;
        let owner = crate::daemon::hc::owner_key();
        let pane_by_terminal = self.pane_by_terminal_map();
        Ok(crate::daemon::hc::collect_owned_workers(
            &all,
            &owner,
            &pane_by_terminal,
            include_finished,
        ))
    }

    fn attach_hc_worker(
        &self,
        target: &str,
    ) -> std::io::Result<(u64, crate::daemon::collaboration::HcWorkerInfo, bool)> {
        let core = require_existing_hc_core()?;
        let all = core.list_all(true).map_err(std::io::Error::other)?;
        let owner = crate::daemon::hc::owner_key();
        let terminal = resolve_worker_terminal(&all, &owner, target, true)?;
        if terminal.state != "live" {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!(
                    "hc worker {} has finished and cannot be shown",
                    terminal.address
                ),
            ));
        }

        let _lifecycle = self.lifecycle.lock().unwrap();
        if let Some(existing) = self.live_pane_by_terminal(&terminal.address) {
            let pane_by_terminal = self.pane_by_terminal_map();
            let info = worker_info_for(&all, &owner, &pane_by_terminal, &terminal.address)?;
            return Ok((existing.id, info, true));
        }

        let id = self.alloc_id();
        let pane = DaemonPane::attach_hc_worker(
            id,
            core,
            owner.clone(),
            terminal.clone(),
            reaper_callback(self, id),
        )
        .map_err(std::io::Error::other)?;
        self.insert(pane);
        let pane_by_terminal = self.pane_by_terminal_map();
        let info = worker_info_for(&all, &owner, &pane_by_terminal, &terminal.address)?;
        Ok((id, info, false))
    }

    fn detach_hc_worker_pane(&self, pane: u64) {
        if let Some(pane_ref) = self.remove(pane) {
            pane_ref.shutdown();
            crate::daemon::scrollback::forget(pane);
        }
    }

    fn park_hc_worker(
        &self,
        target: &str,
    ) -> std::io::Result<(u64, crate::daemon::collaboration::HcWorkerInfo)> {
        let core = require_existing_hc_core()?;
        let all = core.list_all(true).map_err(std::io::Error::other)?;
        let owner = crate::daemon::hc::owner_key();

        let _lifecycle = self.lifecycle.lock().unwrap();
        let pane_ref = if let Some(pane_id) = parse_worker_pane_target(target, &all, &owner) {
            let pane = self.get(pane_id).ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    format!("no visible pane %{pane_id}"),
                )
            })?;
            if !pane.is_hc_worker_view() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    format!("pane %{pane_id} is a primary pane, not a background worker view"),
                ));
            }
            pane
        } else {
            let terminal = resolve_worker_terminal(&all, &owner, target, true)?;
            self.live_pane_by_terminal(&terminal.address)
                .ok_or_else(|| {
                    std::io::Error::new(
                        std::io::ErrorKind::InvalidInput,
                        format!(
                            "hc worker {} is not currently shown in a pane",
                            terminal.address
                        ),
                    )
                })?
        };

        let pane_id = pane_ref.id;
        let address = pane_ref
            .hc_terminal_address()
            .ok_or_else(|| std::io::Error::other("worker view has no hc terminal address"))?;
        drop(pane_ref);
        self.detach_hc_worker_pane(pane_id);
        drop(_lifecycle);

        let all_after = core.list_all(true).map_err(std::io::Error::other)?;
        let pane_by_terminal = self.pane_by_terminal_map();
        let info = worker_info_for(&all_after, &owner, &pane_by_terminal, &address)?;
        Ok((pane_id, info))
    }

    fn end_hc_worker(
        &self,
        target: &str,
        force: bool,
    ) -> std::io::Result<crate::daemon::collaboration::HcWorkerEndResult> {
        let core = require_existing_hc_core()?;
        let all = core.list_all(true).map_err(std::io::Error::other)?;
        let owner = crate::daemon::hc::owner_key();

        let terminal = if let Some(raw) = target.strip_prefix('%') {
            let pane_id = raw.parse::<u64>().map_err(|_| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    format!("invalid pane address '{target}'"),
                )
            })?;
            let pane = self.get(pane_id).ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    format!("no visible pane %{pane_id}"),
                )
            })?;
            if !pane.is_hc_worker_view() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    format!(
                        "pane %{pane_id} is a primary pane; close it with `hitty pane close` instead"
                    ),
                ));
            }
            let addr = pane
                .hc_terminal_address()
                .ok_or_else(|| std::io::Error::other("worker view has no hc terminal address"))?;
            resolve_worker_terminal(&all, &owner, &addr, false)?
        } else {
            resolve_worker_terminal(&all, &owner, target, false)?
        };

        let affected = crate::daemon::hc::live_dependent_children(&terminal.address, &all);
        if !affected.is_empty() && !force {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!(
                    "ending {} will also terminate {} live dependent child terminal(s): {}; re-run with --force to end them",
                    terminal.address,
                    affected.len(),
                    affected.join(", ")
                ),
            ));
        }

        let _lifecycle = self.lifecycle.lock().unwrap();
        let detached_pane = self.live_pane_by_terminal(&terminal.address).map(|pane| {
            let id = pane.id;
            drop(pane);
            self.detach_hc_worker_pane(id);
            id
        });
        for child_addr in &affected {
            if let Some(child_pane) = self.live_pane_by_terminal(child_addr) {
                let id = child_pane.id;
                drop(child_pane);
                self.detach_hc_worker_pane(id);
            }
        }

        if terminal.state == "live"
            && let Err(err) = core.kill(&terminal.address)
            && !crate::daemon::hc::gone(&err)
        {
            return Err(std::io::Error::other(err));
        }
        if let Err(err) = core.remove(&terminal.address)
            && !crate::daemon::hc::gone(&err)
        {
            return Err(std::io::Error::other(err));
        }

        Ok(crate::daemon::collaboration::HcWorkerEndResult {
            terminal: terminal.address,
            name: terminal.name,
            ended: true,
            detached_pane,
            affected_children: affected,
        })
    }

    fn agent_send(
        &self,
        pane: u64,
        request: String,
        session: String,
        text: String,
    ) -> std::io::Result<crate::daemon::collaboration::RequestResult> {
        self.get(pane)
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "pane not found"))?
            .collaboration_send(request, session, text)
    }

    fn agent_wait(
        &self,
        pane: u64,
        request: &str,
        timeout_ms: u64,
    ) -> std::io::Result<crate::daemon::collaboration::RequestResult> {
        self.get(pane)
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "pane not found"))?
            .collaboration_wait(request, timeout_ms)
    }

    fn agent_screen_blocked(
        &self,
        pane: u64,
        request: &str,
        session: &str,
    ) -> std::io::Result<crate::daemon::collaboration::RequestResult> {
        self.get(pane)
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "pane not found"))?
            .collaboration_screen_blocked(request, session)
    }

    fn agent_prompt(
        &self,
        pane: u64,
        text: String,
        caller: String,
    ) -> std::io::Result<crate::daemon::collaboration::PromptSendResult> {
        self.get(pane)
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "pane not found"))?
            .agent_prompt(text, caller)
    }

    fn agent_prompt_wait(
        &self,
        pane: u64,
        caller: String,
        timeout_ms: u64,
    ) -> std::io::Result<crate::daemon::collaboration::PromptWaitResult> {
        self.get(pane)
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "pane not found"))?
            .agent_prompt_wait(caller, timeout_ms)
    }

    fn pane_count(&self) -> u64 {
        self.panes.lock().unwrap().len() as u64
    }

    fn panes(&self) -> Vec<crate::daemon::protocol::PaneInfo> {
        self.list()
    }

    fn agent_states(&self) -> Vec<crate::daemon::control::PaneAgentState> {
        let panes: Vec<Arc<DaemonPane>> = self.panes.lock().unwrap().values().cloned().collect();
        let mut states: Vec<_> = panes.iter().filter_map(|p| p.agent_state()).collect();
        states.sort_by_key(|s| s.pane_id);
        states
    }

    fn recent_pane_activity(
        &self,
        pane: u64,
    ) -> Option<(Option<crate::core::machine::AgentActivity>, Option<u64>)> {
        self.get(pane)?.recent_activity()
    }

    fn managed_ssh(&self, pane: u64) -> Option<crate::daemon::protocol::ManagedSshPane> {
        self.get(pane)?.managed_ssh()
    }

    fn remember_screen_activity(&self, pane: u64, activity: crate::core::machine::AgentActivity) {
        if let Some(pane) = self.get(pane) {
            pane.remember_screen_activity(activity);
        }
    }
}

/// Local hooks have a process owner. A shared Codex server needs session routing.
fn report_agent_event(registry: &Registry, named: u64, pid: u32, body: &str) -> Result<(), String> {
    let event = crate::core::cli_agent::parse_agent_event_body(body.as_bytes())
        .ok_or_else(|| "not an agent event".to_string())?;
    if event.agent == Some(crate::core::cli_agent::CLIAgent::Codex) {
        if let Some(pane) = registry.get(named)
            && pane.owns_codex_hook(pid)
        {
            return pane.apply_reported_agent_event(body);
        }
        let panes = registry.all();
        let candidates: Vec<_> = panes.iter().map(|pane| pane.codex_candidate()).collect();
        if let Some(target) = crate::daemon::pane::codex_report_target(&candidates, &event)
            && let Some(pane) = panes.into_iter().find(|pane| pane.id == target)
        {
            return pane.apply_reported_agent_event(body);
        }
        // Acknowledge unresolved Codex hooks without applying them. Returning
        // an error would replay them into the app-server's inherited terminal.
        return Ok(());
    }
    registry
        .get(named)
        .ok_or_else(|| format!("no such pane {named}"))?
        .report_agent_event(pid, body)
}

const ORPHAN_SWEEP_INTERVAL: std::time::Duration = std::time::Duration::from_secs(600);

fn spawn_orphan_sweep(registry: Arc<Registry>) {
    let spawned = std::thread::Builder::new()
        .name("hitty-orphan-sweep".into())
        .spawn(move || {
            let mut previous: std::collections::HashSet<u64> = std::collections::HashSet::new();
            loop {
                std::thread::sleep(ORPHAN_SWEEP_INTERVAL);
                let Some(store) = crate::core::machine::observed_store() else {
                    continue;
                };
                let machine = store.machine();
                let referenced: std::collections::HashSet<u64> = machine
                    .workspaces
                    .iter()
                    .flat_map(|w| w.tabs.iter())
                    .flat_map(|t| t.root.pane_ids())
                    .collect();
                let orphans: std::collections::HashSet<u64> = registry
                    .list()
                    .into_iter()
                    .filter(|p| p.alive && !referenced.contains(&p.pane_id))
                    .map(|p| p.pane_id)
                    .collect();
                for id in orphans.intersection(&previous) {
                    log::info!(
                        "pane {id} is running but no workspace tree references it \
                         (kept; the sweep only reports — see spawn_orphan_sweep)"
                    );
                }
                previous = orphans;
            }
        });
    if let Err(e) = spawned {
        log::warn!("could not start the orphan-pane sweep: {e}");
    }
}

/// Pane ids that something can still ask to see again: every pane a workspace
/// tree names, plus every pane this daemon is running.
///
/// The registry half matters for a pane spawned since the tree was last
/// written — without it a sweep landing in that window would delete the
/// snapshot of a pane that is very much alive, and the writer would put it
/// back seconds later.
fn restorable_pane_ids(registry: &Registry) -> std::collections::HashSet<u64> {
    let mut ids: std::collections::HashSet<u64> =
        registry.list().into_iter().map(|p| p.pane_id).collect();
    if let Some(store) = crate::core::machine::observed_store() {
        let machine = store.machine();
        ids.extend(
            machine
                .workspaces
                .iter()
                .flat_map(|w| w.tabs.iter())
                .flat_map(|t| t.root.pane_ids()),
        );
        // And the pane list, not only the panes some tab currently stands on.
        // The two disagree while a window is between layouts — a pane whose
        // tab has been taken down and not yet put back is still a pane the
        // tree knows about — and the cost of being wrong is asymmetric: an
        // extra file is swept a tick later, a missing one is somebody's
        // terminal.
        ids.extend(machine.panes.iter().map(|p| p.id));
    }
    // A detached shell can still write its history while its transport and
    // registry entry are unavailable. Keep it until owned close cleanup ends.
    if let Ok(identities) = crate::daemon::hc_lifecycle::identities() {
        ids.extend(
            identities
                .into_iter()
                .filter(|identity| !identity.cleaned)
                .map(|identity| identity.pane),
        );
    }
    ids
}

/// Keep each pane's stored screen roughly current, and collect what no pane
/// can be asked about any more.
///
/// Only panes whose ring has moved are written, so an idle machine does no IO
/// at all, and the busy pane that most needs a fresh copy is the one that gets
/// it.
///
/// The two sweeps ride along here rather than at startup because this is where
/// the question they ask can be answered: by now the registry holds this
/// daemon's panes and the windows have had time to put their trees back. Both
/// take the same set, because a pane whose screen is still worth restoring is
/// exactly a pane whose commands are still worth carrying.
fn spawn_snapshot_keeper(registry: Arc<Registry>) {
    let spawned = std::thread::Builder::new()
        .name("hitty-scrollback".into())
        .spawn(move || {
            let mut marks: HashMap<u64, u64> = HashMap::new();
            let mut next_snapshot =
                std::time::Instant::now() + crate::daemon::scrollback::SNAPSHOT_INTERVAL;
            loop {
                std::thread::sleep(std::time::Duration::from_secs(1));
                let panes = registry.all();
                for pane in &panes {
                    pane.refresh_agent_session();
                    if let Some(session) = pane.hc_session() {
                        session.refresh_display();
                    }
                }
                if std::time::Instant::now() < next_snapshot {
                    continue;
                }
                next_snapshot =
                    std::time::Instant::now() + crate::daemon::scrollback::SNAPSHOT_INTERVAL;
                for pane in panes {
                    if marks.get(&pane.id) == Some(&pane.scrollback_mark()) {
                        continue;
                    }
                    let (segments, title, mark) = pane.scrollback_snapshot();
                    crate::daemon::scrollback::save(pane.id, &segments, title.as_deref());
                    marks.insert(pane.id, mark);
                }
                let restorable = restorable_pane_ids(&registry);
                crate::daemon::scrollback::sweep(&restorable);
                crate::daemon::history::sweep(&restorable);
                marks.retain(|id, _| registry.get(*id).is_some());
            }
        });
    if let Err(e) = spawned {
        log::warn!("could not start the scrollback writer: {e}");
    }
}

/// Write every pane's screen one last time, on the way out of a shutdown this
/// process was told about.
///
/// The periodic writer covers the deaths nobody gets to prepare for; this
/// covers the ones we do, and makes the copy exact rather than up to
/// [`SNAPSHOT_INTERVAL`](crate::daemon::scrollback::SNAPSHOT_INTERVAL) stale.
fn store_scrollback_now(registry: &Registry) {
    for pane in registry.all() {
        pane.refresh_agent_session();
        let (segments, title, _) = pane.scrollback_snapshot();
        crate::daemon::scrollback::save(pane.id, &segments, title.as_deref());
    }
}

/// Turn a client's restore request into the screen its new pane opens with.
///
/// The snapshot is dropped as it is handed out. It has been folded into a live
/// pane's ring, which is where it will be persisted from now on — under that
/// pane's own id — and a copy left behind could only ever be used to restore
/// the same screen into a second pane.
fn restored_screen(
    request: crate::daemon::protocol::RestoreFrom,
) -> Option<crate::daemon::pane::Restore> {
    let (segments, title) = crate::daemon::scrollback::load(request.pane_id)?;
    // Dropped either way — this is the one request that will ever be made about
    // this pane, so nothing is served by keeping the file past it. What the
    // emptiness check decides is whether a *restore* happened, not whether the
    // file stays: a snapshot holding nothing is not a screen to hand over, but
    // it is still a file nobody will read again.
    crate::daemon::scrollback::forget(request.pane_id);
    if segments.is_empty() {
        return None;
    }
    log::info!(
        "pane {} is gone; its last screen is restored into a fresh pane",
        request.pane_id
    );
    Some(crate::daemon::pane::Restore {
        segments,
        banner: request.banner,
        title,
    })
}

/// Close a pane for good: stop it, drop it from the registry, and drop the copy
/// of its screen.
///
/// A stored screen exists so a pane can survive a death nobody chose. A pane
/// the user closed is not that; keeping its output on disk afterwards would
/// only be a way for it to turn up in some later restore.
fn kill_pane(registry: &Registry, pane_id: u64) {
    let _lifecycle = registry.lifecycle.lock().unwrap();
    if let Err(e) = super::spawn_reservations::close(pane_id) {
        log::warn!("could not remember close of reserved pane {pane_id}: {e:#}");
    }
    if let Some(pane) = registry.remove(pane_id) {
        pane.kill();
    } else if crate::daemon::hc_lifecycle::identities()
        .is_ok_and(|ids| ids.iter().any(|i| i.pane == pane_id))
    {
        if let Err(e) = crate::daemon::hc_lifecycle::close(pane_id) {
            log::warn!("could not remember close of hc pane {pane_id}: {e:#}");
        }
    }
    crate::daemon::scrollback::forget(pane_id);
}

fn ssh_connection_for(
    registry: &Registry,
    pane_id: u64,
) -> Result<Arc<crate::daemon::ssh::SshConnection>, String> {
    let pane = registry
        .get(pane_id)
        .ok_or_else(|| format!("no such pane {pane_id}"))?;
    pane.ssh_connection().ok_or_else(|| {
        "pane has no native SSH connection (SFTP needs a native-SSH pane)".to_string()
    })
}

/// `eprintln!` for a process that may have no standard error.
///
/// A daemon started through the Windows clean-parent path (see
/// `daemon::spawn::windows`) has NULL standard handles: naming a logical parent
/// makes handle inheritance follow *that* process, so hitty cannot hand the
/// child a `NUL` handle the way the ordinary `Stdio::null()` path does. On
/// Windows a failed write to stderr makes `eprintln!` panic, which would kill
/// the daemon before it serves anything. These notes are diagnostics for
/// someone running the daemon in a terminal; dropping them is the right
/// outcome when nobody is there to read them.
macro_rules! startup_note {
    ($($arg:tt)*) => {{
        use std::io::Write as _;
        let _ = writeln!(std::io::stderr(), $($arg)*);
    }};
}

pub fn run_daemon() -> anyhow::Result<()> {
    #[cfg(unix)]
    if let Some(inheritance) = crate::daemon::handoff::requested() {
        return run_adopting(inheritance);
    }

    // Before either endpoint, and before the machine tree is opened. Whoever
    // holds this is the server; everyone else stands down while it lives.
    //
    // The endpoints cannot decide this between themselves. They are bound in
    // sequence, so a second server can take one of them in the window before
    // the first takes the other, and the two then serve half a machine each —
    // panes on one socket, an empty pane registry answering the machine tree on
    // the other. That is how a workspace switch came to rebuild live sessions:
    // no error anywhere, just every pane reading as dead. See `singleton`.
    let _seat = match crate::daemon::singleton::claim() {
        crate::daemon::singleton::Claim::Held(seat) => Some(seat),
        crate::daemon::singleton::Claim::Taken => {
            startup_note!("hitty-server: another server already serves this config dir; exiting");
            return Ok(());
        }
        crate::daemon::singleton::Claim::Unavailable(why) => {
            startup_note!("hitty-server: starting without the single-server lock ({why})");
            None
        }
    };

    let registry = Arc::new(Registry::new());

    #[cfg(any(unix, windows))]
    {
        let mut services = control_services();
        services.panes = Some(registry.clone());
        match crate::host::server::spawn_control_listener_with(
            crate::host::local::LocalHost::shared(),
            services,
        ) {
            Ok(path) => startup_note!("hitty-server: control socket at {}", path.display()),
            Err(e) => startup_note!("hitty-server: control listener unavailable: {e}"),
        }
    }
    #[cfg(not(any(unix, windows)))]
    log::info!("no control listener on this platform; serving panes only");

    run_with(registry)
}

/// Come up as the far side of a handoff: the panes are already running, and
/// this image only has to recognise them.
///
/// The seat is adopted rather than claimed — the lock is held by this process,
/// which is the process that held it before the exec. Claiming would ask the
/// kernel for a lock our own descriptor already has, be refused, and take the
/// "another server is already serving" exit, which would leave the machine with
/// no daemon and a set of orphaned shells nobody can reach.
#[cfg(unix)]
fn run_adopting(inheritance: crate::daemon::handoff::Inheritance) -> anyhow::Result<()> {
    let _seat = inheritance
        .seat_fd
        .map(|fd| unsafe { crate::daemon::singleton::adopt(fd) });
    if _seat.is_none() {
        startup_note!("hitty-server: handed over without a seat descriptor; serving unprotected");
    }

    let registry = Arc::new(Registry::new());

    match crate::daemon::handoff::adopt(inheritance.blob_fd) {
        Some(adopted) => {
            registry.claim_ids_past(adopted.next_pane_id);
            let mut kept = 0usize;
            for carried in adopted.panes {
                let id = carried.id;
                let on_dead = reaper(registry.clone(), id);
                match crate::daemon::pane::DaemonPane::adopt(carried, on_dead) {
                    Ok(pane) => {
                        registry.insert(pane);
                        kept += 1;
                    }
                    // The shell is alive and this image cannot speak to its pty.
                    // Saying so is all that can be done: the descriptor closes
                    // when this process eventually exits, and the shell gets the
                    // hangup it would have got from an ordinary restart.
                    Err(e) => log::error!("pane {id} could not be adopted: {e}"),
                }
            }
            startup_note!("hitty-server: adopted {kept} pane(s) from the previous build");
        }
        // The blob is a file this process wrote and unlinked moments ago, so
        // this is a bug rather than an accident. The shells are the cost: their
        // ptys are still open here, held by descriptors nothing can now name,
        // which leaves them running with no reader — #42's stranded sessions,
        // arrived at from the other direction. They are released when this
        // daemon exits, so a restart clears it; there is nothing safe to close
        // in the meantime, because which descriptors they were is exactly what
        // was lost.
        None => startup_note!(
            "hitty-server: the handoff blob was unreadable; the previous build's panes are lost"
        ),
    }

    {
        let mut services = control_services();
        services.panes = Some(registry.clone());
        match crate::host::server::spawn_control_listener_with(
            crate::host::local::LocalHost::shared(),
            services,
        ) {
            Ok(path) => startup_note!("hitty-server: control socket at {}", path.display()),
            Err(e) => startup_note!("hitty-server: control listener unavailable: {e}"),
        }
    }

    run_with(registry)
}

/// Become `exe` in place, keeping every pane that can survive the crossing.
///
/// Returns the reason it did not happen; on success there is no return, because
/// by then this program has been replaced by the one it was asked to become.
#[cfg(unix)]
fn hand_over(registry: &Registry, exe: &std::path::Path) -> anyhow::Error {
    // Before anything is given up: the native-SSH panes below are hung up on
    // the promise that this process is about to stop existing, and an exec
    // that was never going to work must not collect on it. `execve` can still
    // fail after this — a wrong architecture, a permission the metadata does
    // not show — but the everyday failures, a path that is not there or not a
    // program, are caught while everything is still intact.
    match std::fs::metadata(exe) {
        Err(e) => return anyhow::anyhow!("cannot become {}: {e}", exe.display()),
        Ok(meta) => {
            use std::os::unix::fs::PermissionsExt as _;
            if !meta.is_file() || meta.permissions().mode() & 0o111 == 0 {
                return anyhow::anyhow!("cannot become {}: not an executable file", exe.display());
            }
        }
    }

    let mut carried = Vec::new();
    for pane in registry.all() {
        match pane.carry() {
            Some(c) => carried.push(c),
            None if pane.is_hc() => {}
            None => {
                // A native-SSH pane's session is cipher state in this process's
                // memory; the socket would cross and nothing able to speak on
                // it would. Detaching closes raw SSH channels cleanly while
                // leaving server-managed terminals running for reattach.
                log::info!("pane {} cannot cross a handoff; detaching it", pane.id);
                if let Some(pane) = registry.remove(pane.id) {
                    pane.shutdown();
                }
                crate::daemon::scrollback::forget(pane.id);
            }
        }
    }

    // The tree is what the window rebuilds itself from when it reconnects, and
    // the reconnect happens milliseconds from now.
    if let Some(store) = crate::core::machine::observed_store() {
        store.flush();
    }

    crate::daemon::handoff::take_over(
        exe,
        carried,
        registry.alloc_id(),
        crate::daemon::singleton::held_fd(),
    )
}

#[cfg(not(unix))]
fn hand_over(_registry: &Registry, _exe: &std::path::Path) -> anyhow::Error {
    anyhow::anyhow!(
        "this platform has no way to replace a running program while keeping its \
         open consoles, so the daemon has to be stopped and started"
    )
}

/// What a pane does to the registry when its shell dies.
fn reaper(registry: Arc<Registry>, id: u64) -> impl FnOnce() + Send + 'static {
    move || {
        std::thread::Builder::new()
            .name("hitty-daemon-pane-reap".to_string())
            .spawn(move || {
                registry.remove(id);
            })
            .ok();
    }
}

pub fn control_services() -> crate::host::server::Services {
    use crate::core::machine::MachineStore;
    match MachineStore::shared() {
        Ok(machine) => {
            startup_note!("machine tree at {}", machine.path().display());
            crate::core::machine::publish_observations(&machine);
            crate::host::server::Services::with_machine(machine)
        }
        Err(e) => {
            startup_note!("no machine tree ({e}); serving files and panes only");
            crate::host::server::Services::none()
        }
    }
}

/// Say which pseudoconsole this daemon's panes will run on.
///
/// `portable-pty` loads a sideloaded `conpty.dll` if one sits beside the
/// running executable and silently uses `kernel32`'s otherwise. The difference
/// is invisible until someone asks why a pane swallowed an OSC 11 query (#345),
/// so the choice belongs in the log rather than in a bug report.
#[cfg(windows)]
fn report_conpty_host() {
    let bundled = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("conpty.dll")));
    match bundled {
        Some(path) if path.is_file() => {
            log::info!("panes use the bundled ConPTY at {}", path.display())
        }
        _ => log::warn!(
            "no conpty.dll beside this executable; panes fall back to the in-box conhost, \
             which does not answer terminal color queries"
        ),
    }
}

fn retains_identity(pane: u64) -> anyhow::Result<bool> {
    Ok(super::spawn_reservations::retains(pane)?
        || crate::daemon::hc_lifecycle::identities()?
            .iter()
            .any(|i| i.pane == pane && !i.closed))
}

fn recover_hc_panes(registry: &Arc<Registry>) {
    let _lifecycle = registry.lifecycle.lock().unwrap();
    recover_hc_panes_locked(registry);
}

fn recover_hc_panes_locked(registry: &Arc<Registry>) {
    let identities = match crate::daemon::hc_lifecycle::identities() {
        Ok(identities) => identities,
        Err(e) => {
            log::warn!("hc recovery journal unavailable: {e:#}");
            return;
        }
    };
    for identity in &identities {
        registry.claim_ids_past(identity.pane.saturating_add(1));
    }
    if identities.is_empty() && !crate::daemon::pane::herdr_selected() {
        return;
    }
    let core = match crate::daemon::hc::core() {
        Ok(core) => core,
        Err(e) => {
            log::warn!("hc recovery unavailable: {e:#}");
            return;
        }
    };
    for identity in identities
        .iter()
        .filter(|i| i.closed && (!i.cleaned || i.terminal.is_none()))
    {
        if let Err(e) = crate::daemon::hc_lifecycle::cleanup(&core, identity) {
            log::debug!("hc close pending for pane {}: {e:#}", identity.pane);
        }
    }
    let machine = crate::core::machine::observed_store()
        .map(|s| s.machine())
        .unwrap_or_default();
    let mut terminals = core.owned_terminals();
    for identity in identities
        .iter()
        .filter(|i| !i.closed && registry.get(i.pane).is_none())
    {
        let terminal = match &identity.terminal {
            Some(address) => core.get(address).map(Some),
            None => core.find_by_pane_labels(identity.pane, &identity.owner),
        };
        if let Ok(Some(terminal)) = terminal {
            if crate::daemon::hc_lifecycle::owns(&terminal, identity.pane, &identity.owner)
                && !terminals.iter().any(|t| t.address == terminal.address)
            {
                terminals.push(terminal);
            }
        }
    }
    for terminal in terminals.into_iter().filter(|t| t.state == "live") {
        let Some(id) = terminal
            .labels
            .get(crate::daemon::hc::LABEL_PANE)
            .and_then(|s| s.strip_prefix('%'))
            .and_then(|s| s.parse::<u64>().ok())
            .filter(|id| *id > 0 && *id < u64::MAX)
        else {
            continue;
        };
        registry.claim_ids_past(id + 1);
        if registry.get(id).is_some() {
            continue;
        }
        if identities.iter().any(|i| {
            i.pane == id
                && (i.closed
                    || i.owner != crate::daemon::hc::owner_key()
                    || i.terminal
                        .as_ref()
                        .is_some_and(|address| address != &terminal.address))
        }) {
            continue;
        }
        let record = machine.panes.iter().find(|p| p.id == id);
        let shell = record.and_then(|r| r.shell.clone()).or_else(|| {
            terminal
                .argv
                .first()
                .map(|program| crate::daemon::protocol::ShellSpec {
                    program: program.clone(),
                    args: terminal.argv[1..].to_vec(),
                    args_are_hitty_defaults: false,
                })
        });
        let address = terminal.address.clone();
        match DaemonPane::recover_hc(id, terminal, shell, reaper(registry.clone(), id)) {
            Ok(pane) => {
                registry.insert(pane);
                log::info!("restored hc terminal {address} as pane {id}");
            }
            Err(e) => log::warn!("hc pane {id} could not reattach: {e:#}"),
        }
    }
}

fn run_with(registry: Arc<Registry>) -> anyhow::Result<()> {
    crate::daemon::control::server_started();

    // A stale endpoint whose recorded daemon is gone cannot belong to a live
    // server: skip the connect probe (which would pay the OS's refusal delay
    // on a dead Windows port) and unlink the stale file so Unix bind succeeds.
    if transport::endpoint_exists() {
        if crate::daemon::spawn::recorded_daemon_is_dead() {
            transport::remove_stale_endpoint();
        } else {
            match transport::connect() {
                Ok(_) => {
                    anyhow::bail!(
                        "daemon already running at {}",
                        transport::endpoint_display()
                    );
                }
                Err(_) => {
                    transport::remove_stale_endpoint();
                }
            }
        }
    }

    let listener = transport::bind()?;
    log::info!("daemon listening on {}", transport::endpoint_display());

    #[cfg(windows)]
    report_conpty_host();

    crate::daemon::pidfile::write_current();

    #[cfg(unix)]
    serve_sigterm(registry.clone());

    if let Some(store) = crate::core::machine::observed_store() {
        registry.seed_ids_past(&store.machine());
        let probe = registry.clone();
        store.set_liveness_probe(Arc::new(move |id| {
            probe.get(id).is_some_and(|pane| pane.info().alive)
        }));
    }

    registry.claim_ids_past(super::spawn_reservations::next_id()?);
    recover_hc_panes(&registry);
    {
        let registry = registry.clone();
        std::thread::Builder::new()
            .name("hitty-hc-recovery".into())
            .spawn(move || {
                loop {
                    std::thread::sleep(std::time::Duration::from_secs(2));
                    // A late core connection must recover panes and finish closes too.
                    recover_hc_panes(&registry);
                }
            })?;
    }
    spawn_orphan_sweep(registry.clone());
    // No sweeping here, deliberately — of either kind. Startup is the one
    // moment this process knows least: it owns no panes yet, and the windows
    // that know which of a dead daemon's files are still wanted cannot say so
    // until the endpoint below is listening. Answering "is anyone going to ask
    // for this?" here answers it when nobody can — and the answer deletes. A
    // tree that failed to parse makes it worse, because `read_machine`
    // quarantines it and hands back an empty `Machine`, so one bad file would
    // take every pane's screen and every pane's history with it.
    //
    // History was swept here until it was noticed that a restore carries the
    // dead pane's commands to its successor (`history::carry`, at the top of
    // the `Spawn` handler): sweeping before the window can ask deletes the very
    // file the request is about. Same shape as the scrollback bug, one file
    // over.
    //
    // Both sweeps run on the writer's tick instead, with the registry filled in
    // and the tree caught up. That is soon enough: nothing here is serving a
    // request in the meantime, and a daemon killed outright left its files for
    // exactly this pass to collect.
    spawn_snapshot_keeper(registry.clone());

    for stream in listener.incoming() {
        match stream {
            Ok(stream) => {
                transport::tune(&stream);
                let registry = registry.clone();
                std::thread::Builder::new()
                    .name("hitty-daemon-conn".to_string())
                    .spawn(move || {
                        crate::core::threads::promote_to_user_interactive();
                        if let Err(e) = handle_conn(stream, registry) {
                            log::debug!("connection ended: {e}");
                        }
                    })
                    .ok();
            }
            Err(e) => log::warn!("accept failed: {e}"),
        }
    }

    Ok(())
}

#[cfg(unix)]
fn serve_sigterm(registry: Arc<Registry>) {
    let set = unsafe {
        let mut set: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        libc::sigaddset(&mut set, libc::SIGTERM);
        if libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut()) != 0 {
            log::warn!("could not block SIGTERM; keeping default termination");
            return;
        }
        set
    };
    std::thread::Builder::new()
        .name("hitty-daemon-sigterm".to_string())
        .spawn(move || {
            let mut sig: libc::c_int = 0;
            if unsafe { libc::sigwait(&set, &mut sig) } == 0 {
                log::info!("daemon shutting down on SIGTERM");
                // Ahead of the kill: `drain_and_kill` hangs up every pty, and a
                // pane whose shell has already been reaped has nothing left to
                // photograph.
                store_scrollback_now(&registry);
                registry.drain_and_kill();
                on_shutdown();
                exit_now();
            }
        })
        .ok();
}

fn on_shutdown() {
    if let Some(store) = crate::core::machine::observed_store() {
        store.flush();
    }
    transport::remove_stale_endpoint();
    #[cfg(windows)]
    crate::host::server::remove_control_endpoint();
    // The pidfile stays. Once the endpoint above is unlinked it is the only
    // name anything has for this process, and the process is not gone yet —
    // a stalled exit after this point used to leave a daemon holding the
    // singleton lock with no pidfile, which `spawn::stop` and
    // `ensure_running` could then never find or reap: every later launch
    // stood down against a server serving nobody (#653). A pidfile that
    // outlives a clean exit is already handled — `recorded_daemon_is_dead`
    // reads a dead pid as stale, and `reap_recorded_daemon` deletes the file
    // once the process is confirmed gone.
}

/// Ends the daemon immediately, skipping libc `exit`'s atexit handlers and
/// static destructors. Those run while this process's other threads — the
/// accept loop, the control listeners — are still live, and a finalizer that
/// blocks on anything one of them holds never returns: the daemon then
/// lingers with its endpoint already unlinked but the singleton lock still
/// held (#653). Everything that must reach disk is flushed explicitly in
/// `on_shutdown`, so nothing is owed to the handlers being skipped.
fn exit_now() -> ! {
    log::logger().flush();
    #[cfg(unix)]
    unsafe {
        libc::_exit(0)
    }
    #[cfg(not(unix))]
    std::process::exit(0)
}

fn spawn_failure(message: String, retained_pane: Option<u64>, recoverable: bool) -> DaemonMsg {
    if recoverable {
        DaemonMsg::SpawnFailed(crate::daemon::protocol::SpawnFailure {
            retained_pane,
            message,
        })
    } else {
        DaemonMsg::Error(message)
    }
}

fn handle_conn(stream: Stream, registry: Arc<Registry>) -> anyhow::Result<()> {
    let mut read_stream = stream;

    transport::authenticate(&mut read_stream)?;

    let write_stream = read_stream.try_clone()?;

    let (first_kind, first_payload) = crate::daemon::protocol::read_frame(&mut read_stream)?;
    if first_kind == crate::daemon::router::ROUTE_KIND {
        drop(write_stream);
        let header = crate::daemon::router::RouteHeader::decode(&first_payload)?;
        return Ok(crate::daemon::router::RemoteRouter::route(
            read_stream,
            &header,
        )?);
    }

    let first = ClientMsg::from_frame(first_kind, first_payload)?;
    let reservation_aware = matches!(first, ClientMsg::SpawnReserved { .. });
    let (first, reserved) = match first {
        ClientMsg::SpawnReserved { pane_id, request } => (
            ClientMsg::Spawn {
                cwd: request.cwd,
                size: request.size,
                shell: request.shell,
                owner: request.owner,
                workspace: request.workspace,
                restore: request.restore,
                recoverable_errors: true,
            },
            pane_id,
        ),
        other => (other, None),
    };
    match first {
        ClientMsg::ReserveSpawn { previous, shell } => {
            let _lifecycle = registry.lifecycle.lock().unwrap();
            let mut w = write_stream;
            if let Some(previous) = previous {
                if registry.get(previous).is_some() {
                    DaemonMsg::SpawnReservation { pane_id: None }.encode(&mut w)?;
                    return Ok(());
                }
                if super::spawn_reservations::unused(previous)? {
                    DaemonMsg::SpawnReservation {
                        pane_id: Some(previous),
                    }
                    .encode(&mut w)?;
                    return Ok(());
                }
                if retains_identity(previous)? {
                    recover_hc_panes_locked(&registry);
                    if registry.get(previous).is_some() {
                        DaemonMsg::SpawnReservation { pane_id: None }.encode(&mut w)?;
                        return Ok(());
                    }
                    spawn_failure(
                        format!("pane %{previous} retains its original identity; wait for recovery or close it explicitly; no replacement was created"),
                        Some(previous),
                        true,
                    ).encode(&mut w)?;
                    return Ok(());
                }
            }
            let pane_id = if crate::daemon::pane::needs_spawn_reservation(
                &crate::core::config::Config::load(),
                shell,
            ) {
                let id = registry.alloc_id();
                super::spawn_reservations::reserve(id)?;
                Some(id)
            } else {
                None
            };
            DaemonMsg::SpawnReservation { pane_id }.encode(&mut w)?;
            Ok(())
        }
        ClientMsg::Spawn {
            cwd,
            size,
            shell,
            owner,
            workspace,
            restore,
            recoverable_errors,
        } => {
            let lifecycle = registry.lifecycle.lock().unwrap();
            if let Some(id) = reserved {
                if registry.get(id).is_none() && !super::spawn_reservations::unused(id)? {
                    recover_hc_panes_locked(&registry);
                }
                if let Some(pane) = registry.get(id) {
                    drop(lifecycle);
                    DaemonMsg::Spawned { pane_id: id }.encode(&mut &write_stream)?;
                    return stream_pane(pane, id, read_stream, write_stream, registry);
                }
            }
            if let Some(previous) = restore.as_ref().map(|r| r.pane_id) {
                if retains_identity(previous)? {
                    let mut w = write_stream;
                    let message = format!(
                        "hc pane %{previous} retains its original terminal; wait for recovery or close it explicitly before starting a new shell"
                    );
                    spawn_failure(message, Some(previous), recoverable_errors).encode(&mut w)?;
                    return Ok(());
                }
            }
            // Gate the actual creation against the same settings used to pick
            // its backend. Selection may have changed since GUI preflight.
            let config = crate::core::config::Config::load();
            if reservation_aware
                && reserved.is_none()
                && crate::daemon::pane::needs_spawn_reservation(&config, shell.clone())
            {
                spawn_failure("reserve the hc pane before creating it; retry to use the new backend selection".into(), None, true)
                    .encode(&mut &write_stream)?;
                return Ok(());
            }
            if let Some(id) = reserved {
                if let Err(error) = super::spawn_reservations::begin(id) {
                    spawn_failure(error.to_string(), Some(id), true).encode(&mut &write_stream)?;
                    return Ok(());
                }
            }
            let id = reserved.unwrap_or_else(|| registry.alloc_id());
            if let Some(dead) = restore.as_ref().map(|r| r.pane_id) {
                // Before the spawn, because the spawn is what hands the shell
                // the name of its history file — and this is what puts the
                // predecessor's commands behind that name.
                crate::daemon::history::carry(dead, id);
            }
            let restore = restore.and_then(restored_screen);
            let on_dead = {
                let registry = registry.clone();
                move || {
                    std::thread::Builder::new()
                        .name("hitty-daemon-pane-reap".to_string())
                        .spawn(move || {
                            registry.remove(id);
                        })
                        .ok();
                }
            };
            let pane = match DaemonPane::spawn_with_terminal(
                id, cwd, size, shell, owner, workspace, restore, None, &config, on_dead,
            ) {
                Ok(p) => p,
                Err(e) => {
                    if reserved.is_some() {
                        let hc_started = crate::daemon::hc_lifecycle::identities()
                            .map(|identities| identities.iter().any(|i| i.pane == id))
                            .unwrap_or(true);
                        if !hc_started {
                            let _ = super::spawn_reservations::revert_unused(id);
                        }
                    }
                    let mut w = write_stream;
                    // The daemon's own error is already a sentence; a second
                    // "spawn failed:" in front of it only pads the one the
                    // window ends up showing.
                    let retained = reserved.or_else(|| {
                        crate::daemon::hc_lifecycle::identities()
                            .map(|identities| identities.iter().any(|i| i.pane == id && !i.closed))
                            // If the identity journal cannot be read, retaining
                            // the allocated ID is safer than inviting a retry
                            // that can start a second shell.
                            .unwrap_or(true)
                            .then_some(id)
                    });
                    let _ =
                        spawn_failure(format!("{e}"), retained, recoverable_errors).encode(&mut w);
                    return Err(e);
                }
            };
            registry.insert(pane.clone());
            if reserved.is_some() && pane.info().runtime.engine == "native" {
                super::spawn_reservations::mark_native(id)?;
            }
            drop(lifecycle);

            {
                let mut w = &write_stream;
                DaemonMsg::Spawned { pane_id: id }.encode(&mut w)?;
            }
            stream_pane(pane, id, read_stream, write_stream, registry)
        }

        ClientMsg::SpawnNativeSsh { cwd, size, spec } => {
            let remote_start_dir = cwd.and_then(|path| path.into_os_string().into_string().ok());
            let id = registry.alloc_id();
            let on_dead = {
                let registry = registry.clone();
                move || {
                    std::thread::Builder::new()
                        .name("hitty-daemon-pane-reap".to_string())
                        .spawn(move || {
                            registry.remove(id);
                        })
                        .ok();
                }
            };
            let pane = match DaemonPane::spawn_native_ssh(id, size, spec, remote_start_dir, on_dead)
            {
                Ok(p) => p,
                Err(e) => {
                    let mut w = write_stream;
                    let _ =
                        DaemonMsg::Error(format!("native ssh spawn failed: {e}")).encode(&mut w);
                    return Err(e);
                }
            };
            registry.insert(pane.clone());
            {
                let mut w = &write_stream;
                DaemonMsg::Spawned { pane_id: id }.encode(&mut w)?;
            }
            stream_pane(pane, id, read_stream, write_stream, registry)
        }

        ClientMsg::Attach { pane_id, size: _ } => match registry.get(pane_id) {
            Some(pane) => {
                stream_pane_with_attach(pane, pane_id, read_stream, write_stream, registry)
            }
            None => {
                let mut w = write_stream;
                DaemonMsg::Error(format!("no such pane {pane_id}")).encode(&mut w)?;
                Ok(())
            }
        },

        // The size is accepted but deliberately not applied: an observer is
        // read-only, and resizing the pty for it would reflow the grid under
        // the controller. The replay tells the observer the pane's real size;
        // the field stays on the wire so a future observer-side viewport does
        // not need another message kind.
        ClientMsg::Observe { pane_id, size: _ } => match registry.get(pane_id) {
            Some(pane) => stream_observer(pane, read_stream, write_stream),
            None => {
                let mut w = write_stream;
                DaemonMsg::Error(format!("no such pane {pane_id}")).encode(&mut w)?;
                Ok(())
            }
        },

        ClientMsg::List => {
            let mut w = write_stream;
            DaemonMsg::PaneList(registry.list()).encode(&mut w)?;
            Ok(())
        }

        ClientMsg::Version => {
            let mut w = write_stream;
            DaemonMsg::Version(DaemonVersion::current()).encode(&mut w)?;
            Ok(())
        }

        ClientMsg::Shutdown => {
            log::info!("daemon shutting down on client request");
            // This is the path a restart takes, so it is the one that decides
            // whether panes come back showing anything. Ahead of the kill:
            // `drain_and_kill` hangs up every pty, and a pane whose shell has
            // been reaped has nothing left to photograph.
            store_scrollback_now(&registry);
            registry.drain_and_kill();
            // The ConPTY hosts (OpenConsole.exe) are this process's children,
            // not the shells', so the per-pane kill never reaches them — and
            // exiting right away would leave them holding the installed
            // OpenConsole.exe image open while an updater tries to replace it.
            // Reap everything still below us and wait for the images to be
            // released before the endpoint disappears, because the endpoint
            // going away is what tells `spawn::stop` the shutdown is complete.
            #[cfg(windows)]
            crate::daemon::winproc::reap_descendants_of(
                std::process::id(),
                std::time::Duration::from_secs(3),
            );
            on_shutdown();
            exit_now();
        }

        ClientMsg::Kill { pane_id } => {
            kill_pane(&registry, pane_id);
            Ok(())
        }

        ClientMsg::Handoff { exe } => {
            let mut w = write_stream;
            // Only ever returns having failed: a handoff that works replaces
            // this program mid-call, and there is nobody left to write a reply.
            let failure = hand_over(&registry, &exe);
            log::error!("handoff to {} did not happen: {failure}", exe.display());
            DaemonMsg::Error(failure.to_string()).encode(&mut w)?;
            Ok(())
        }

        ClientMsg::EnsureLoopbackForward(req) => {
            let mut w = write_stream;
            let Some(pane) = registry.get(req.pane_id) else {
                DaemonMsg::Error(format!("no such pane {}", req.pane_id)).encode(&mut w)?;
                return Ok(());
            };
            let Some(remote) = pane.remote_context() else {
                DaemonMsg::Error("pane has no ssh remote context".to_string()).encode(&mut w)?;
                return Ok(());
            };
            let result = if remote.kind == RemoteKind::NativeSsh {
                match pane.ssh_connection() {
                    Some(conn) => crate::daemon::ssh::SshManager::global()
                        .ensure_loopback_forward(
                            req.pane_id,
                            conn,
                            &remote.target,
                            &req.remote_host,
                            req.remote_port,
                        )
                        .map_err(|e| e.to_string()),
                    None => Err("native ssh connection is not ready".to_string()),
                }
            } else {
                Err("pane is not a native ssh session".to_string())
            };
            match result {
                Ok(forward) => DaemonMsg::LoopbackForward(forward).encode(&mut w)?,
                Err(e) => DaemonMsg::Error(format!("forward failed: {e}")).encode(&mut w)?,
            }
            Ok(())
        }

        ClientMsg::ListKnownHosts => {
            let mut w = write_stream;
            let list = crate::daemon::ssh::known_hosts::list();
            DaemonMsg::KnownHostsList(list).encode(&mut w)?;
            Ok(())
        }

        ClientMsg::TestSsh { spec } => {
            let mut w = write_stream;
            let report = crate::daemon::ssh::SshManager::global().test_connection(&spec);
            DaemonMsg::SshTestResult(report).encode(&mut w)?;
            Ok(())
        }

        ClientMsg::DeleteKnownHost(id) => {
            let mut w = write_stream;
            let _ = crate::daemon::ssh::known_hosts::delete(&id);
            let list = crate::daemon::ssh::known_hosts::list();
            DaemonMsg::KnownHostsList(list).encode(&mut w)?;
            Ok(())
        }

        ClientMsg::SshGit { pane_id, cwd, args } => {
            let mut w = write_stream;
            let reply = match ssh_connection_for(&registry, pane_id) {
                Ok(conn) if registry.get(pane_id).is_some_and(|pane| pane.alive()) => {
                    match crate::daemon::ssh::git::run(&conn, &cwd, &args) {
                        Ok(output) => DaemonMsg::SshGitOutput(output),
                        Err(error) => DaemonMsg::Error(error),
                    }
                }
                Ok(_) => DaemonMsg::Error(format!("SSH pane {pane_id} is closed")),
                Err(error) => DaemonMsg::Error(error),
            };
            reply.encode(&mut w)?;
            Ok(())
        }

        ClientMsg::SftpList { pane_id, path } => {
            let mut w = write_stream;
            match ssh_connection_for(&registry, pane_id) {
                Ok(conn) => {
                    match crate::daemon::ssh::sftp::SftpManager::global().list(&conn, &path) {
                        Ok(entries) => DaemonMsg::SftpEntries(entries).encode(&mut w)?,
                        Err(e) => DaemonMsg::Error(e).encode(&mut w)?,
                    }
                }
                Err(e) => DaemonMsg::Error(e).encode(&mut w)?,
            }
            Ok(())
        }

        ClientMsg::AddForward { pane_id, rule } => {
            let mut w = write_stream;
            match forward_pane_connection(&registry, pane_id) {
                Ok(conn) => {
                    let list =
                        crate::daemon::ssh::SshManager::global().add_forward(pane_id, conn, &rule);
                    DaemonMsg::ForwardList(list).encode(&mut w)?;
                }
                Err(e) => DaemonMsg::Error(e).encode(&mut w)?,
            }
            Ok(())
        }

        ClientMsg::SftpOp { pane_id, op } => {
            let mut w = write_stream;
            match ssh_connection_for(&registry, pane_id) {
                Ok(conn) => {
                    let result = crate::daemon::ssh::sftp::SftpManager::global().op(&conn, &op);
                    DaemonMsg::SftpOpResult(result).encode(&mut w)?;
                }
                Err(e) => DaemonMsg::Error(e).encode(&mut w)?,
            }
            Ok(())
        }

        ClientMsg::SftpTransferStart(spec) => {
            let mut w = write_stream;
            match ssh_connection_for(&registry, spec.pane_id) {
                Ok(conn) => {
                    match crate::daemon::ssh::sftp::SftpManager::global()
                        .start_transfer(&conn, spec)
                    {
                        Ok(job_id) => DaemonMsg::SftpTransferStarted { job_id }.encode(&mut w)?,
                        Err(e) => DaemonMsg::Error(e).encode(&mut w)?,
                    }
                }
                Err(e) => DaemonMsg::Error(e).encode(&mut w)?,
            }
            Ok(())
        }

        ClientMsg::SftpTransferCancel { job_id } => {
            let mut w = write_stream;
            let jobs = crate::daemon::ssh::sftp::SftpManager::global().cancel(job_id);
            DaemonMsg::SftpTransferProgress(jobs).encode(&mut w)?;
            Ok(())
        }

        ClientMsg::SftpTransferList { pane_id } => {
            let mut w = write_stream;
            let jobs = crate::daemon::ssh::sftp::SftpManager::global().list_jobs(pane_id);
            DaemonMsg::SftpTransferProgress(jobs).encode(&mut w)?;
            Ok(())
        }

        ClientMsg::RemoveForward {
            pane_id,
            forward_id,
        } => {
            let mut w = write_stream;
            let list = crate::daemon::ssh::SshManager::global().remove_forward(pane_id, forward_id);
            DaemonMsg::ForwardList(list).encode(&mut w)?;
            Ok(())
        }

        ClientMsg::AgentEvent {
            pane_id,
            pid,
            event,
        } => {
            let mut w = write_stream;
            let applied = report_agent_event(&registry, pane_id, pid, &event);
            match applied {
                Ok(()) => DaemonMsg::InputAck { pane_id }.encode(&mut w)?,
                Err(message) => DaemonMsg::Error(message).encode(&mut w)?,
            }
            Ok(())
        }

        ClientMsg::QueryProcs { pane_id } => {
            let mut w = write_stream;
            let procs = registry.get(pane_id).map(|p| p.procs()).unwrap_or_default();
            DaemonMsg::Procs(procs).encode(&mut w)?;
            Ok(())
        }

        ClientMsg::SendInput { pane_id, bytes } => {
            let mut w = write_stream;
            match registry.get(pane_id) {
                Some(pane) if pane.alive() => match pane.try_write_input(&bytes) {
                    Ok(()) => DaemonMsg::InputAck { pane_id }.encode(&mut w)?,
                    Err(error) => DaemonMsg::Error(error.to_string()).encode(&mut w)?,
                },
                Some(_) => {
                    DaemonMsg::Error(format!("pane {pane_id} is not running")).encode(&mut w)?
                }
                None => DaemonMsg::Error(format!("no such pane {pane_id}")).encode(&mut w)?,
            }
            Ok(())
        }

        ClientMsg::ListForwards { pane_id } => {
            let mut w = write_stream;
            let list = crate::daemon::ssh::SshManager::global().list_forwards(pane_id);
            DaemonMsg::ForwardList(list).encode(&mut w)?;
            Ok(())
        }

        ClientMsg::OnWorkspace(req) => {
            let mut w = write_stream;
            crate::daemon::ssh::workspace::handle(&req).encode(&mut w)?;
            Ok(())
        }

        other => {
            log::debug!("unexpected opening message: {other:?}");
            Ok(())
        }
    }
}

fn forward_pane_connection(
    registry: &Registry,
    pane_id: u64,
) -> Result<Arc<SshConnection>, String> {
    let pane = registry
        .get(pane_id)
        .ok_or_else(|| format!("no such pane {pane_id}"))?;
    pane.ssh_connection()
        .ok_or_else(|| "pane is not a ready native-ssh session".to_string())
}

fn stream_pane_with_attach(
    pane: Arc<DaemonPane>,
    id: u64,
    read_stream: Stream,
    write_stream: Stream,
    registry: Arc<Registry>,
) -> anyhow::Result<()> {
    let (tx, rx) = mpsc::channel::<DaemonMsg>();
    let epoch = pane.attach(tx);
    run_stream(pane, id, epoch, rx, read_stream, write_stream, registry)
}

fn stream_pane(
    pane: Arc<DaemonPane>,
    id: u64,
    read_stream: Stream,
    write_stream: Stream,
    registry: Arc<Registry>,
) -> anyhow::Result<()> {
    let (tx, rx) = mpsc::channel::<DaemonMsg>();
    let epoch = pane.attach(tx);
    run_stream(pane, id, epoch, rx, read_stream, write_stream, registry)
}

fn stream_observer(
    pane: Arc<DaemonPane>,
    mut read_stream: Stream,
    write_stream: Stream,
) -> anyhow::Result<()> {
    let (tx, rx) = mpsc::channel::<DaemonMsg>();
    let refusals = tx.clone();
    let gate = Arc::new(crate::daemon::pane::OutputGate::new());
    let observer_id = pane.observe(tx, gate.clone());
    let writer = spawn_writer(rx, write_stream, gate);

    observe_loop(&mut read_stream, &refusals);

    pane.unobserve(observer_id);
    drop(refusals);
    let _ = writer.join();
    Ok(())
}

fn observe_loop<R: std::io::Read>(read_stream: &mut R, refusals: &mpsc::Sender<DaemonMsg>) {
    loop {
        match ClientMsg::read(read_stream) {
            Ok(
                ClientMsg::Input(_)
                | ClientMsg::PassiveInput(_)
                | ClientMsg::ResumeAgent(_)
                | ClientMsg::Resize(_),
            ) => {
                let refused = refusals.send(DaemonMsg::Error(
                    "this connection is a read-only observer; attach to write".to_string(),
                ));
                if refused.is_err() {
                    break;
                }
            }
            Ok(ClientMsg::Detach) => break,
            Ok(_) => {}
            Err(_) => break,
        }
    }
}

fn run_stream(
    pane: Arc<DaemonPane>,
    id: u64,
    epoch: u64,
    rx: Receiver<DaemonMsg>,
    mut read_stream: Stream,
    write_stream: Stream,
    registry: Arc<Registry>,
) -> anyhow::Result<()> {
    use std::io::Read as _;

    // Blocking reads: when this controller is displaced its writer's channel
    // closes, and the writer shuts our read side down on its way out (see
    // spawn_writer), so the read below returns instead of hanging.
    let writer = spawn_writer(rx, write_stream, pane.gate());

    let mut killed = false;
    let mut pending: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 65536];
    'conn: loop {
        loop {
            let (kind, payload) = match crate::daemon::protocol::take_frame(&mut pending) {
                Ok(Some(frame)) => frame,
                Ok(None) => break,
                Err(_) => break 'conn,
            };
            let Ok(msg) = ClientMsg::from_frame(kind, payload) else {
                break 'conn;
            };
            match msg {
                ClientMsg::Input(bytes) => {
                    if !pane.controls(epoch) {
                        break 'conn;
                    }
                    pane.write_input(&bytes);
                }
                ClientMsg::PassiveInput(bytes) => {
                    if !pane.controls(epoch) {
                        break 'conn;
                    }
                    pane.write_passive_input(&bytes);
                }
                ClientMsg::ResumeAgent(resume) => {
                    if !pane.controls(epoch) {
                        break 'conn;
                    }
                    if let Err(error) = pane.resume_agent(&resume) {
                        log::warn!("cannot resume agent in pane {id}: {error}");
                    }
                }
                ClientMsg::Resize(size) => {
                    if !pane.controls(epoch) {
                        break 'conn;
                    }
                    pane.resize(size);
                }
                ClientMsg::AuthResponse {
                    request_id,
                    response,
                } => pane.deliver_auth_response(request_id, response),
                ClientMsg::Detach => break 'conn,
                ClientMsg::Kill { pane_id } => {
                    if pane_id == id {
                        killed = true;
                        break 'conn;
                    }
                    kill_pane(&registry, pane_id);
                }
                _ => {}
            }
        }
        match read_stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => pending.extend_from_slice(&chunk[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }

    // Asked after the loop, before detach clears the seat: whoever no longer
    // holds the epoch was preempted rather than having hung up on their own.
    let displaced = !pane.controls(epoch);
    let reclaimable = pane.detach(epoch);
    if displaced {
        let _ = read_stream.shutdown(std::net::Shutdown::Both);
    }
    let _ = writer.join();

    if killed {
        kill_pane(&registry, id);
    } else if reclaimable {
        registry.remove(id);
    }
    Ok(())
}

const OUTPUT_COALESCE_CAP: usize = 256 * 1024;

fn spawn_writer(
    rx: Receiver<DaemonMsg>,
    mut write_stream: Stream,
    gate: Arc<crate::daemon::pane::OutputGate>,
) -> std::thread::JoinHandle<()> {
    std::thread::Builder::new()
        .name("hitty-daemon-writer".to_string())
        .spawn(move || {
            crate::core::threads::promote_to_user_interactive();
            let mut carried: Option<DaemonMsg> = None;
            loop {
                let msg = match carried.take() {
                    Some(m) => m,
                    None => match rx.recv() {
                        Ok(m) => m,
                        Err(_) => break,
                    },
                };
                let msg = if let DaemonMsg::Output(mut buf) = msg {
                    while buf.len() < OUTPUT_COALESCE_CAP {
                        match rx.try_recv() {
                            Ok(DaemonMsg::Output(more)) => buf.extend_from_slice(&more),
                            Ok(other) => {
                                carried = Some(other);
                                break;
                            }
                            Err(_) => break,
                        }
                    }
                    DaemonMsg::Output(buf)
                } else {
                    msg
                };
                let drained = match &msg {
                    DaemonMsg::Output(b) => b.len(),
                    // Image frames are lifted from the same PTY read the gate
                    // credits, so they must debit it too or the reader stays
                    // throttled against bytes that already left the queue.
                    DaemonMsg::Image(b) => b.len(),
                    _ => 0,
                };
                let write_ok = msg.encode(&mut write_stream).is_ok();
                if drained > 0 {
                    gate.sub(drained);
                }
                if !write_ok {
                    break;
                }
                let _ = write_stream.flush();
            }
            // This half and the connection's read half are try_clone'd views of
            // one socket, so shutting the read side down here unblocks whoever
            // is parked in read() on the other handle. The writer's channel
            // closing IS the handover signal — a new controller replaces the
            // subscriber, the old Sender drops, rx.recv() fails, and we land
            // here — so the displaced reader wakes at once and nobody has to
            // poll for it.
            let _ = write_stream.shutdown(std::net::Shutdown::Read);
        })
        .expect("spawn daemon writer thread")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alloc_id_is_monotonic_from_one() {
        let reg = Registry::new();
        assert_eq!(reg.alloc_id(), 1);
        assert_eq!(reg.alloc_id(), 2);
        assert_eq!(reg.alloc_id(), 3);
    }

    #[test]
    fn pane_ids_never_alias_what_the_persisted_tree_references() {
        use crate::core::machine::{MachineStore, PaneSeed};
        let dir = tempfile::TempDir::new().unwrap();
        let store = MachineStore::open(dir.path().join("machine.json"));
        let ws = store.workspace_create(None, None, None).unwrap();
        store
            .tab_create(ws.id, None, PaneSeed::bare(7), None, None)
            .unwrap();

        let reg = Registry::new();
        reg.seed_ids_past(&store.machine());
        assert_eq!(reg.alloc_id(), 8, "past the highest id the tree names");

        reg.seed_ids_past(&store.machine());
        assert_eq!(reg.alloc_id(), 9);
    }

    #[test]
    fn a_tree_naming_the_maximum_pane_id_does_not_panic_the_seed() {
        use crate::core::machine::{Machine, PaneRecord};
        let reg = Registry::new();
        reg.seed_ids_past(&Machine {
            workspaces: Vec::new(),
            panes: vec![PaneRecord::new(u64::MAX)],
        });
        assert_eq!(reg.alloc_id(), u64::MAX);
    }

    #[test]
    fn empty_registry_get_remove_list_are_empty() {
        let reg = Registry::new();
        assert!(reg.get(1).is_none());
        assert!(reg.remove(1).is_none());
        assert!(reg.list().is_empty());
    }

    #[test]
    fn an_empty_registry_serves_empty_aggregates() {
        use crate::host::server::PaneDirectory as _;
        let reg = Registry::new();
        assert_eq!(reg.pane_count(), 0);
        assert!(reg.agent_states().is_empty());
    }

    #[test]
    fn the_observer_loop_refuses_writes_and_honors_detach() {
        let size = crate::daemon::protocol::WinSize {
            cols: 80,
            rows: 24,
            cell_w: 8,
            cell_h: 17,
        };
        let mut wire = Vec::new();
        ClientMsg::Input(b"echo hijack\r".to_vec())
            .encode(&mut wire)
            .unwrap();
        ClientMsg::PassiveInput(b"\x1b[A".to_vec())
            .encode(&mut wire)
            .unwrap();
        ClientMsg::Resize(size).encode(&mut wire).unwrap();
        ClientMsg::ResumeAgent(crate::daemon::protocol::AgentResume {
            agent: crate::core::cli_agent::CLIAgent::Codex,
            session_id: "selected-id".into(),
            launch_argv: vec!["codex".into(), "resume".into(), "selected-id".into()],
            command: "codex resume selected-id".into(),
        })
        .encode(&mut wire)
        .unwrap();
        ClientMsg::QueryProcs { pane_id: 1 }
            .encode(&mut wire)
            .unwrap();
        ClientMsg::Detach.encode(&mut wire).unwrap();
        ClientMsg::Input(b"too late".to_vec())
            .encode(&mut wire)
            .unwrap();

        let (tx, rx) = std::sync::mpsc::channel();
        observe_loop(&mut std::io::Cursor::new(wire), &tx);
        drop(tx);

        assert!(
            matches!(rx.try_recv(), Ok(DaemonMsg::Error(m)) if m.contains("read-only")),
            "an observer's Input must be answered with an Error, not forwarded"
        );
        assert!(
            matches!(rx.try_recv(), Ok(DaemonMsg::Error(m)) if m.contains("read-only")),
            "an observer's passive bytes cannot reach the PTY"
        );
        assert!(
            matches!(rx.try_recv(), Ok(DaemonMsg::Error(m)) if m.contains("read-only")),
            "an observer's Resize must be answered with an Error, not applied"
        );
        assert!(
            matches!(rx.try_recv(), Ok(DaemonMsg::Error(m)) if m.contains("read-only")),
            "an observer cannot start an agent or change its saved identity"
        );
        assert!(
            rx.try_recv().is_err(),
            "Detach ends the loop; frames after it are never read"
        );
    }

    #[test]
    fn the_observer_loop_ends_at_stream_eof() {
        let (tx, rx) = std::sync::mpsc::channel();
        observe_loop(&mut std::io::Cursor::new(Vec::<u8>::new()), &tx);
        drop(tx);
        assert!(rx.try_recv().is_err());
    }

    #[cfg(unix)]
    mod conn {
        use super::super::{OUTPUT_COALESCE_CAP, Registry, handle_conn, spawn_writer};
        use crate::daemon::protocol::{ClientMsg, DaemonMsg, WinSize};
        use std::os::unix::net::UnixStream;
        use std::sync::{Arc, mpsc};
        use std::thread;

        const SIZE: WinSize = WinSize {
            cols: 80,
            rows: 24,
            cell_w: 8,
            cell_h: 17,
        };

        fn serve() -> (UnixStream, thread::JoinHandle<()>) {
            let (client, server) = UnixStream::pair().unwrap();
            let reg = Arc::new(Registry::new());
            let h = thread::spawn(move || {
                let _ = handle_conn(server, reg);
            });
            (client, h)
        }

        #[test]
        fn list_on_empty_registry_replies_with_empty_pane_list() {
            let (mut client, h) = serve();
            ClientMsg::List.encode(&mut client).unwrap();
            assert_eq!(
                DaemonMsg::read(&mut client).unwrap(),
                DaemonMsg::PaneList(vec![])
            );
            h.join().unwrap();
        }

        #[test]
        fn attach_to_missing_pane_reports_error() {
            let (mut client, h) = serve();
            ClientMsg::Attach {
                pane_id: 999,
                size: SIZE,
            }
            .encode(&mut client)
            .unwrap();
            match DaemonMsg::read(&mut client).unwrap() {
                DaemonMsg::Error(msg) => assert!(msg.contains("999"), "error names the id"),
                other => panic!("expected Error, got {other:?}"),
            }
            h.join().unwrap();
        }

        #[test]
        fn observe_of_a_missing_pane_reports_error() {
            let (mut client, h) = serve();
            ClientMsg::Observe {
                pane_id: 999,
                size: SIZE,
            }
            .encode(&mut client)
            .unwrap();
            match DaemonMsg::read(&mut client).unwrap() {
                DaemonMsg::Error(msg) => assert!(msg.contains("999"), "error names the id"),
                other => panic!("expected Error, got {other:?}"),
            }
            h.join().unwrap();
        }

        #[test]
        fn kill_unknown_pane_closes_without_reply() {
            let (mut client, h) = serve();
            ClientMsg::Kill { pane_id: 123 }
                .encode(&mut client)
                .unwrap();
            assert!(DaemonMsg::read(&mut client).is_err());
            h.join().unwrap();
        }

        #[test]
        fn unexpected_opening_message_is_ignored_and_closed() {
            let (mut client, h) = serve();
            ClientMsg::Resize(SIZE).encode(&mut client).unwrap();
            assert!(DaemonMsg::read(&mut client).is_err());
            h.join().unwrap();
        }

        #[test]
        fn spawn_writer_frames_messages_then_exits_on_channel_close() {
            let (tx, rx) = mpsc::channel::<DaemonMsg>();
            let (mut client, server) = UnixStream::pair().unwrap();
            let writer = spawn_writer(rx, server, Arc::new(crate::daemon::pane::OutputGate::new()));

            tx.send(DaemonMsg::Output(b"hi".to_vec())).unwrap();
            tx.send(DaemonMsg::Exited { code: Some(0) }).unwrap();
            assert_eq!(
                DaemonMsg::read(&mut client).unwrap(),
                DaemonMsg::Output(b"hi".to_vec())
            );
            assert_eq!(
                DaemonMsg::read(&mut client).unwrap(),
                DaemonMsg::Exited { code: Some(0) }
            );

            drop(tx);
            writer.join().unwrap();
        }

        #[test]
        fn spawn_writer_coalesces_queued_outputs_into_one_frame() {
            let (tx, rx) = mpsc::channel::<DaemonMsg>();
            tx.send(DaemonMsg::Output(b"one".to_vec())).unwrap();
            tx.send(DaemonMsg::Output(b"two".to_vec())).unwrap();
            tx.send(DaemonMsg::Output(b"three".to_vec())).unwrap();
            drop(tx);

            let (mut client, server) = UnixStream::pair().unwrap();
            let writer = spawn_writer(rx, server, Arc::new(crate::daemon::pane::OutputGate::new()));

            assert_eq!(
                DaemonMsg::read(&mut client).unwrap(),
                DaemonMsg::Output(b"onetwothree".to_vec()),
                "queued Outputs must merge into one frame, bytes in send order"
            );
            assert!(DaemonMsg::read(&mut client).is_err());
            writer.join().unwrap();
        }

        #[test]
        fn spawn_writer_splits_output_backlog_at_the_coalesce_cap() {
            const CHUNK: usize = 64 * 1024;
            let chunks: Vec<Vec<u8>> = (0u8..6).map(|i| vec![i; CHUNK]).collect();
            let expected: Vec<u8> = chunks.concat();

            let (tx, rx) = mpsc::channel::<DaemonMsg>();
            for chunk in &chunks {
                tx.send(DaemonMsg::Output(chunk.clone())).unwrap();
            }
            drop(tx);

            let (mut client, server) = UnixStream::pair().unwrap();
            let writer = spawn_writer(rx, server, Arc::new(crate::daemon::pane::OutputGate::new()));

            let mut frames: Vec<Vec<u8>> = Vec::new();
            loop {
                match DaemonMsg::read(&mut client) {
                    Ok(DaemonMsg::Output(bytes)) => frames.push(bytes),
                    Ok(other) => panic!("expected only Output frames, got {other:?}"),
                    Err(_) => break,
                }
            }
            writer.join().unwrap();

            assert!(
                frames.len() >= 2,
                "a backlog over the cap must be split into multiple frames, got {}",
                frames.len()
            );
            for frame in &frames {
                assert!(
                    frame.len() <= OUTPUT_COALESCE_CAP + CHUNK,
                    "frame of {} bytes exceeds the cap by more than one message",
                    frame.len()
                );
            }
            assert_eq!(frames.concat(), expected, "no bytes lost or reordered");
        }

        #[test]
        fn spawn_writer_does_not_coalesce_outputs_across_a_non_output_message() {
            let (tx, rx) = mpsc::channel::<DaemonMsg>();
            tx.send(DaemonMsg::Output(b"before".to_vec())).unwrap();
            tx.send(DaemonMsg::Exited { code: Some(0) }).unwrap();
            tx.send(DaemonMsg::Output(b"after".to_vec())).unwrap();
            drop(tx);

            let (mut client, server) = UnixStream::pair().unwrap();
            let writer = spawn_writer(rx, server, Arc::new(crate::daemon::pane::OutputGate::new()));

            assert_eq!(
                DaemonMsg::read(&mut client).unwrap(),
                DaemonMsg::Output(b"before".to_vec()),
                "the first Output must not absorb bytes from beyond the Exited"
            );
            assert_eq!(
                DaemonMsg::read(&mut client).unwrap(),
                DaemonMsg::Exited { code: Some(0) },
                "the interrupting message keeps its place in the sequence"
            );
            assert_eq!(
                DaemonMsg::read(&mut client).unwrap(),
                DaemonMsg::Output(b"after".to_vec())
            );
            assert!(DaemonMsg::read(&mut client).is_err());
            writer.join().unwrap();
        }

        #[test]
        fn spawn_writer_exits_on_write_failure_while_sender_is_alive() {
            let (tx, rx) = mpsc::channel::<DaemonMsg>();
            let (client, server) = UnixStream::pair().unwrap();
            let writer = spawn_writer(rx, server, Arc::new(crate::daemon::pane::OutputGate::new()));

            drop(client);

            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
            while !writer.is_finished() && std::time::Instant::now() < deadline {
                let _ = tx.send(DaemonMsg::Output(b"into the void".to_vec()));
                thread::sleep(std::time::Duration::from_millis(5));
            }
            assert!(
                writer.is_finished(),
                "writer must exit once the socket write fails, without waiting for channel close"
            );
            writer.join().unwrap();
            drop(tx);
        }

        #[test]
        fn a_closed_writer_channel_wakes_the_controller_parked_in_read() {
            let (client, server) = UnixStream::pair().unwrap();
            let mut reader = server.try_clone().expect("clone the read half");
            let (tx, rx) = mpsc::channel::<DaemonMsg>();
            let writer = spawn_writer(rx, server, Arc::new(crate::daemon::pane::OutputGate::new()));

            // Exactly where run_stream sits between frames.
            let parked = thread::spawn(move || {
                let mut buf = [0u8; 64];
                std::io::Read::read(&mut reader, &mut buf).ok()
            });

            // A handover: the pane seats a new controller and drops this one's
            // Sender. Nothing else happens — no poll, no timeout.
            drop(tx);

            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
            while !parked.is_finished() && std::time::Instant::now() < deadline {
                thread::sleep(std::time::Duration::from_millis(5));
            }
            assert!(
                parked.is_finished(),
                "a displaced controller must be woken by the writer's shutdown; \
                 if this hangs, run_stream is back to polling for the handover"
            );
            assert_eq!(
                parked.join().unwrap(),
                Some(0),
                "the woken read must report EOF, not a partial frame"
            );
            writer.join().unwrap();
            drop(client);
        }
    }
}
