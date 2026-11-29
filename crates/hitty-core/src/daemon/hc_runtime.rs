//! User-facing setup for the local herdr-core runtime. Discovery is passive;
//! only an explicit enable action connects to the shared core.

use crate::core::config::Config;
use std::ops::ControlFlow;
use std::path::Path;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::{fs, io::Read};

pub const INSTALL_VERSION: &str = "0.1.21";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Runtime {
    pub path: PathBuf,
    pub version: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Availability {
    Missing,
    Compatible(Runtime),
    Incompatible { path: PathBuf, reason: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Progress {
    Checking,
    Downloading { received: u64, total: Option<u64> },
    Verifying,
    Installing,
    Connecting,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailureKind {
    Cancelled,
    Incompatible,
    Download,
    Verification,
    Installation,
    LiveCore,
    Unsupported,
}

#[derive(Clone, Debug)]
pub struct SetupError {
    pub kind: FailureKind,
    pub detail: String,
}

impl std::fmt::Display for SetupError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.detail.fmt(f)
    }
}
impl std::error::Error for SetupError {}

impl SetupError {
    fn new(kind: FailureKind, detail: impl ToString) -> Self {
        Self {
            kind,
            detail: detail.to_string(),
        }
    }
}

/// Only produced after the binary and the live core pass compatibility checks.
pub struct PreparedRuntime(Runtime);

impl PreparedRuntime {
    pub fn runtime(&self) -> &Runtime {
        &self.0
    }

    pub fn activate(&self, config: &mut Config) -> std::io::Result<()> {
        save_selection(config, "herdr-core")
    }
}

pub fn select_builtin(config: &mut Config) -> std::io::Result<()> {
    save_selection(config, "native")
}

fn save_selection(config: &mut Config, engine: &str) -> std::io::Result<()> {
    let mut next = config.clone();
    next.pane_engine = Some(engine.to_string());
    next.try_save()?;
    *config = next;
    Ok(())
}

fn cancelled(cancel: &AtomicBool) -> Result<(), SetupError> {
    if cancel.load(Ordering::Relaxed) {
        Err(SetupError::new(FailureKind::Cancelled, "Setup cancelled"))
    } else {
        Ok(())
    }
}

pub struct RuntimeManager {
    profile: PathBuf,
    candidates: Vec<PathBuf>,
}

impl RuntimeManager {
    /// Explicit paths make setup usable by both Settings and isolated callers.
    pub fn new(profile: PathBuf, candidates: Vec<PathBuf>) -> Self {
        Self {
            profile,
            candidates,
        }
    }

    pub fn for_current_profile() -> Result<Self, SetupError> {
        let profile = crate::core::config::config_dir_path().ok_or_else(|| {
            SetupError::new(
                FailureKind::Installation,
                "No Hitty config directory is available",
            )
        })?;
        Ok(Self::new(profile, installed_candidates()))
    }

    fn destination(&self) -> PathBuf {
        self.profile
            .join("runtimes/herdr-core")
            .join(INSTALL_VERSION)
    }

    pub(crate) fn managed_binary(&self) -> PathBuf {
        self.destination().join(managed_executable())
    }

    pub fn discover(&self) -> Availability {
        self.discover_for_version(INSTALL_VERSION)
    }

    pub(crate) fn discover_for_version(&self, minimum: &str) -> Availability {
        for path in self
            .candidates
            .iter()
            .chain(std::iter::once(&self.managed_binary()))
        {
            if !path.exists() {
                continue;
            }
            match super::hc::validate_hc(path) {
                Ok(version) if super::hc::version_lt(&version, minimum) => {
                    return Availability::Incompatible {
                        path: path.clone(),
                        reason: format!("hc {version} is older than {minimum}"),
                    };
                }
                Ok(version) => {
                    return Availability::Compatible(Runtime {
                        path: path.clone(),
                        version,
                    });
                }
                Err(error) => {
                    return Availability::Incompatible {
                        path: path.clone(),
                        reason: error.to_string(),
                    };
                }
            }
        }
        Availability::Missing
    }

    pub fn prepare<F>(
        &self,
        download: F,
        cancel: &AtomicBool,
        progress: &dyn Fn(Progress),
    ) -> Result<PreparedRuntime, SetupError>
    where
        F: FnOnce(&str, &dyn Fn(u64, Option<u64>) -> ControlFlow<()>) -> Result<Vec<u8>, String>,
    {
        cancelled(cancel)?;
        progress(Progress::Checking);
        let runtime = match self.discover() {
            Availability::Compatible(runtime) => runtime,
            Availability::Incompatible { path, reason } => {
                return Err(SetupError::new(
                    FailureKind::Incompatible,
                    format!("{}: {reason}", path.display()),
                ));
            }
            Availability::Missing => self.install(download, cancel, progress)?,
        };
        cancelled(cancel)?;
        progress(Progress::Connecting);
        super::hc::validate_live(&runtime.path)
            .map_err(|error| SetupError::new(FailureKind::LiveCore, format!("{error:#}")))?;
        cancelled(cancel)?;
        Ok(PreparedRuntime(runtime))
    }

    /// Install the reviewed distribution without starting or changing a core.
    pub fn install<F>(
        &self,
        download: F,
        cancel: &AtomicBool,
        progress: &dyn Fn(Progress),
    ) -> Result<Runtime, SetupError>
    where
        F: FnOnce(&str, &dyn Fn(u64, Option<u64>) -> ControlFlow<()>) -> Result<Vec<u8>, String>,
    {
        cancelled(cancel)?;
        match self.discover() {
            Availability::Compatible(runtime) => return Ok(runtime),
            Availability::Incompatible { path, reason } => {
                return Err(SetupError::new(
                    FailureKind::Incompatible,
                    format!("{}: {reason}", path.display()),
                ));
            }
            Availability::Missing => {}
        }
        let (asset, digest) = release_asset()?;
        let url = format!("https://releases.herdr.dev/core/{INSTALL_VERSION}/{asset}");
        progress(Progress::Downloading {
            received: 0,
            total: None,
        });
        let bytes = download(&url, &|received, total| {
            progress(Progress::Downloading { received, total });
            if cancel.load(Ordering::Relaxed) {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        })
        .map_err(|error| {
            SetupError::new(
                if cancel.load(Ordering::Relaxed) {
                    FailureKind::Cancelled
                } else {
                    FailureKind::Download
                },
                error,
            )
        })?;
        cancelled(cancel)?;
        progress(Progress::Verifying);
        super::install::checksums::verify(&format!("{digest}  {asset}"), asset, &bytes)
            .map_err(|error| SetupError::new(FailureKind::Verification, error))?;
        cancelled(cancel)?;
        progress(Progress::Installing);
        self.publish(&bytes, cancel)
    }

    fn publish(&self, bytes: &[u8], cancel: &AtomicBool) -> Result<Runtime, SetupError> {
        let destination = self.destination();
        let parent = destination.parent().unwrap();
        let install = || -> anyhow::Result<Runtime> {
            fs::create_dir_all(parent)?;
            // A unique sibling is never a partial installation. No shared
            // runtime is overwritten, even when two windows install at once.
            let stage = parent.join(format!(".stage-{}", uuid::Uuid::new_v4()));
            fs::create_dir(&stage)?;
            let _cleanup = StageCleanup(stage.clone());
            let archive = stage.join("release.archive");
            fs::write(&archive, bytes)?;
            let contents = stage.join("contents");
            fs::create_dir(&contents)?;
            for name in distribution_files() {
                cancelled(cancel)?;
                // Extract each fixed, reviewed entry to stdout. Archive
                // paths, links and permission bits never choose destinations.
                let payload = extract_entry(&archive, name)?;
                anyhow::ensure!(!payload.is_empty(), "release is missing {name}");
                let output = contents.join(name);
                fs::create_dir_all(output.parent().unwrap())?;
                fs::write(&output, payload)?;
            }
            let binary = contents.join(managed_executable());
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(
                    contents.join("herdr-core"),
                    fs::Permissions::from_mode(0o755),
                )?;
                fs::set_permissions(&binary, fs::Permissions::from_mode(0o755))?;
            }
            #[cfg(target_os = "macos")]
            verify_macos_bundle(&contents.join("Herdr Core.app"))?;
            let version = super::hc::validate_hc(&binary)?;
            anyhow::ensure!(
                version == INSTALL_VERSION,
                "verified archive reports hc {version}, expected {INSTALL_VERSION}"
            );
            cancelled(cancel)?;
            if destination.exists() {
                anyhow::bail!(
                    "{} already exists; retry discovery before installing",
                    destination.display()
                );
            }
            fs::rename(&contents, &destination)?;
            #[cfg(target_os = "macos")]
            {
                // Hidden profile directories are not indexed automatically.
                // Register only this verified app so privacy prompts can use
                // its signed identity; never run the upstream updater.
                let _ = Command::new("/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister")
                    .arg("-f").arg(destination.join("Herdr Core.app")).output();
            }
            Ok(Runtime {
                path: destination.join(managed_executable()),
                version,
            })
        };
        install().map_err(|error| {
            SetupError::new(
                if cancel.load(Ordering::Relaxed) {
                    FailureKind::Cancelled
                } else {
                    FailureKind::Installation
                },
                format!("{error:#}"),
            )
        })
    }
}

struct StageCleanup(PathBuf);
impl Drop for StageCleanup {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn managed_executable() -> &'static str {
    if cfg!(windows) {
        "herdr-core.exe"
    } else if cfg!(target_os = "macos") {
        "Herdr Core.app/Contents/MacOS/herdr-core"
    } else {
        "herdr-core"
    }
}

fn distribution_files() -> &'static [&'static str] {
    if cfg!(windows) {
        &[
            "herdr-core.exe",
            "conpty/conpty.dll",
            "conpty/x64/OpenConsole.exe",
            "LICENSE",
            "THIRD-PARTY-NOTICES/herdr-core.txt",
            "THIRD-PARTY-NOTICES/Microsoft.Windows.Console.ConPTY-LICENSE.txt",
            "THIRD-PARTY-NOTICES/Microsoft.Windows.Console.ConPTY-NOTICE.md",
        ]
    } else if cfg!(target_os = "macos") {
        &[
            "herdr-core",
            "LICENSE",
            "THIRD-PARTY-NOTICES",
            "Herdr Core.app/Contents/Info.plist",
            "Herdr Core.app/Contents/CodeResources",
            "Herdr Core.app/Contents/_CodeSignature/CodeResources",
            "Herdr Core.app/Contents/MacOS/herdr-core",
        ]
    } else {
        &["herdr-core", "LICENSE", "THIRD-PARTY-NOTICES"]
    }
}

#[cfg(target_os = "macos")]
fn verify_macos_bundle(bundle: &Path) -> anyhow::Result<()> {
    let output = Command::new("/usr/bin/codesign")
        .args(["--verify", "--strict", "-R",
            "=identifier \"dev.herdr.core\" and anchor apple generic and certificate leaf[subject.OU] = \"2W9652Q7QR\""])
        .arg(bundle).output()?;
    anyhow::ensure!(
        output.status.success(),
        "Herdr Core.app signature verification failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

fn extract_entry(archive: &Path, name: &str) -> anyhow::Result<Vec<u8>> {
    // System tar is already required by the supported OS distribution; keeping
    // extraction here avoids introducing or changing a dependency pin.
    let mut command = Command::new("tar");
    command
        .args(["-xOf"])
        .arg(archive)
        .arg(name)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    let mut child = command
        .spawn()
        .map_err(|error| anyhow::anyhow!("Cannot extract the release with tar: {error}"))?;
    let mut stdout = child.stdout.take().unwrap();
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let result = stdout
            .by_ref()
            .take(128 * 1024 * 1024 + 1)
            .read_to_end(&mut bytes);
        let _ = sender.send((result, bytes));
    });
    let result = receiver.recv_timeout(std::time::Duration::from_secs(30));
    let payload = match result {
        Ok((Ok(_), bytes)) if bytes.len() <= 128 * 1024 * 1024 => bytes,
        _ => {
            let _ = child.kill();
            let _ = child.wait();
            anyhow::bail!("Release extraction timed out or exceeded its size limit ({name})");
        }
    };
    anyhow::ensure!(
        child.wait()?.success(),
        "Cannot extract release entry {name}"
    );
    Ok(payload)
}

pub(crate) fn installed_candidates() -> Vec<PathBuf> {
    if let Some(path) = std::env::var_os("HITTY_HC_BIN") {
        return vec![PathBuf::from(path)];
    }
    let executable = if cfg!(windows) { "hc.exe" } else { "hc" };
    let mut candidates: Vec<_> = std::env::var_os("PATH")
        .map(|path| {
            std::env::split_paths(&path)
                .map(|directory| directory.join(executable))
                .collect()
        })
        .unwrap_or_default();
    #[cfg(windows)]
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        let dir = PathBuf::from(local).join("Programs/herdr-core");
        candidates.extend([dir.join("hc.exe"), dir.join("herdr-core.exe")]);
    }
    #[cfg(not(windows))]
    {
        if let Some(home) = std::env::var_os("HOME") {
            candidates.extend([
                PathBuf::from(&home).join(".local/bin/hc"),
                PathBuf::from(&home).join(".cargo/bin/hc"),
            ]);
        }
        candidates.extend([
            PathBuf::from("/usr/local/bin/hc"),
            PathBuf::from("/opt/homebrew/bin/hc"),
        ]);
    }
    candidates
}

fn release_asset() -> Result<(&'static str, &'static str), SetupError> {
    // Reviewed manifest: releases.herdr.dev/core/0.1.21/manifest.json.
    // Do not fetch a moving latest manifest or execute the upstream updater.
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64") => Ok((
            "herdr-core-windows-x86_64.zip",
            "a8984634c35b58ba82d0aec078d5a5e6004da01d5a25b3daf822ab5e31c7312b",
        )),
        ("linux", "x86_64") => Ok((
            "herdr-core-linux-x86_64.tar.gz",
            "78424755c10a40dde38a0bdb55c20ac19706e9ae05ed68fc2acf1fcff0d941c1",
        )),
        ("linux", "aarch64") => Ok((
            "herdr-core-linux-aarch64.tar.gz",
            "e844a2bfab48a226097679d076bc83042fe57fccef5387ef802e5b24e78b529a",
        )),
        ("macos", "x86_64") => Ok((
            "herdr-core-macos-x86_64.tar.gz",
            "e377e1d342cddce0346da5b2f3c281b9701e4731c00024c7c5028265e77a217f",
        )),
        ("macos", "aarch64") => Ok((
            "herdr-core-macos-aarch64.tar.gz",
            "1ab38dd9270f63a8f794d6d60e8702eb0d1c85a72bda85d735e5eea43f05ffed",
        )),
        _ => Err(SetupError::new(
            FailureKind::Unsupported,
            "No reviewed herdr-core release for this platform",
        )),
    }
}
