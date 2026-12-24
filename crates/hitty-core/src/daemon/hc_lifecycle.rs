//! Durable ownership and close intentions, independent of layout and selection.
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use super::hc::{self, Core, Terminal};

static JOURNAL: Mutex<()> = Mutex::new(());

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) struct Identity {
    pub pane: u64,
    pub owner: String,
    pub terminal: Option<String>,
    #[serde(default)]
    pub closed: bool,
    #[serde(default)]
    pub cleaned: bool,
}

fn path() -> anyhow::Result<std::path::PathBuf> {
    crate::core::config::config_path("hc-panes.json")
        .ok_or_else(|| anyhow::anyhow!("no profile directory for hc terminal identity"))
}

fn read() -> anyhow::Result<Vec<Identity>> {
    match std::fs::read(path()?) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e.into()),
    }
}

pub(crate) fn identities() -> anyhow::Result<Vec<Identity>> {
    let _guard = JOURNAL.lock().unwrap();
    read()
}

fn update(pane: u64, edit: impl FnOnce(&mut Identity) -> anyhow::Result<()>) -> anyhow::Result<()> {
    let _guard = JOURNAL.lock().unwrap();
    let mut records = read()?;
    let owner = hc::owner_key();
    let index = match records
        .iter()
        .position(|r| r.pane == pane && r.owner == owner)
    {
        Some(index) => index,
        None => {
            records.push(Identity {
                pane,
                owner,
                terminal: None,
                closed: false,
                cleaned: false,
            });
            records.len() - 1
        }
    };
    edit(&mut records[index])?;
    let path = path()?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    crate::core::config::write_atomic_private(&path, &serde_json::to_vec_pretty(&records)?)?;
    Ok(())
}

/// Persist before terminal.run, so a lost reply can only reconcile this pane.
pub(crate) fn begin(pane: u64) -> anyhow::Result<()> {
    update(pane, |identity| {
        anyhow::ensure!(!identity.closed, "hc pane %{pane} was explicitly closed");
        anyhow::ensure!(
            identity.terminal.is_none(),
            "hc pane %{pane} retains an existing terminal; refusing a replacement shell"
        );
        Ok(())
    })
}

pub(crate) fn remember(pane: u64, terminal: &Terminal) -> anyhow::Result<()> {
    anyhow::ensure!(
        owns(terminal, pane, &hc::owner_key()),
        "hc terminal ownership does not match pane %{pane}"
    );
    update(pane, |identity| {
        anyhow::ensure!(!identity.closed, "hc pane %{pane} was explicitly closed");
        anyhow::ensure!(
            identity
                .terminal
                .as_ref()
                .is_none_or(|t| t == &terminal.address),
            "hc pane %{pane} has a different saved terminal"
        );
        identity.terminal = Some(terminal.address.clone());
        Ok(())
    })
}

pub(crate) fn owns(terminal: &Terminal, pane: u64, owner: &str) -> bool {
    !terminal.address.contains('/')
        && terminal.labels.get(hc::LABEL_PANE) == Some(&format!("%{pane}"))
        && terminal.labels.get(hc::LABEL_OWNER).map(String::as_str) == Some(owner)
}

pub(crate) fn close(pane: u64) -> anyhow::Result<()> {
    update(pane, |identity| {
        identity.closed = true;
        identity.cleaned = false;
        Ok(())
    })
}

/// A tombstone stays even after removal. Old snapshots cannot resurrect it and
/// a newly allocated hc address cannot authorize killing somebody else's work.
pub(crate) fn cleanup(core: &Core, identity: &Identity) -> anyhow::Result<()> {
    anyhow::ensure!(
        identity.closed && identity.owner == hc::owner_key(),
        "hc cleanup has no owned close intention"
    );
    let terminal = match &identity.terminal {
        Some(address) => match core.get(address) {
            Ok(terminal) => Some(terminal),
            Err(e) if hc::gone(&e) => None,
            Err(e) => return Err(e),
        },
        None => core.find_by_pane_labels(identity.pane, &identity.owner)?,
    };
    // A run whose reply was lost can appear after this list query. Absence
    // without an acknowledged address cannot settle its saved close.
    let settled_address = terminal
        .as_ref()
        .map(|t| t.address.clone())
        .or_else(|| identity.terminal.clone());
    if let Some(terminal) = terminal {
        anyhow::ensure!(
            owns(&terminal, identity.pane, &identity.owner),
            "hc close refused changed ownership of {}",
            terminal.address
        );
        if terminal.state != "finished" {
            core.kill(&terminal.address)?;
        }
        core.remove(&terminal.address)?;
    }
    let Some(address) = settled_address else {
        return Ok(());
    };
    crate::daemon::history::retire(identity.pane);
    update(identity.pane, |identity| {
        identity.terminal = Some(address);
        identity.cleaned = true;
        Ok(())
    })?;
    Ok(())
}
