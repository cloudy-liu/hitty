//! A create request is consumed durably before it can start a terminal.
//! The client saves its reserved pane in the layout before consuming it.
use std::collections::BTreeMap;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

static JOURNAL: Mutex<()> = Mutex::new(());

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
enum State {
    Reserved,
    Started,
    Native,
    Closed,
}

fn path() -> anyhow::Result<std::path::PathBuf> {
    crate::core::config::config_path("spawn-reservations.json")
        .ok_or_else(|| anyhow::anyhow!("no profile directory for spawn reservations"))
}

fn read() -> anyhow::Result<BTreeMap<u64, State>> {
    match std::fs::read(path()?) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
        Err(e) => Err(e.into()),
    }
}

fn update(
    edit: impl FnOnce(&mut BTreeMap<u64, State>) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    let _guard = JOURNAL.lock().unwrap();
    let mut records = read()?;
    let before = records.clone();
    edit(&mut records)?;
    if records == before {
        return Ok(());
    }
    let path = path()?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    crate::core::config::write_atomic_private(&path, &serde_json::to_vec(&records)?)?;
    Ok(())
}

pub(super) fn next_id() -> anyhow::Result<u64> {
    let _guard = JOURNAL.lock().unwrap();
    Ok(read()?
        .keys()
        .next_back()
        .copied()
        .unwrap_or(0)
        .saturating_add(1))
}

pub(super) fn reserve(pane: u64) -> anyhow::Result<()> {
    update(|records| {
        anyhow::ensure!(
            !records.contains_key(&pane),
            "pane %{pane} is already reserved"
        );
        records.insert(pane, State::Reserved);
        Ok(())
    })
}

pub(super) fn begin(pane: u64) -> anyhow::Result<()> {
    update(|records| {
        anyhow::ensure!(
            records.get(&pane) == Some(&State::Reserved),
            "pane %{pane} has no unused spawn reservation; reconnect or close it explicitly"
        );
        records.insert(pane, State::Started);
        Ok(())
    })
}

// A pre-creation failure that never reached hc_lifecycle::begin leaves the
// saved reservation reusable on Retry instead of wedging it in Started.
pub(super) fn revert_unused(pane: u64) -> anyhow::Result<()> {
    update(|records| {
        if records.get(&pane) == Some(&State::Started) {
            records.insert(pane, State::Reserved);
        }
        Ok(())
    })
}

pub(super) fn retains(pane: u64) -> anyhow::Result<bool> {
    let _guard = JOURNAL.lock().unwrap();
    Ok(matches!(
        read()?.get(&pane),
        Some(State::Reserved | State::Started)
    ))
}

pub(super) fn unused(pane: u64) -> anyhow::Result<bool> {
    let _guard = JOURNAL.lock().unwrap();
    Ok(read()?.get(&pane) == Some(&State::Reserved))
}

// A proven native fallback may use the established native restore behavior.
pub(super) fn mark_native(pane: u64) -> anyhow::Result<()> {
    update(|records| {
        if records.get(&pane) == Some(&State::Started) {
            records.insert(pane, State::Native);
        }
        Ok(())
    })
}

pub(super) fn close(pane: u64) -> anyhow::Result<()> {
    update(|records| {
        if records.contains_key(&pane) {
            records.insert(pane, State::Closed);
        }
        Ok(())
    })
}
