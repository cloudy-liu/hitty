use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::thread::JoinHandle;
use std::time::Duration;

use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};

use crate::core::kitty_graphics::{GraphicsSniffer, Segment, Sniffed};
use crate::core::machine::{AgentActivity, AgentActivityKind, activity_now_ms};
use crate::core::osc::{OscTokenizer, percent_decode};
use crate::daemon::protocol::{
    AuthResponse, DaemonMsg, MAX_FRAME, NativeSshSpec, PaneInfo, RemoteContext, RemoteKind,
    ShellSpec, WinSize,
};
use crate::daemon::shell_integration;
use crate::daemon::startup_query::{self, StartupQuery};

mod managed_ssh;
use managed_ssh::ManagedSshProxy;

#[cfg(windows)]
fn default_prog() -> CommandBuilder {
    CommandBuilder::new(crate::core::shells::windows_default_shell())
}

#[cfg(not(windows))]
fn default_prog() -> CommandBuilder {
    default_prog_with_override(detected_shell_override())
}

#[cfg(not(windows))]
fn default_prog_with_override(shell_override: Option<String>) -> CommandBuilder {
    let cmd = CommandBuilder::new_default_prog();
    let portable_shell = cmd.get_shell();
    if let Some(shell) = shell_override.filter(|shell| shell != &portable_shell) {
        return CommandBuilder::new(&shell);
    }
    cmd
}

#[cfg(not(windows))]
fn detected_shell_override() -> Option<String> {
    let path = std::env::var_os(crate::daemon::DETECTED_SHELL_ENV)?;
    usable_shell_path(path)
}

#[cfg(not(windows))]
fn usable_shell_path(path: std::ffi::OsString) -> Option<String> {
    let path = PathBuf::from(path);
    if path.as_os_str().is_empty() || !path.is_file() {
        return None;
    }
    path.into_os_string().into_string().ok()
}

#[cfg(windows)]
fn default_shell_name(_cmd: &CommandBuilder) -> String {
    crate::core::shells::windows_default_shell().to_string()
}

#[cfg(not(windows))]
fn default_shell_name(cmd: &CommandBuilder) -> String {
    cmd.get_shell()
}

#[cfg_attr(test, derive(Debug, PartialEq, Eq))]
struct ChosenShell {
    program: String,
    args: Vec<String>,
    args_are_hitty_defaults: bool,
}

fn has_custom_args(chosen: Option<&ChosenShell>) -> bool {
    chosen.is_some_and(|c| !c.args.is_empty() && !c.args_are_hitty_defaults)
}

fn choose_shell(
    spawn_override: Option<ShellSpec>,
    configured: Option<(String, Vec<String>)>,
) -> Option<ChosenShell> {
    spawn_override
        .map(|s| ChosenShell {
            program: s.program,
            args: s.args,
            args_are_hitty_defaults: s.args_are_hitty_defaults,
        })
        .or_else(|| {
            configured.map(|(program, args)| ChosenShell {
                program,
                args,
                args_are_hitty_defaults: false,
            })
        })
}

fn apply_shell_integration(
    cmd: &mut CommandBuilder,
    resolved_program: &str,
    integration: &shell_integration::Injection,
) {
    if integration.replaces_argv || (cmd.is_default_prog() && !integration.args.is_empty()) {
        *cmd = CommandBuilder::new(resolved_program);
    }
    cmd.args(&integration.args);
    for (k, v) in &integration.env {
        cmd.env(k, v);
    }
}

struct SpawnConfig {
    cmd: CommandBuilder,
    initial_cwd: Option<PathBuf>,
    integration_dir: Option<PathBuf>,
    remote: Option<RemoteContext>,
    /// The shell this pane actually got, after the override and the config have
    /// been resolved against each other. Recorded so the machine tree can name
    /// it — see [`crate::core::machine::PaneRecord::shell`].
    shell: Option<ShellSpec>,
}

/// Why a configured shell cannot be run, in one sentence, before anything
/// tries. Without it a missing program arrives at the window wrapped four
/// deep — "daemon refused Spawn: spawn failed: Unable to spawn … (ENOENT: No
/// such file or directory)" — and the one fact that matters is buried in it.
///
/// Only a program given as a path can be checked here; a bare name is resolved
/// through PATH by the OS, and guessing at that would be worse than silence.
fn shell_program_problem(program: &str) -> Option<String> {
    let path = std::path::Path::new(program);
    if path.components().count() < 2 {
        return None;
    }
    let Ok(meta) = std::fs::metadata(path) else {
        return Some(format!("no such shell on this machine: {program}"));
    };
    if meta.is_dir() {
        return Some(format!("the configured shell is a directory: {program}"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o111 == 0 {
            return Some(format!("the configured shell is not executable: {program}"));
        }
    }
    None
}

fn build_spawn_config(
    pane: u64,
    cwd: Option<PathBuf>,
    shell: Option<ShellSpec>,
    workspace: Option<&str>,
    config: &crate::core::config::Config,
) -> anyhow::Result<SpawnConfig> {
    let initial_cwd = initial_working_directory(cwd, config);
    let configured = choose_shell(
        shell,
        config
            .shell
            .as_ref()
            .map(|s| (s.program.clone(), s.args.clone())),
    );
    if let Some(problem) = configured
        .as_ref()
        .and_then(|c| shell_program_problem(&c.program))
    {
        anyhow::bail!(problem);
    }
    let remote = wsl_remote_context(configured.as_ref());
    // Taken before the chosen shell is consumed by the command builder: what
    // goes in the tree is what was resolved here, not the possibly-empty
    // override the caller sent.
    let shell = configured.as_ref().map(|c| ShellSpec {
        program: c.program.clone(),
        args: c.args.clone(),
        args_are_hitty_defaults: c.args_are_hitty_defaults,
    });
    let (cmd, integration_dir) =
        build_shell_command(configured, &initial_cwd, pane, workspace, config)?;
    Ok(SpawnConfig {
        cmd,
        initial_cwd,
        integration_dir,
        remote,
        shell,
    })
}

fn wsl_remote_context(shell: Option<&ChosenShell>) -> Option<RemoteContext> {
    if !cfg!(windows) {
        return None;
    }
    let chosen = shell?;
    let base = std::path::Path::new(&chosen.program)
        .file_name()?
        .to_str()?
        .to_ascii_lowercase();
    if base.strip_suffix(".exe").unwrap_or(&base) != "wsl" {
        return None;
    }
    Some(RemoteContext {
        kind: RemoteKind::Wsl,
        argv: Vec::new(),
        // No `--distribution` means wsl.exe launches the default distro —
        // name it here, so every consumer of the context (the `\\wsl$`
        // completion route, paste-path rewriting, host labels) gets a real
        // distro instead of an empty placeholder.
        target: shell_integration::wsl_distro(&chosen.args)
            .or_else(crate::core::shells::default_wsl_distro)
            .unwrap_or_default(),
    })
}

fn build_shell_command(
    configured: Option<ChosenShell>,
    initial_cwd: &Option<PathBuf>,
    pane: u64,
    workspace: Option<&str>,
    config: &crate::core::config::Config,
) -> anyhow::Result<(CommandBuilder, Option<PathBuf>)> {
    let mut cmd = match &configured {
        Some(chosen) => {
            let mut c = CommandBuilder::new(&chosen.program);
            c.args(&chosen.args);
            c
        }
        None => default_prog(),
    };
    let resolved_program = match &configured {
        Some(chosen) => chosen.program.clone(),
        None => default_shell_name(&cmd),
    };

    let integration = shell_integration::setup(
        Some(&resolved_program),
        configured.as_ref().map_or(&[][..], |c| c.args.as_slice()),
        has_custom_args(configured.as_ref()),
    );
    if let Some(integration) = &integration {
        apply_shell_integration(&mut cmd, &resolved_program, integration);
    }
    let mut integration_dir = integration.as_ref().and_then(|i| i.dir.clone());
    let launched = launched_shell_program(&cmd, &resolved_program);
    let extra_env = &config.env;
    apply_common_command_setup(&mut cmd, initial_cwd, pane, workspace, &launched, extra_env);
    // The Windows registry refresh runs after integration setup. Reapply
    // integration-owned values without outranking an explicit hitty `env`
    // override, and merge list-valued additions with the pane's final value.
    if let Some(integration) = &integration {
        pin_integration_env(&mut cmd, integration, extra_env);
    }
    #[cfg(windows)]
    if config.restore_agent_sessions
        && let Err(error) = crate::daemon::codex_launch::prepare(
            &mut cmd,
            &resolved_program,
            pane,
            &mut integration_dir,
        )
    {
        log::warn!("could not prepare pane {pane}'s Codex launcher: {error}");
    }
    Ok((cmd, integration_dir))
}

fn pin_integration_env(
    cmd: &mut CommandBuilder,
    integration: &shell_integration::Injection,
    extra_env: &std::collections::HashMap<String, String>,
) {
    for (k, v) in &integration.env {
        if configured_env_value(extra_env, k).is_none() {
            cmd.env(k, v);
        }
    }
    for list in &integration.env_lists {
        let current = configured_env_value(extra_env, &list.key)
            .cloned()
            .or_else(|| {
                cmd.get_env(&list.key)
                    .and_then(|value| value.to_str())
                    .map(str::to_string)
            })
            .or_else(|| std::env::var(&list.key).ok())
            .unwrap_or_default();
        cmd.env(&list.key, list.merged(&current));
    }
}

fn configured_env_value<'a>(
    extra_env: &'a std::collections::HashMap<String, String>,
    key: &str,
) -> Option<&'a String> {
    extra_env.iter().find_map(|(candidate, value)| {
        let same = if cfg!(windows) {
            candidate.eq_ignore_ascii_case(key)
        } else {
            candidate == key
        };
        same.then_some(value)
    })
}

/// The program the pane is really about to exec.
///
/// `resolved_program` is what hitty *decided* to run before shell integration
/// had its say, and for a default-prog builder that decision is
/// `CommandBuilder::get_shell()` — the passwd entry — even when
/// `default_prog()` swapped the builder for the shell that launched the daemon.
/// argv survives every rewrite on the way here, including the one an
/// argv-replacing injection performs, so it is the honest answer. An empty argv
/// means the builder is still the untouched default prog, which is precisely
/// the case `resolved_program` already describes.
fn launched_shell_program(cmd: &CommandBuilder, resolved_program: &str) -> String {
    cmd.get_argv()
        .first()
        .map(|argv0| argv0.to_string_lossy().into_owned())
        .unwrap_or_else(|| resolved_program.to_string())
}

fn initial_working_directory(
    cwd: Option<PathBuf>,
    config: &crate::core::config::Config,
) -> Option<PathBuf> {
    if let Some(dir) = cwd.as_ref().filter(|d| d.is_dir()) {
        return Some(dir.clone());
    }
    let fallback = std::env::current_dir()
        .ok()
        .filter(|d| d != std::path::Path::new("/"))
        .or_else(|| std::env::var_os("HOME").map(std::path::PathBuf::from));
    let forced = config.working_directory_base();
    // A configured "Start in" path that is not a directory can never win the
    // pick below, so every new pane silently lands on the fallback and the
    // mistyped path reads as a hitty bug (#601). Settings refuses to save one
    // now, but a hand-edited config.json can still hold one — name it, with
    // the reason, at the moment it actually costs something (an explicit cwd
    // that resolves never consults the config, so that case stays quiet).
    if let Some(dir) = &forced {
        if !dir.is_dir() && cwd.as_ref().is_none_or(|d| !d.is_dir()) {
            log::warn!(
                "configured working directory {} is not a directory; new panes fall back",
                dir.display()
            );
        }
    }
    [cwd, forced, fallback]
        .into_iter()
        .flatten()
        .find(|d| d.is_dir())
}

#[cfg(any(target_os = "macos", test))]
fn locale_fallback_is_needed(
    extra_env: &std::collections::HashMap<String, String>,
    mut inherited: impl FnMut(&str) -> Option<String>,
) -> bool {
    ["LC_ALL", "LC_CTYPE", "LANG"].iter().all(|key| {
        !extra_env.contains_key(*key) && inherited(key).as_deref().is_none_or(str::is_empty)
    })
}

#[cfg(target_os = "macos")]
const LOCALE_DEFINITION_DIR: &str = "/usr/share/locale";

#[cfg(any(target_os = "macos", test))]
const FALLBACK_CHARACTER_LOCALES: [&str; 2] = ["C.UTF-8", "en_US.UTF-8"];

/// The variable the locale fallback sets.
///
/// It has to be one a shell consults for *every* category. `LC_CTYPE` alone
/// fixes character handling and leaves collation, time and numbers at `C`; a
/// shell that then asks `setlocale(LC_COLLATE, "")` finds no variable to read
/// and bash warns `setlocale: LC_COLLATE: cannot change locale ()` once per
/// category. (zsh and fish swallow the failure, so they look fine while being
/// just as half-configured.) `LC_ALL` would also cover everything, but it wins
/// over every `LC_*` the user's own rc files set afterwards — `LANG` loses to
/// them, which is what a fallback should do.
#[cfg(any(target_os = "macos", test))]
const LOCALE_FALLBACK_KEY: &str = "LANG";

#[cfg(any(target_os = "macos", test))]
fn character_locale(identifier: Option<&str>, exists: impl Fn(&str) -> bool) -> Option<String> {
    identifier
        .and_then(posix_locale_stem)
        .map(|stem| format!("{stem}.UTF-8"))
        .into_iter()
        .chain(FALLBACK_CHARACTER_LOCALES.iter().map(|s| (*s).to_string()))
        .find(|candidate| exists(candidate))
}

#[cfg(any(target_os = "macos", test))]
fn posix_locale_stem(identifier: &str) -> Option<String> {
    let base = identifier.split('@').next()?;
    let mut parts = base.split(['_', '-']).filter(|s| !s.is_empty());
    let language = parts
        .next()
        .filter(|l| (2..=3).contains(&l.len()) && l.chars().all(|c| c.is_ascii_alphabetic()))?;
    let region = parts.next_back().filter(|r| {
        (r.len() == 2 && r.chars().all(|c| c.is_ascii_alphabetic()))
            || (r.len() == 3 && r.chars().all(|c| c.is_ascii_digit()))
    })?;
    Some(format!(
        "{}_{}",
        language.to_ascii_lowercase(),
        region.to_ascii_uppercase()
    ))
}

#[cfg(target_os = "macos")]
fn system_locale_identifier() -> Option<String> {
    use core_foundation::base::TCFType;
    use core_foundation::string::{CFString, CFStringRef};
    use std::os::raw::c_void;

    type CFLocaleRef = *const c_void;
    unsafe extern "C" {
        fn CFLocaleCopyCurrent() -> CFLocaleRef;
        fn CFLocaleGetIdentifier(locale: CFLocaleRef) -> CFStringRef;
        fn CFRelease(cf: *const c_void);
    }

    unsafe {
        let locale = CFLocaleCopyCurrent();
        if locale.is_null() {
            return None;
        }
        let identifier = CFLocaleGetIdentifier(locale);
        let out =
            (!identifier.is_null()).then(|| CFString::wrap_under_get_rule(identifier).to_string());
        CFRelease(locale);
        out
    }
}

const TERM_PROGRAM_NAME: &str = "hitty";

/// The config dir this server runs on, not a socket path.
///
/// A client needs *two* endpoints — control and pane — and they are derived
/// from the config dir by rules that already live in this crate
/// (`control_socket_path`, `transport::socket_path_for`), including a hashed
/// fallback when the directory is too long for `sun_path`. Publishing one
/// socket path and letting the client reconstruct the other from it means a
/// second, independent derivation that can and did disagree with the first.
/// Publishing the directory instead means a CLI in this shell resolves both
/// endpoints with the very same functions the server used to open them.
const HITTY_CONFIG_DIR_ENV: &str = "HITTY_CONFIG_DIR";
const HITTY_PANE_ENV: &str = "HITTY_PANE";
const HITTY_WS_ENV: &str = "HITTY_WS";

fn config_dir_env() -> Option<String> {
    crate::core::config::config_dir_path().map(|p| p.display().to_string())
}

/// The shell the pane is running, not the one the passwd entry names.
///
/// Everything that spawns "the user's shell" — tmux's `default-shell`, `sudo
/// -s`, an editor's `!` escape, a coding agent picking a quoting dialect —
/// reads `$SHELL`. A GUI launch inherits the login session's snapshot of it,
/// so a pane told to run fish still advertised `/bin/zsh` and every one of
/// those consumers walked off into the wrong shell (#342). Inside a pane, the
/// shell hitty was told to run *is* the user's shell, so that is what we name.
///
/// Note this is the opposite direction from `shells::login_shell()`, which
/// deliberately ignores `$SHELL` in favour of passwd: that answers "which
/// shell did the user log in with", which is still the login shell. This
/// answers "which shell is this pane", which is not the same question.
const SHELL_ENV: &str = "SHELL";

/// The absolute path to name in `$SHELL`, or `None` when there is none to
/// promise.
///
/// `$SHELL` is a POSIX contract, so the path rules here are POSIX ones rather
/// than the host's — this only ever describes a pane on a unix daemon (see the
/// caller), and hard-coding them keeps the resolution testable on any host.
///
/// A configured command may be bare (`fish`), because a bare command is what
/// the shell inventory keeps when it wants PATH to decide which install wins.
/// Consumers of `$SHELL` exec it directly, and many of them do so with a PATH
/// of their own, so a bare name there is not the same binary the pane runs.
/// Resolve it the way exec would, against the PATH the pane will inherit, and
/// leave `$SHELL` untouched when that finds nothing — a stale but honest login
/// shell beats a name that resolves somewhere else.
fn shell_env_path(
    program: &str,
    path_var: impl FnOnce() -> Option<String>,
    is_file: impl Fn(&str) -> bool,
) -> Option<String> {
    let program = program.trim();
    if program.is_empty() {
        return None;
    }
    if program.starts_with('/') {
        return Some(program.to_string());
    }
    // Anything else with a separator is relative to a working directory, and
    // the reader's is not necessarily the pane's. Only a bare name is worth
    // resolving.
    if program.contains('/') {
        return None;
    }
    path_var()?
        .split(':')
        .filter(|dir| dir.starts_with('/'))
        .map(|dir| format!("{}/{program}", dir.trim_end_matches('/')))
        .find(|candidate| is_file(candidate))
}

const CAPABILITY_ENV: [&str; 2] = ["TERM", "COLORTERM"];

fn names_capability_env(key: &str) -> bool {
    CAPABILITY_ENV.iter().any(|cap| {
        if cfg!(windows) {
            key.eq_ignore_ascii_case(cap)
        } else {
            key == *cap
        }
    })
}

fn pane_environment(
    extra_env: &std::collections::HashMap<String, String>,
    // Only Windows has a use for it — see the `COLORFGBG` block below.
    #[cfg_attr(not(windows), allow(unused_variables))] dark: bool,
    pane: u64,
    workspace: Option<&str>,
    shell: &str,
) -> Vec<(String, String)> {
    let version = env!("CARGO_PKG_VERSION");
    let mut env = vec![
        ("TERM".to_string(), "xterm-256color".to_string()),
        ("COLORTERM".to_string(), "truecolor".to_string()),
        (
            crate::core::agent_hooks::HITTY_ENV_MARKER.to_string(),
            version.to_string(),
        ),
        ("TERM_PROGRAM".to_string(), TERM_PROGRAM_NAME.to_string()),
        ("TERM_PROGRAM_VERSION".to_string(), version.to_string()),
        (HITTY_PANE_ENV.to_string(), pane.to_string()),
    ];
    #[cfg(windows)]
    if !extra_env
        .keys()
        .any(|key| key.eq_ignore_ascii_case("COLORFGBG"))
    {
        // The bundled ConPTY forwards OSC 11 queries, so this is no longer the
        // only answer a Windows pane gets — but the in-box conhost still
        // swallows them, and that is what a build without `conpty.dll` beside
        // it runs on. Keep the conventional fallback hint for that case, and
        // for applications that never learned to ask. An explicit user override
        // still wins, below.
        let colorfgbg = if dark { "15;0" } else { "0;15" };
        env.push(("COLORFGBG".to_string(), colorfgbg.to_string()));
    }
    if let Some(ws) = workspace {
        env.push((HITTY_WS_ENV.to_string(), ws.to_string()));
    }
    if let Some(dir) = config_dir_env() {
        env.push((HITTY_CONFIG_DIR_ENV.to_string(), dir));
    }
    // Names the pane's own history file; the integration snippet is what
    // decides to use it, once the user's rc has said where their history was.
    if let Some((key, value)) = crate::daemon::history::env_for(pane, shell) {
        env.push((key, value));
    }
    // Windows is deliberately left out. `SHELL` is not a native concept there —
    // neither cmd nor PowerShell reads it — and the tools that do read it are
    // the POSIX emulations: MSYS/Git Bash, Cygwin, and WSL, which take `WSLENV`
    // exports as Linux paths. All of them want a POSIX path, and every shell
    // this branch could name is a Windows one, so setting it would point them
    // at something they cannot exec. That also covers the WSL pane, whose
    // program is `wsl.exe` rather than a shell at all: the distro's own login
    // shell is the right answer inside it, and leaving `SHELL` alone is how
    // that answer survives.
    //
    // Resolution runs against the PATH the pane will actually inherit, so a
    // user who redirects PATH in their `env` block gets the binary that PATH
    // resolves rather than the daemon's.
    if !cfg!(windows)
        && let Some(path) = shell_env_path(
            shell,
            || {
                extra_env
                    .get("PATH")
                    .cloned()
                    .or_else(|| std::env::var("PATH").ok())
            },
            |candidate| std::path::Path::new(candidate).is_file(),
        )
    {
        env.push((SHELL_ENV.to_string(), path));
    }
    env.extend(
        extra_env
            .iter()
            .filter(|(k, _)| !names_capability_env(k))
            .map(|(k, v)| (k.clone(), v.clone())),
    );
    env
}

fn use_bundled_cli(cmd: &mut CommandBuilder, cli: &Path) {
    if !cli.is_file() {
        return; // A standalone hitty-server can ship without the CLI.
    }
    cmd.env("HITTY_CLI", cli);
    if let (Some(dir), Some(path)) = (cli.parent(), cmd.get_env("PATH")) {
        let paths = std::iter::once(dir.to_path_buf())
            .chain(std::env::split_paths(path).filter(|p| p != dir));
        if let Ok(joined) = std::env::join_paths(paths) {
            cmd.env("PATH", joined);
        }
    }
}

fn apply_common_command_setup(
    cmd: &mut CommandBuilder,
    initial_cwd: &Option<PathBuf>,
    pane: u64,
    workspace: Option<&str>,
    shell: &str,
    extra_env: &std::collections::HashMap<String, String>,
) {
    if let Some(dir) = initial_cwd {
        cmd.cwd(dir);
        // A new pane inherits the directory the last one *reported*, which is
        // the logical path its shell was showing — `/tmp/x`, not the
        // `/private/tmp/x` the kernel resolves it to. Handing that to `cwd()`
        // alone loses the distinction: the child starts in the resolved
        // directory and its shell falls back to `getcwd()`, so one tab read
        // `/tmp/x` while every tab opened from it read `/private/tmp/x` — the
        // same directory under two names, side by side in the sidebar.
        //
        // `PWD` is how a shell is told which of a directory's names it arrived
        // by; it is what `cd` sets, and what Terminal.app and iTerm2 pass for
        // this reason. POSIX has the shell verify it — a `PWD` that does not
        // name the directory the process is really in is discarded, confirmed
        // here against zsh, bash, sh and fish — so this can correct the name
        // and cannot invent one.
        //
        // Unix only: a Windows shell that reads `PWD` at all wants it in its
        // own idiom (`/c/x` under Git Bash), so a native path would just be
        // discarded by the same check.
        #[cfg(unix)]
        cmd.env("PWD", dir);
    }
    // Windows hands every process a private copy of the environment at spawn
    // time and never updates it, so a daemon that has been running since before
    // an installer touched `HKCU\Environment` would give a brand-new pane its
    // startup `PATH` (#333). Re-read both hives here and pin the merge onto the
    // command; the pane-specific variables below (and the configured overrides
    // they carry) are applied afterwards and still win.
    #[cfg(windows)]
    {
        // CommandBuilder already copied the launcher's environment. Remove
        // its NO_COLOR before restoring registry and configured preferences.
        cmd.env_remove("NO_COLOR");
        for (k, v) in crate::daemon::windows_env::refreshed_pane_environment(extra_env) {
            cmd.env(k, v);
        }
    }

    let dark = crate::core::machine::appearance().dark;
    for (k, v) in pane_environment(extra_env, dark, pane, workspace, shell) {
        cmd.env(k, v);
    }
    // The registry PATH on Windows can put another installation first.
    // Tools in this pane should speak the same CLI dialect as its daemon.
    if let Ok(exe) = std::env::current_exe() {
        use_bundled_cli(
            cmd,
            &exe.with_file_name(format!("hitty{}", std::env::consts::EXE_SUFFIX)),
        );
    }

    #[cfg(target_os = "macos")]
    if locale_fallback_is_needed(extra_env, |key| std::env::var(key).ok())
        && let Some(locale) = character_locale(system_locale_identifier().as_deref(), |name| {
            std::path::Path::new(LOCALE_DEFINITION_DIR)
                .join(name)
                .is_dir()
        })
    {
        cmd.env(LOCALE_FALLBACK_KEY, locale);
    }
}

const RING_CAP: usize = 8 * 1024 * 1024;

const MAX_RING_SEGMENTS: usize = 64;
const REMOTE_CONTEXT_POLL_INTERVAL: Duration = Duration::from_millis(500);

pub struct OutputGate {
    queued: AtomicI64,
    park: Mutex<()>,
    drained: Condvar,
}

impl OutputGate {
    const HIGH_WATER: i64 = 16 * 1024 * 1024;
    const MAX_WAIT: Duration = Duration::from_secs(2);

    pub(crate) fn new() -> Self {
        Self {
            queued: AtomicI64::new(0),
            park: Mutex::new(()),
            drained: Condvar::new(),
        }
    }

    fn add(&self, n: usize) {
        self.queued.fetch_add(n as i64, Ordering::Relaxed);
    }

    pub fn sub(&self, n: usize) {
        let prev = self.queued.fetch_sub(n as i64, Ordering::Relaxed);
        if prev >= Self::HIGH_WATER && prev - (n as i64) < Self::HIGH_WATER {
            let _park = self.park.lock().unwrap();
            self.drained.notify_all();
        }
    }

    fn reset(&self) {
        self.queued.store(0, Ordering::Relaxed);
        let _park = self.park.lock().unwrap();
        self.drained.notify_all();
    }

    pub(crate) fn queued_bytes(&self) -> i64 {
        self.queued.load(Ordering::Relaxed)
    }

    fn wait_below_high_water(&self) {
        if self.queued.load(Ordering::Relaxed) < Self::HIGH_WATER {
            return;
        }
        let deadline = std::time::Instant::now() + Self::MAX_WAIT;
        let mut park = self.park.lock().unwrap();
        while self.queued.load(Ordering::Relaxed) >= Self::HIGH_WATER {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() {
                return;
            }
            let (guard, _) = self.drained.wait_timeout(park, left).unwrap();
            park = guard;
        }
    }
}

pub(crate) const OBSERVER_BUDGET: i64 = 8 * 1024 * 1024;

/// How long the death path will chase a child's exit status before giving up
/// and reporting `Exited { code: None }`. The pty hits EOF when the last slave
/// fd closes, which can land a few milliseconds ahead of the child becoming
/// reapable — that race is all this window exists to cover. Everything past it
/// is a pane that looks frozen to every attached client, so it stays short.
const EXIT_CODE_PROBE_WINDOW: Duration = Duration::from_millis(500);

const EXIT_CODE_PROBE_INTERVAL: Duration = Duration::from_millis(10);

struct Observer {
    id: u64,
    tx: Sender<DaemonMsg>,
    gate: Arc<OutputGate>,
}

struct PaneState {
    id: u64,
    ring: ReplayRing,
    subscriber: Option<Sender<DaemonMsg>>,
    subscriber_epoch: u64,
    observers: Vec<Observer>,
    observer_seq: u64,
    cwd: Option<PathBuf>,
    /// Saved only while an in-pane SSH login owns the terminal. Remote
    /// directory reports must never replace the local return directory.
    pre_ssh_cwd: Option<PathBuf>,
    /// The last title the pane reported over OSC 0/2, for the machine tree to
    /// record. See [`crate::core::machine::PaneRecord::osc_title`].
    osc_title: Option<String>,
    shell: ShellState,
    /// A native SSH pane's connection phase, as last sent. Status frames go
    /// only to whoever is attached at the time, so a window reattaching to a
    /// live session learned nothing and drew it as an unknown remote — no
    /// "connected" dot, and no warning before closing it.
    ssh_phase: Option<crate::daemon::protocol::SshPhase>,
    managed_ssh: Option<crate::daemon::protocol::ManagedSshPane>,
    pending_ssh_resume: Option<crate::daemon::protocol::AgentResume>,
    /// What this pane is running, for the machine tree to record. Distinct from
    /// `shell` above, which is the shell-integration state.
    shell_spec: Option<ShellSpec>,
    remote: Option<RemoteContext>,
    agent: Option<crate::core::cli_agent::CLIAgent>,
    foreground_app: Option<crate::core::foreground_app::ForegroundApp>,
    core_report: Option<crate::core::cli_agent::CoreAgentReport>,
    agent_input_suspended: bool,
    agent_argv: Option<Vec<String>>,
    agent_session: Option<crate::core::cli_agent::AgentSessionState>,
    last_agent_activity: Option<AgentActivity>,
    last_terminal_activity_ms: Option<u64>,
    /// The final answer of the turn `agent_session` last finished. Cleared
    /// wherever the session is, and when the next turn begins.
    agent_reply: Option<String>,
    /// Turns finished in this pane; see `PaneAgentState::turns`.
    agent_turns: u64,
    requests: crate::daemon::collaboration::Requests,
    command_input: CommandInput,
    /// Process probes may still see an invocation after its shutdown hook.
    /// Keep it suppressed until a new command/hook or a different process.
    ended_agent: Option<(crate::core::cli_agent::CLIAgent, Option<Vec<String>>)>,
    alive: bool,
    exit_code: Option<i32>,
}

struct CommandInput {
    used: bool,
    submitted: bool,
    queued: bool,
}

impl Default for CommandInput {
    fn default() -> Self {
        Self {
            used: true,
            submitted: false,
            queued: false,
        }
    }
}

fn notify(st: &mut PaneState, msg: DaemonMsg) {
    if let Some(sub) = &st.subscriber {
        let _ = sub.send(msg.clone());
    }
    // Status traffic is charged the same budget as output. These messages are
    // small, but an agent pane emits AgentStatus often enough that an observer
    // which stopped draining would still queue without bound. Being over the
    // line already disqualifies it; the message is not sized individually.
    st.observers.retain(|obs| {
        obs.gate.queued_bytes() < OBSERVER_BUDGET && obs.tx.send(msg.clone()).is_ok()
    });
}

/// Apply a resize to the pane's shared state: seal the replay ring's segment
/// and tell every connected client the new geometry.
///
/// The controller's `Size` echo has to be sent while the state lock is held —
/// output is fanned out under the same lock, so the frame lands in the stream
/// after every byte produced at the old size and before the repaint the PTY
/// emits once it is actually resized (which happens after the lock is
/// released). A client that speaks `FEATURE_RESIZE_ECHO` defers its grid
/// reflow to this marker instead of reflowing the moment its window changed:
/// the channel can hold megabytes of old-width output (the pane gate allows
/// 16 MiB), and reflowing ahead of it parsed old-width bytes into a new-width
/// grid, garbling the pane on maximize during a burst of output.
///
/// The marker is deliberately not airtight. Old-width bytes the reader thread
/// has read but not yet fanned out — and bytes still sitting in the kernel
/// pipe, which conhost keeps producing until it processes the resize — land
/// after the echo and parse at the new width. That residue is bounded by one
/// 64 KiB read plus the pipe, cannot be attributed to a geometry from here
/// (the bytes carry no tags and ConPTY emits no sync marker of its own), and
/// is the same ambiguity every ConPTY terminal accepts on a mid-output
/// resize. The echo exists to close the 16 MiB window, not that one.
fn resize_state(st: &mut PaneState, size: WinSize) {
    st.ring.resize(size);
    if let Some(sub) = &st.subscriber {
        let _ = sub.send(DaemonMsg::Size(size));
    }
    st.observers
        .retain(|obs| obs.tx.send(DaemonMsg::Size(size)).is_ok());
}

/// One gated message to the controller and to every observer.
///
/// A send error just means that client is gone; ignore it and let the next
/// attach install a new sender. Successful sends are counted against the
/// pane gate, and the connection's writer thread credits them back. Observers
/// each carry their own gate and their own budget: one that has stopped
/// draining is dropped rather than allowed to hold the pane's output forever.
fn fan_out_one(st: &mut PaneState, msg: DaemonMsg, len: usize, gate: &OutputGate) {
    if let Some(sub) = &st.subscriber {
        if sub.send(msg.clone()).is_ok() {
            gate.add(len);
        }
    }
    st.observers.retain(|obs| {
        if obs.gate.queued_bytes() + len as i64 > OBSERVER_BUDGET {
            return false;
        }
        if obs.tx.send(msg.clone()).is_err() {
            return false;
        }
        obs.gate.add(len);
        true
    });
}

/// Fan one PTY read out to the controller and every observer.
///
/// On the no-graphics fast path `frames` is empty and the whole passthrough
/// goes as a single `Output`. When a chunk carried graphics the frames are
/// forwarded in stream order instead, so an image lands at the same cursor cell
/// the sender drew it at. Each `Output` is gated on its own length; an image
/// frame is gated too (it rode the same PTY read); a delete is tiny and
/// ungated, matching the drain accounting in `server.rs`.
fn fan_out_output(st: &mut PaneState, bytes: &[u8], frames: Vec<GraphicsFrame>, gate: &OutputGate) {
    if frames.is_empty() {
        if !bytes.is_empty() {
            fan_out_one(st, DaemonMsg::Output(bytes.to_vec()), bytes.len(), gate);
        }
        return;
    }
    for frame in frames {
        match frame {
            GraphicsFrame::Output(b) => {
                if !b.is_empty() {
                    let len = b.len();
                    fan_out_one(st, DaemonMsg::Output(b), len, gate);
                }
            }
            GraphicsFrame::Image(frame) => {
                let len = frame.len();
                fan_out_one(st, DaemonMsg::Image(frame), len, gate);
            }
            // Ungated, and `notify` already holds observers to their budget.
            GraphicsFrame::Delete(sel) => notify(st, DaemonMsg::DeleteImage(sel)),
        }
    }
}

enum PaneBackend {
    Pty(PtyBackend),
    NativeSsh(NativeSshBackend),
}

struct ForegroundProbes {
    remote: Box<dyn Fn() -> Option<RemoteContext> + Send>,
    agent: Box<dyn Fn() -> Option<Option<(crate::core::cli_agent::CLIAgent, Vec<String>)>> + Send>,
    app: Box<dyn Fn() -> Option<Option<crate::core::foreground_app::ForegroundApp>> + Send>,
    cwd: Box<dyn Fn() -> Option<PathBuf> + Send>,
}

/// One worker per PTY. A submit resets the schedule even during the last
/// probe. Claiming and releasing the worker share the same lock as the reset.
#[derive(Default)]
struct SubmissionProbes {
    next: Mutex<Option<usize>>,
    wake: Condvar,
}

impl SubmissionProbes {
    fn request(&self) -> bool {
        let start_worker = self.next.lock().unwrap().replace(0).is_none();
        self.wake.notify_one();
        start_worker
    }

    fn wait_for_probe(&self) -> bool {
        const DELAYS_MS: [u64; 5] = [25, 50, 100, 200, 400];
        let mut next = self.next.lock().unwrap();
        while let Some(index) = *next {
            let Some(&delay) = DELAYS_MS.get(index) else {
                *next = None;
                return false;
            };
            *next = Some(index + 1);
            (next, _) = self
                .wake
                .wait_timeout_while(next, Duration::from_millis(delay), |step| *step != Some(0))
                .unwrap();
            if *next != Some(0) {
                return true;
            }
        }
        false
    }
}

fn contains_enter(bytes: &[u8]) -> bool {
    // Kitty's report-all-keys mode encodes plain Enter as CSI 13 u.
    bytes.contains(&b'\r') || bytes.contains(&b'\n') || bytes.windows(5).any(|w| w == b"\x1b[13u")
}

struct PtyBackend {
    submission_probes: Arc<SubmissionProbes>,
    /// Owns the PTY master until the pane is closed.
    ///
    /// Windows takes this value when the shell process exits. Dropping the
    /// ConPTY master calls `ClosePseudoConsole`, which closes the output side
    /// only after its pending bytes can be consumed by the dedicated reader.
    /// Keeping the slot optional lets that monitor end the stream without
    /// racing the reader for ownership of the exit notification.
    master: Arc<Mutex<Option<Box<dyn MasterPty + Send>>>>,
    child: Arc<Mutex<Box<dyn Child + Send + Sync>>>,
    #[cfg_attr(windows, allow(dead_code))]
    shell_pid: Option<u32>,
    integration_dir: Option<PathBuf>,
    hc: Option<Arc<crate::daemon::hc::Session>>,
    fallback_reason: Option<String>,
}

/// The pty half of a pane, before it is wired up: opened and spawned into by
/// [`DaemonPane::spawn`], inherited across an `exec` by [`DaemonPane::adopt`].
struct PtyParts {
    master: Box<dyn MasterPty + Send>,
    child: Arc<Mutex<Box<dyn Child + Send + Sync>>>,
    shell_pid: Option<u32>,
    integration_dir: Option<PathBuf>,
    hc: Option<Arc<crate::daemon::hc::Session>>,
    fallback_reason: Option<String>,
    reader_handle: Box<dyn Read + Send>,
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
    /// The pseudoconsole was opened for this pane just now, so its startup
    /// query is still to come and is the reader's to answer — see
    /// [`startup_query`].
    fresh_conpty: bool,
}

struct NativeSshBackend {
    handle: Arc<crate::daemon::ssh::SshSessionHandle>,
    connection: crate::daemon::ssh::SharedConnection,
}

pub struct DaemonPane {
    pub id: u64,
    owner: Option<String>,
    backend: PaneBackend,
    /// The input side (keyboard input / pasted text): the PTY writer, or the
    /// native-SSH channel writer. Behind a `Mutex` because writes can arrive from
    /// different connection threads. `Arc`-shared so the reader thread can write
    /// kitty-graphics query replies (`\x1b_G…;OK\x1b\\`) back to the PTY inline
    /// with the sniff, without routing through `write_input`.
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
    input_failed: AtomicBool,
    /// Set during teardown so the reader doesn't emit a spurious exit.
    shutting_down: Arc<AtomicBool>,
    gate: Arc<OutputGate>,
    state: Arc<Mutex<PaneState>>,
    reader: Mutex<Option<JoinHandle<()>>>,
    agent_reports: Mutex<()>,
    broker: Option<Arc<crate::daemon::ssh::PromptBroker>>,
}

struct DeathReporter {
    reported: AtomicBool,
    on_dead: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    exit_code: Mutex<Option<Box<dyn FnMut() -> Option<i32> + Send>>>,
}

impl DeathReporter {
    fn new(on_dead: impl FnOnce() + Send + 'static) -> Self {
        Self {
            reported: AtomicBool::new(false),
            on_dead: Mutex::new(Some(Box::new(on_dead))),
            exit_code: Mutex::new(None),
        }
    }

    fn probe_exit_code(&self, probe: impl FnMut() -> Option<i32> + Send + 'static) {
        *self.exit_code.lock().unwrap() = Some(Box::new(probe));
    }

    #[cfg(windows)]
    fn has_reported(&self) -> bool {
        self.reported.load(Ordering::SeqCst)
    }

    fn report(&self, state: &Mutex<PaneState>, shutting_down: &AtomicBool) {
        if self.reported.swap(true, Ordering::SeqCst) {
            return;
        }
        let code = self
            .exit_code
            .lock()
            .unwrap()
            .as_mut()
            .and_then(|probe| probe());
        let mut st = state.lock().unwrap();
        st.alive = false;
        st.exit_code = code;
        let pane = st.id;
        if shutting_down.load(Ordering::SeqCst) {
            drop(st);
            crate::core::machine::observe_pane(pane, |p| p.live = false);
            return;
        }
        let subscribed = st.subscriber.is_some();
        notify(&mut st, DaemonMsg::Exited { code });
        drop(st);
        crate::core::machine::observe_pane(pane, |p| p.live = false);
        if subscribed {
            return;
        }
        if let Some(on_dead) = self.on_dead.lock().unwrap().take() {
            on_dead();
        }
    }
}

/// Releases the PTY master without holding its slot mutex during destruction.
///
/// `ClosePseudoConsole` may wait while the output pipe is drained, and the same
/// slot is what `resize` locks. Dropping the master only after releasing the
/// mutex keeps a concurrent resize from parking behind a close that is itself
/// waiting on the reader.
#[cfg(windows)]
fn close_pty_master(master: &Mutex<Option<Box<dyn MasterPty + Send>>>) {
    let owned = master.lock().ok().and_then(|mut slot| slot.take());
    drop(owned);
}

/// How long the Windows exit monitor lets the reader announce the death on its
/// own before doing it itself.
///
/// The reader is the better reporter: it publishes `Exited` only after it has
/// forwarded every byte that preceded EOF, which is what keeps a short-lived
/// command's final frame ahead of its exit. But EOF is not guaranteed. A
/// grandchild that inherited the ConPTY output pipe holds it open after the
/// shell is gone — `cmd /c start …` is enough — and `ClosePseudoConsole` then
/// never completes. Without this window such a pane would read as alive
/// forever to every attached client.
#[cfg(windows)]
const EXIT_DRAIN_WINDOW: Duration = Duration::from_secs(2);

#[cfg(windows)]
const EXIT_DRAIN_POLL: Duration = Duration::from_millis(10);

/// Releases the pseudoconsole, then reports the pane's death — preferring the
/// reader's EOF-ordered report and falling back to its own after `window`.
///
/// Must run on a background thread: both halves block.
#[cfg(windows)]
fn drain_then_report(
    master: Arc<Mutex<Option<Box<dyn MasterPty + Send>>>>,
    state: Arc<Mutex<PaneState>>,
    shutting_down: Arc<AtomicBool>,
    death: Arc<DeathReporter>,
    window: Duration,
) {
    // `ClosePseudoConsole` can block until the reader drains the pipe, so it
    // cannot run on the thread that owns the deadline below.
    std::thread::Builder::new()
        .name("hitty-daemon-pane-pty-close".to_string())
        .spawn(move || close_pty_master(&master))
        .expect("spawn daemon pane pty close thread");

    let deadline = std::time::Instant::now() + window;
    while !death.has_reported() && std::time::Instant::now() < deadline {
        std::thread::sleep(EXIT_DRAIN_POLL);
    }
    // `DeathReporter` is idempotent, so this is a no-op whenever the reader
    // already got there — which is the ordinary case.
    death.report(&state, &shutting_down);
}

/// One out-of-band frame the reader forwards to the subscriber, kept in stream
/// order so a kitty image lands at the cursor cell the sender drew it at: a chunk
/// carrying graphics splits into `Output` runs interleaved with `Image`/`Delete`
/// frames, and they must reach the client in that same order. `Output` becomes a
/// `DaemonMsg::Output`, `Image` an encoded image frame, `Delete` a compact
/// selector — see the reader loop's `sniff` handling.
enum GraphicsFrame {
    Output(Vec<u8>),
    Image(Vec<u8>),
    Delete(Vec<u8>),
}

/// Queue an encoded image frame for the subscriber, dropping any frame larger
/// than [`MAX_FRAME`]. The writer's `write_frame` rejects an oversize payload
/// with an error the writer loop treats as *fatal* — it would tear the client
/// off an otherwise-healthy pane. A single image that won't fit is not worth
/// that: drop it here so the rest of the stream keeps flowing. The inline
/// `t=d` path is bounded by `MAX_TRANSMISSION_BASE64` but that still admits
/// ~72 MiB of raw pixels, and the local shm/file path has no cap of its own,
/// so both can land here over the limit.
fn push_image_frame(frames: &mut Vec<GraphicsFrame>, frame: Vec<u8>) {
    if frame.len() <= MAX_FRAME {
        frames.push(GraphicsFrame::Image(frame));
    }
}

/// A live pane, reduced to what survives an `exec` plus what has to be written
/// down because it does not.
///
/// The descriptor number and the child pid are the half the kernel keeps for
/// us. Everything else here was in memory, and memory is exactly what `exec`
/// replaces — so a pane's screen, its cwd, its prompt state and its agent are
/// carried across by hand or not at all. See `daemon::handoff`.
#[cfg(unix)]
pub struct Carried {
    pub id: u64,
    pub owner: Option<String>,
    pub master_fd: std::os::fd::RawFd,
    pub child_pid: u32,
    pub integration_dir: Option<PathBuf>,
    pub size: WinSize,
    pub ring: Vec<crate::daemon::scrollback::Segment>,
    pub cwd: Option<PathBuf>,
    pub pre_ssh_cwd: Option<PathBuf>,
    pub osc_title: Option<String>,
    /// What the pane is running. Nothing on the other side of the exec can work
    /// it out again — the command line belongs to a child this image never
    /// spawned — so a handoff that dropped it would leave the tree naming no
    /// shell for a pane that plainly has one.
    pub shell_spec: Option<ShellSpec>,
    pub shell_active: bool,
    pub at_prompt: bool,
    pub last_exit: Option<i32>,
    pub remote: Option<RemoteContext>,
    pub agent: Option<crate::core::cli_agent::CLIAgent>,
    pub foreground_app: Option<crate::core::foreground_app::ForegroundApp>,
    pub agent_argv: Option<Vec<String>>,
    pub agent_session: Option<crate::core::cli_agent::AgentSessionState>,
    /// A caller may be waiting on this pane's next answer across the exec; a
    /// turn count that restarted would read to it as a turn that finished.
    pub agent_reply: Option<String>,
    pub agent_turns: u64,
    pub ended_agent: Option<(crate::core::cli_agent::CLIAgent, Option<Vec<String>>)>,
}

/// A pty master this process inherited from its own previous image.
///
/// `portable-pty` can only hand out a master it opened, and after an `exec`
/// there is nothing left of the one it opened except the descriptor number. The
/// operations a pane actually performs on a master are few enough — resize, ask
/// the size, clone a reader, take a writer, ask which process group is in the
/// foreground — and all of them are ioctls on that descriptor.
#[cfg(unix)]
struct AdoptedMaster {
    fd: std::os::fd::OwnedFd,
}

#[cfg(unix)]
impl AdoptedMaster {
    fn from_fd(fd: std::os::fd::RawFd) -> anyhow::Result<Self> {
        use std::os::fd::FromRawFd as _;

        // A descriptor that no longer refers to a terminal is one the previous
        // image did not really hold — a number reused after a close, or a blob
        // that named the wrong one. Adopting it would produce a pane whose
        // every ioctl fails in a different way; refusing produces a pane that
        // is simply gone, which is a thing the client already handles.
        if unsafe { libc::isatty(fd) } != 1 {
            anyhow::bail!("descriptor {fd} is not a terminal");
        }
        // Crossing the exec required stripping close-on-exec; being across is
        // when it goes back on. Children this daemon spawns from here — shells,
        // `lsof`, ssh transports — must not inherit another pane's master: a
        // child holding one keeps the pty open after this pane closes it, and
        // the hangup the shell should see never comes.
        if let Err(e) = crate::daemon::handoff::close_on_exec_again(fd) {
            log::warn!("could not restore close-on-exec on adopted pty {fd}: {e}");
        }
        Ok(Self {
            fd: unsafe { std::os::fd::OwnedFd::from_raw_fd(fd) },
        })
    }

    fn dup(&self) -> std::io::Result<std::fs::File> {
        Ok(std::fs::File::from(self.fd.try_clone()?))
    }
}

#[cfg(unix)]
impl MasterPty for AdoptedMaster {
    fn resize(&self, size: PtySize) -> anyhow::Result<()> {
        use std::os::fd::AsRawFd as _;

        let ws = libc::winsize {
            ws_row: size.rows,
            ws_col: size.cols,
            ws_xpixel: size.pixel_width,
            ws_ypixel: size.pixel_height,
        };
        if unsafe { libc::ioctl(self.fd.as_raw_fd(), libc::TIOCSWINSZ, &ws as *const _) } != 0 {
            anyhow::bail!("TIOCSWINSZ failed: {}", std::io::Error::last_os_error());
        }
        Ok(())
    }

    fn get_size(&self) -> anyhow::Result<PtySize> {
        use std::os::fd::AsRawFd as _;

        let mut ws: libc::winsize = unsafe { std::mem::zeroed() };
        if unsafe { libc::ioctl(self.fd.as_raw_fd(), libc::TIOCGWINSZ, &mut ws as *mut _) } != 0 {
            anyhow::bail!("TIOCGWINSZ failed: {}", std::io::Error::last_os_error());
        }
        Ok(PtySize {
            rows: ws.ws_row,
            cols: ws.ws_col,
            pixel_width: ws.ws_xpixel,
            pixel_height: ws.ws_ypixel,
        })
    }

    fn try_clone_reader(&self) -> anyhow::Result<Box<dyn Read + Send>> {
        Ok(Box::new(self.dup()?))
    }

    /// Deliberately a plain `File`, unlike the writer `portable-pty` hands out:
    /// that one sends EOF to the shell when it is dropped. Correct for a pty
    /// whose pane is being closed, wrong for one whose pane is only changing
    /// which program serves it.
    fn take_writer(&self) -> anyhow::Result<Box<dyn Write + Send>> {
        Ok(Box::new(self.dup()?))
    }

    fn as_raw_fd(&self) -> Option<std::os::fd::RawFd> {
        use std::os::fd::AsRawFd as _;
        Some(self.fd.as_raw_fd())
    }

    fn process_group_leader(&self) -> Option<libc::pid_t> {
        use std::os::fd::AsRawFd as _;
        match unsafe { libc::tcgetpgrp(self.fd.as_raw_fd()) } {
            pid if pid > 0 => Some(pid),
            _ => None,
        }
    }
}

/// A child this process inherited from its own previous image.
///
/// Still genuinely our child — `exec` keeps the process, so the kernel's
/// parent-child bookkeeping is untouched and `waitpid` works. What was lost is
/// the `Child` value that knew how to ask.
#[cfg(unix)]
#[derive(Debug)]
struct AdoptedChild {
    pid: libc::pid_t,
    exited: Option<portable_pty::ExitStatus>,
}

#[cfg(unix)]
impl AdoptedChild {
    fn new(pid: u32) -> Self {
        Self {
            pid: pid as libc::pid_t,
            exited: None,
        }
    }

    fn reap(&mut self, flags: libc::c_int) -> std::io::Result<Option<portable_pty::ExitStatus>> {
        if let Some(status) = &self.exited {
            return Ok(Some(status.clone()));
        }
        let mut raw: libc::c_int = 0;
        let seen = unsafe { libc::waitpid(self.pid, &mut raw, flags) };
        if seen == 0 {
            return Ok(None);
        }
        if seen < 0 {
            let e = std::io::Error::last_os_error();
            // ECHILD means someone already reaped it, or it was never ours.
            // Either way there is no status left to collect and no point in
            // asking again — reporting an exit of zero is what an unknown but
            // finished child amounts to.
            if e.raw_os_error() == Some(libc::ECHILD) {
                let status = portable_pty::ExitStatus::with_exit_code(0);
                self.exited = Some(status.clone());
                return Ok(Some(status));
            }
            return Err(e);
        }
        let code = if libc::WIFEXITED(raw) {
            libc::WEXITSTATUS(raw) as u32
        } else if libc::WIFSIGNALED(raw) {
            128 + libc::WTERMSIG(raw) as u32
        } else {
            0
        };
        let status = portable_pty::ExitStatus::with_exit_code(code);
        self.exited = Some(status.clone());
        Ok(Some(status))
    }
}

#[cfg(unix)]
impl portable_pty::Child for AdoptedChild {
    fn try_wait(&mut self) -> std::io::Result<Option<portable_pty::ExitStatus>> {
        self.reap(libc::WNOHANG)
    }

    fn wait(&mut self) -> std::io::Result<portable_pty::ExitStatus> {
        loop {
            if let Some(status) = self.reap(0)? {
                return Ok(status);
            }
        }
    }

    fn process_id(&self) -> Option<u32> {
        Some(self.pid as u32)
    }
}

#[cfg(unix)]
#[derive(Debug)]
struct AdoptedKiller {
    pid: libc::pid_t,
}

#[cfg(unix)]
impl portable_pty::ChildKiller for AdoptedChild {
    fn kill(&mut self) -> std::io::Result<()> {
        AdoptedKiller { pid: self.pid }.kill()
    }

    fn clone_killer(&self) -> Box<dyn portable_pty::ChildKiller + Send + Sync> {
        Box::new(AdoptedKiller { pid: self.pid })
    }
}

#[cfg(unix)]
impl portable_pty::ChildKiller for AdoptedKiller {
    fn kill(&mut self) -> std::io::Result<()> {
        if unsafe { libc::kill(self.pid, libc::SIGKILL) } != 0 {
            let e = std::io::Error::last_os_error();
            // Already gone is the outcome kill was asked for.
            if e.raw_os_error() != Some(libc::ESRCH) {
                return Err(e);
            }
        }
        Ok(())
    }

    fn clone_killer(&self) -> Box<dyn portable_pty::ChildKiller + Send + Sync> {
        Box::new(AdoptedKiller { pid: self.pid })
    }
}

/// The screen a restored pane opens with.
///
/// `segments` is what some earlier pane — the one this one replaces after a
/// daemon died without handing off — last had on it. `banner` is the sentence
/// that says so, supplied by the client because the daemon has no locale of its
/// own. Both are decoration over a shell that is unambiguously new: nothing
/// here revives a process.
pub struct Restore {
    pub segments: Vec<crate::daemon::scrollback::Segment>,
    pub banner: Option<String>,
    /// The pane's last OSC title, carried beside the bytes rather than in them:
    /// the OSC that set it was usually emitted screens ago and trimmed out of
    /// the capped snapshot, so replaying the segments alone brings the screen
    /// back under the default name.
    pub title: Option<String>,
}

/// The OSC that puts a restored pane's title back.
///
/// BEL-terminated rather than ST so the sequence contains no ESC of its own,
/// and the title is stripped of control bytes — a BEL or ESC inside it would
/// end the sequence early and leak the rest into the terminal as input.
pub fn retitle(title: &str) -> Vec<u8> {
    let mut out = b"\x1b]0;".to_vec();
    out.extend(
        title
            .chars()
            .filter(|c| !c.is_control())
            .collect::<String>()
            .as_bytes(),
    );
    out.push(0x07);
    out
}

/// The bytes that separate restored output from the new shell's own.
///
/// The resets are not cosmetic. A snapshot is trimmed at the front, so it can
/// begin in the middle of anything: an SGR run whose reset was cut, a hidden
/// cursor, a disabled autowrap, an alternate screen whose `?1049h` survived but
/// whose `?1049l` never came because the daemon died while `vim` was open.
/// Replaying that leaves the emulator in a state the incoming shell did not ask
/// for and cannot see. Leaving the alternate screen also does the useful thing
/// in the common case: the primary buffer still holds the pre-`vim` scrollback
/// from earlier in the same snapshot.
///
/// On Windows it ends by scrolling the restored screen out of the viewport
/// ([`SCROLL_RESTORED_AWAY`]), which is a correctness requirement rather than a
/// matter of taste — see that constant.
pub fn restore_preamble(banner: Option<&str>) -> Vec<u8> {
    let mut out = Vec::new();
    // The previous shell's ConPTY handshake may still be in disk history.
    // Let the new PTY negotiate its own keyboard mode.
    out.extend_from_slice(b"\x1b[?1049l\x1b[?25h\x1b[?7h\x1b[0m\x1b[?9001l");
    if let Some(banner) = banner.map(str::trim).filter(|b| !b.is_empty()) {
        out.extend_from_slice(b"\r\n\x1b[2m\xe2\x94\x80\xe2\x94\x80 ");
        // A newline inside the banner would be a client writing multiple lines
        // through a one-line hole; the rest of the sequence assumes one line.
        out.extend_from_slice(banner.replace(['\r', '\n'], " ").as_bytes());
        out.extend_from_slice(b" \xe2\x94\x80\xe2\x94\x80\x1b[0m\r\n");
    }
    if cfg!(windows) {
        out.extend_from_slice(SCROLL_RESTORED_AWAY);
    }
    out
}

/// Push the restored screen into the client's scrollback and put the cursor
/// back at the top-left, so the incoming shell starts on a blank viewport.
///
/// A pty on unix hands the terminal a stream; a ConPTY hands it a *rendering of
/// a screen buffer it owns*. That buffer starts blank with its cursor at the
/// top-left, and conhost addresses it absolutely: PSReadLine redrawing the line
/// being typed emits `ESC[6;20H`, meaning row 6 of conhost's buffer, and every
/// frame conhost paints is positioned the same way. Those row numbers are only
/// correct if the client's viewport is conhost's buffer, row for row.
///
/// Restored output breaks exactly that. It is output conhost never produced and
/// knows nothing about, so leaving it on screen puts the shell's first prompt
/// some rows below where conhost believes it is, and the first keystroke
/// repaints the input line *over the restored text* — the prompt stops
/// responding and the old screen fills with fragments of what is being typed.
/// Nothing the client can do fixes that after the fact: the offset is not a
/// constant (the screen scrolls) and it would have to be unpicked from every
/// absolute address in the stream.
///
/// So the restored screen goes where it can be kept without claiming a row:
/// `ESC[2J` on the primary screen scrolls the viewport into history rather than
/// erasing it, so it is a scroll away, and `ESC[H` leaves the cursor where a
/// fresh ConPTY expects to find it.
///
/// Not done on unix, where the shell positions itself relatively and the
/// restored screen can simply stay where the user can see it.
pub const SCROLL_RESTORED_AWAY: &[u8] = b"\x1b[2J\x1b[H";

/// Which engine hosts a new pane's PTY.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum PaneEngine {
    Native,
    Herdr,
}

/// `HITTY_PANE_ENGINE` overrides the configured engine for development and
/// tests; anything but an explicit `herdr-core`/`herdr` means native.
pub(crate) fn herdr_selected() -> bool {
    pane_engine(&crate::core::config::Config::load()) == PaneEngine::Herdr
}

/// Whether a new local shell needs creation identity before it can be started.
/// Managed WSL keeps its native path even when hc is selected.
pub fn needs_spawn_reservation(
    config: &crate::core::config::Config,
    shell: Option<ShellSpec>,
) -> bool {
    let chosen = choose_shell(
        shell,
        config
            .shell
            .as_ref()
            .map(|s| (s.program.clone(), s.args.clone())),
    );
    pane_engine(config) == PaneEngine::Herdr && wsl_remote_context(chosen.as_ref()).is_none()
}

fn pane_engine(config: &crate::core::config::Config) -> PaneEngine {
    if let Some(value) = std::env::var_os("HITTY_PANE_ENGINE") {
        return match value.to_str() {
            Some("herdr-core" | "herdr") => PaneEngine::Herdr,
            _ => PaneEngine::Native,
        };
    }
    match config.pane_engine.as_deref() {
        Some("herdr-core" | "herdr") => PaneEngine::Herdr,
        _ => PaneEngine::Native,
    }
}

/// Open a pty here and start the configured shell in it — the native engine.
fn native_pty_parts(spawn: &SpawnConfig, pty_size: PtySize) -> anyhow::Result<PtyParts> {
    let pair = native_pty_system().openpty(pty_size)?;
    let child = pair.slave.spawn_command(spawn.cmd.clone())?;
    let shell_pid = child.process_id();
    let child = Arc::new(Mutex::new(child));
    drop(pair.slave);
    let reader_handle = pair.master.try_clone_reader()?;
    let writer = Arc::new(Mutex::new(pair.master.take_writer()?));
    Ok(PtyParts {
        master: pair.master,
        child,
        shell_pid,
        integration_dir: spawn.integration_dir.clone(),
        hc: None,
        fallback_reason: None,
        reader_handle,
        writer,
        fresh_conpty: cfg!(windows),
    })
}

/// Host the pane's PTY in a herdr-core terminal instead of opening one here
/// (cloudy-liu/hitty#23).
///
/// The terminal is labeled with `hitty.pane` and `hitty.owner`, so a pane whose
/// daemon restarted adopts the terminal it was already running instead of
/// starting a second one. Everything the native path puts into the
/// `CommandBuilder` travels through `terminal.run` instead: argv, cwd and the
/// prepared command environment.
fn herdr_pty_parts(
    id: u64,
    spawn: &SpawnConfig,
    size: WinSize,
    workspace: Option<&str>,
    recovered: Option<crate::daemon::hc::Terminal>,
) -> anyhow::Result<PtyParts> {
    use crate::daemon::{hc, hc_lifecycle};

    let core = hc::core()?;
    let argv = pane_argv(&spawn.cmd);
    let owner = hc::owner_key();
    let mut labels = hc::pane_labels(id, &owner, workspace);
    if let Some(dir) = &spawn.integration_dir {
        labels["hitty.integration"] = dir.to_string_lossy().into_owned().into();
    }
    let mut adopted = recovered.is_some();
    let terminal = if let Some(terminal) = recovered {
        anyhow::ensure!(
            terminal.state == "live",
            "hc terminal {} has finished; no replacement was created",
            terminal.address
        );
        terminal
    } else {
        match core.find_by_pane_labels(id, &owner)? {
            Some(existing) => {
                adopted = true;
                anyhow::ensure!(
                    existing.state == "live",
                    "hc pane %{id} has finished; no replacement was created"
                );
                existing
            }
            None => {
                hc_lifecycle::begin(id)?;
                match start_herdr_terminal(&core, &argv, spawn, labels) {
                    Ok(terminal) => terminal,
                    Err(error) => {
                        // The request may have succeeded before its reply was lost.
                        // Reconcile labels, never issue a second terminal.run.
                        let reconciled = core
                            .ensure_connected()
                            .and_then(|_| core.find_by_pane_labels(id, &owner));
                        match reconciled {
                            Ok(Some(terminal)) if terminal.state == "live" => terminal,
                            _ => anyhow::bail!(
                                "hc pane %{id} creation is uncertain: {error:#}; identity retained for recovery; no replacement was created"
                            ),
                        }
                    }
                }
            }
        }
    };
    hc_lifecycle::remember(id, &terminal)?;
    let (session, reader) = hc::Session::attach(core.clone(), &terminal, size, 2000)
        .map_err(|e| anyhow::anyhow!("hc pane %{id} terminal {} could not attach: {e:#}; existing terminal retained for recovery", terminal.address))?;
    let integration_dir = if adopted {
        // Recovery keeps the old shell's redirectors. Discard only the freshly
        // prepared directory that the adopted shell will never use.
        if let Some(dir) = &spawn.integration_dir {
            let _ = std::fs::remove_dir_all(dir);
        }
        terminal
            .labels
            .get("hitty.integration")
            .map(PathBuf::from)
            .filter(|dir| {
                dir.parent() == Some(std::env::temp_dir().as_path())
                    && dir
                        .file_name()
                        .is_some_and(|name| name.to_string_lossy().starts_with("hitty-"))
            })
    } else {
        spawn.integration_dir.clone()
    };
    Ok(PtyParts {
        master: Box::new(hc::HcMaster(session.clone())),
        child: Arc::new(Mutex::new(Box::new(hc::HcChild {
            session: session.clone(),
            pid: terminal.pid,
        }))),
        shell_pid: terminal.pid,
        integration_dir,
        hc: Some(session.clone()),
        fallback_reason: None,
        reader_handle: Box::new(reader),
        writer: Arc::new(Mutex::new(Box::new(hc::HcWriter(session)))),
        fresh_conpty: false,
    })
}

fn start_herdr_terminal(
    core: &Arc<crate::daemon::hc::Core>,
    argv: &[String],
    spawn: &SpawnConfig,
    labels: serde_json::Value,
) -> anyhow::Result<crate::daemon::hc::Terminal> {
    let cwd = spawn
        .cmd
        .get_cwd()
        .map(|dir| dir.to_string_lossy().into_owned())
        .or_else(|| {
            spawn
                .initial_cwd
                .as_ref()
                .map(|dir| dir.to_string_lossy().into_owned())
        });
    // Use the very same prepared command as the native engine. This includes
    // registry refresh, locale fallback and shell-integration list merges.
    let mut env: std::collections::BTreeMap<String, String> = spawn
        .cmd
        .iter_full_env_as_str()
        .filter(|(key, _)| {
            !["HC_SESSION", "HC_TERMINAL_ID", "HITTY_HC_CLI"]
                .iter()
                .any(|reserved| {
                    if cfg!(windows) {
                        key.eq_ignore_ascii_case(reserved)
                    } else {
                        key == reserved
                    }
                })
        })
        .map(|(key, value)| (key.to_owned(), value.to_owned()))
        .collect();
    // Agents use this core's CLI rather than an unrelated hc earlier on PATH.
    // Core supplies HC_TERMINAL_ID and HC_SESSION for the created terminal.
    if let Some(binary) = core.cli_path() {
        env.insert(
            "HITTY_HC_CLI".into(),
            std::path::absolute(binary)?.to_string_lossy().into_owned(),
        );
    }
    let params = serde_json::json!({
        "argv": argv,
        "cwd": cwd,
        "env": env,
        "labels": labels,
        "no_parent": true,
        "no_notify": true,
        "keep": false,
        "wait": false,
    });
    core.run(params)
}

fn pane_argv(cmd: &CommandBuilder) -> Vec<String> {
    let argv: Vec<String> = cmd
        .get_argv()
        .iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    if argv.is_empty() {
        // portable-pty gives default Unix shells a login argv0. terminal.run
        // has no separate argv0, so preserve login initialization with -l.
        #[cfg(unix)]
        {
            vec![cmd.get_shell(), "-l".into()]
        }
        #[cfg(not(unix))]
        {
            vec![cmd.get_shell()]
        }
    } else {
        argv
    }
}

impl DaemonPane {
    pub fn spawn(
        id: u64,
        cwd: Option<PathBuf>,
        size: WinSize,
        shell: Option<ShellSpec>,
        owner: Option<String>,
        workspace: Option<String>,
        restore: Option<Restore>,
        on_dead: impl FnOnce() + Send + 'static,
    ) -> anyhow::Result<Arc<Self>> {
        Self::spawn_with_terminal(
            id,
            cwd,
            size,
            shell,
            owner,
            workspace,
            restore,
            None,
            &crate::core::config::Config::load(),
            on_dead,
        )
    }

    pub(crate) fn recover_hc(
        id: u64,
        terminal: crate::daemon::hc::Terminal,
        shell: Option<ShellSpec>,
        on_dead: impl FnOnce() + Send + 'static,
    ) -> anyhow::Result<Arc<Self>> {
        let size = WinSize {
            cols: terminal.cols.unwrap_or(80),
            rows: terminal.rows.unwrap_or(24),
            cell_w: 0,
            cell_h: 0,
        };
        let cwd = Some(PathBuf::from(&terminal.cwd));
        let workspace = terminal.labels.get("hitty.ws").cloned();
        Self::spawn_with_terminal(
            id,
            cwd,
            size,
            shell,
            None,
            workspace,
            None,
            Some(terminal),
            &crate::core::config::Config::load(),
            on_dead,
        )
    }

    pub(super) fn spawn_with_terminal(
        id: u64,
        cwd: Option<PathBuf>,
        size: WinSize,
        shell: Option<ShellSpec>,
        owner: Option<String>,
        workspace: Option<String>,
        restore: Option<Restore>,
        recovered: Option<crate::daemon::hc::Terminal>,
        config: &crate::core::config::Config,
        on_dead: impl FnOnce() + Send + 'static,
    ) -> anyhow::Result<Arc<Self>> {
        let pty_size = pty_size(size);

        // Before the shell exists, not after: a ConPTY child inherits the
        // "ignore Ctrl+C" state of whoever created it, and the daemon can be
        // carrying it from its own launch. Leaving it on costs the pane every
        // Ctrl+C it will ever be sent (#451, #314).
        #[cfg(windows)]
        crate::daemon::winproc::allow_ctrl_c_in_children();

        // One fresh snapshot per spawn keeps live settings changes working
        // without opening and parsing config.json for every preparation step.
        let spawn = build_spawn_config(id, cwd, shell, workspace.as_deref(), config)?;

        // The engine decides where the PTY lives: opened here, or hosted by a
        // herdr-core terminal (`hc`). Everything downstream of `parts` is
        // engine-blind, which is the point of the spike (#23).
        let parts = if let Some(terminal) = recovered {
            herdr_pty_parts(id, &spawn, size, workspace.as_deref(), Some(terminal))?
        } else if spawn.remote.is_none() && pane_engine(config) == PaneEngine::Herdr {
            match crate::daemon::hc::core() {
                Ok(_) => herdr_pty_parts(id, &spawn, size, workspace.as_deref(), None)?,
                Err(err) => {
                    log::warn!("herdr-core unavailable ({err:#}); using the native pane engine");
                    let mut parts = native_pty_parts(&spawn, pty_size)?;
                    parts.fallback_reason = Some(format!("herdr-core unavailable: {err:#}"));
                    parts
                }
            }
        } else {
            native_pty_parts(&spawn, pty_size)?
        };

        let (mut ring, restored_title) = match restore {
            Some(restore) => {
                let mut ring = ReplayRing::seeded(restore.segments, size);
                if let Some(title) = restore.title.as_deref() {
                    ring.append(&retitle(title));
                }
                ring.append(&restore_preamble(restore.banner.as_deref()));
                (ring, restore.title)
            }
            None => (ReplayRing::new(size), None),
        };
        if let Some(reason) = &parts.fallback_reason {
            let reason: String = reason
                .chars()
                .map(|c| if c.is_control() { ' ' } else { c })
                .collect();
            ring.append(format!("[Hitty: using native terminal; {reason}]\r\n").as_bytes());
        }

        Ok(Self::over_pty(
            parts,
            PaneState {
                id,
                ring,
                subscriber: None,
                subscriber_epoch: 0,
                observers: Vec::new(),
                observer_seq: 0,
                cwd: spawn.initial_cwd,
                pre_ssh_cwd: None,
                osc_title: restored_title,
                shell: ShellState::default(),
                ssh_phase: None,
                managed_ssh: None,
                pending_ssh_resume: None,
                shell_spec: spawn.shell.clone(),
                remote: spawn.remote.clone(),
                agent: None,
                foreground_app: None,
                core_report: None,
                agent_input_suspended: false,
                agent_session: None,
                last_agent_activity: None,
                last_terminal_activity_ms: None,
                agent_reply: None,
                agent_turns: 0,
                requests: Default::default(),
                agent_argv: None,
                ended_agent: None,
                command_input: CommandInput::default(),
                alive: true,
                exit_code: None,
            },
            owner,
            on_dead,
        ))
    }

    /// Wire a pty, a child and a starting state into a running pane.
    ///
    /// Shared by the two ways a pty-backed pane comes to exist — one that opens
    /// a pty and starts a shell in it, and one that inherits both from the
    /// image it replaced. Everything below this line is identical for them, and
    /// it is the part where getting it subtly wrong shows up as a pane that
    /// never reports its death or never sees its own output.
    fn over_pty(
        parts: PtyParts,
        state: PaneState,
        owner: Option<String>,
        on_dead: impl FnOnce() + Send + 'static,
    ) -> Arc<Self> {
        let PtyParts {
            master,
            child,
            shell_pid,
            integration_dir,
            reader_handle,
            writer,
            hc,
            fallback_reason,
            fresh_conpty,
        } = parts;

        let id = state.id;
        let state = Arc::new(Mutex::new(state));
        let shutting_down = Arc::new(AtomicBool::new(false));
        let gate = Arc::new(OutputGate::new());
        let master = Arc::new(Mutex::new(Some(master)));

        let pane = Arc::new(Self {
            id,
            owner,
            backend: PaneBackend::Pty(PtyBackend {
                submission_probes: Arc::default(),
                master: master.clone(),
                child: child.clone(),
                shell_pid,
                integration_dir,
                hc: hc.clone(),
                fallback_reason,
            }),
            writer: writer.clone(),
            input_failed: AtomicBool::new(false),
            shutting_down: shutting_down.clone(),
            gate: gate.clone(),
            state: state.clone(),
            agent_reports: Mutex::new(()),
            reader: Mutex::new(None),
            broker: None,
        });

        if let Some(session) = pane.hc_session() {
            session.observe_pane(&pane);
        }
        let death = Arc::new(DeathReporter::new(on_dead));
        death.probe_exit_code({
            let child = child.clone();
            move || {
                let deadline = std::time::Instant::now() + EXIT_CODE_PROBE_WINDOW;
                loop {
                    // try_lock, never lock: DaemonPane::drop holds this very
                    // mutex across a blocking child.wait(), and this probe runs
                    // on the reader thread on its way to announcing the death.
                    // Blocking for the lock would park the Exited notification
                    // behind a wait() with no bound of its own; the deadline
                    // below is the only thing clients should ever wait on.
                    if let Ok(mut child) = child.try_lock() {
                        match child.try_wait() {
                            Ok(Some(status)) => return Some(status.exit_code() as i32),
                            Ok(None) => {}
                            Err(_) => return None,
                        }
                    }
                    if std::time::Instant::now() >= deadline {
                        return None;
                    }
                    std::thread::sleep(EXIT_CODE_PROBE_INTERVAL);
                }
            }
        });

        #[cfg(windows)]
        Self::spawn_process_monitor(
            shell_pid,
            hc.is_none(),
            master.clone(),
            state.clone(),
            pane.shutting_down.clone(),
            death.clone(),
        );

        let fg_master = master.clone();
        let remote_master = master.clone();
        let agent_master = master.clone();
        let app_master = master.clone();
        let process_agent_seen = Mutex::new(None);
        let agent_state = state.clone();
        let cwd_master = master.clone();
        let hc_cwd = hc.clone();
        let reader = Self::spawn_reader(
            state,
            shutting_down,
            gate,
            reader_handle,
            writer.clone(),
            StartupQuery::new(fresh_conpty),
            move |reports_command_start| {
                foreground_command_running(&fg_master, shell_pid, reports_command_start)
            },
            ForegroundProbes {
                remote: Box::new(move || foreground_remote_context(&remote_master, shell_pid)),
                agent: Box::new(move || {
                    foreground_agent(&agent_master, shell_pid, &process_agent_seen, &agent_state)
                }),
                app: Box::new(move || foreground_app(&app_master, shell_pid)),
                cwd: Box::new(move || {
                    hc_cwd
                        .as_ref()
                        .and_then(|hc| hc.foreground_cwd())
                        .or_else(|| foreground_cwd(&cwd_master, shell_pid))
                }),
            },
            death,
        );
        *pane.reader.lock().unwrap() = Some(reader);

        pane
    }

    /// Reduce a live pane to what can be handed to another program image.
    ///
    /// Nothing is taken: the descriptor number is copied out, not the
    /// descriptor, and the pane keeps serving exactly as before. That is what
    /// lets the caller stage a whole handoff and then abandon it — an `exec`
    /// that fails costs a log line, not a machine's worth of shells.
    ///
    /// `None` for a native-SSH pane. Its session lives in this process's
    /// memory, not in a descriptor, and no amount of copying descriptor numbers
    /// would let the new image speak on the wire the old one had encrypted.
    #[cfg(unix)]
    pub fn carry(&self) -> Option<crate::daemon::pane::Carried> {
        let PaneBackend::Pty(pty) = &self.backend else {
            return None;
        };
        let master_fd = pty
            .master
            .lock()
            .ok()?
            .as_ref()
            .and_then(|master| master.as_raw_fd())?;
        let st = self.state.lock().unwrap();
        Some(Carried {
            id: self.id,
            owner: self.owner.clone(),
            master_fd,
            child_pid: pty.shell_pid?,
            integration_dir: pty.integration_dir.clone(),
            size: st.ring.tail_size(),
            ring: st.ring.snapshot(),
            cwd: st.cwd.clone(),
            pre_ssh_cwd: st.pre_ssh_cwd.clone(),
            osc_title: st.osc_title.clone(),
            shell_spec: st.shell_spec.clone(),
            shell_active: st.shell.active,
            at_prompt: st.shell.at_prompt,
            last_exit: st.shell.last_exit_code,
            remote: st.remote.clone(),
            agent: st.agent,
            foreground_app: st.foreground_app,
            agent_argv: st.agent_argv.clone(),
            agent_session: st.agent_session.clone(),
            agent_reply: st.agent_reply.clone(),
            agent_turns: st.agent_turns,
            ended_agent: st.ended_agent.clone(),
        })
    }

    /// Rebuild a pane around a pty this process already holds.
    ///
    /// The descriptor and the child pid came through an `exec`, so both are
    /// still ours in the only sense that matters: the kernel still has us down
    /// as the pty's owner and the shell's parent. What is gone is everything
    /// that was in memory, which is why the ring and the pane's status come
    /// back from the handoff blob rather than from the shell.
    #[cfg(unix)]
    pub fn adopt(
        carried: crate::daemon::pane::Carried,
        on_dead: impl FnOnce() + Send + 'static,
    ) -> anyhow::Result<Arc<Self>> {
        let master = AdoptedMaster::from_fd(carried.master_fd)?;
        let reader_handle = master.try_clone_reader()?;
        let writer = Arc::new(Mutex::new(master.take_writer()?));
        let shell_pid = carried.child_pid;
        // The size the pty is actually at is the kernel's to answer, and it is
        // the truth: nobody resized it while we were not running. The carried
        // size only says where the ring's tail was cut.
        let size = master
            .get_size()
            .map(|s| WinSize {
                cols: s.cols,
                rows: s.rows,
                cell_w: carried.size.cell_w,
                cell_h: carried.size.cell_h,
            })
            .unwrap_or(carried.size);

        let mut ring = ReplayRing::seeded(carried.ring, size);
        // Not a restore banner: nothing was lost, so there is nothing to
        // announce and nothing to reset. The shell below these bytes is the
        // same shell that wrote them.
        ring.resize(size);

        Ok(Self::over_pty(
            PtyParts {
                master: Box::new(master),
                child: Arc::new(Mutex::new(Box::new(AdoptedChild::new(shell_pid)))),
                shell_pid: Some(shell_pid),
                hc: None,
                fallback_reason: None,
                integration_dir: carried.integration_dir,
                reader_handle,
                writer,
                fresh_conpty: false,
            },
            PaneState {
                id: carried.id,
                ring,
                subscriber: None,
                subscriber_epoch: 0,
                observers: Vec::new(),
                observer_seq: 0,
                cwd: carried.cwd,
                pre_ssh_cwd: carried.pre_ssh_cwd,
                osc_title: carried.osc_title,
                shell_spec: carried.shell_spec,
                shell: ShellState {
                    active: carried.shell_active,
                    at_prompt: carried.at_prompt,
                    prompt_ready: false,
                    last_exit_code: carried.last_exit,
                    command: None,
                },
                ssh_phase: None,
                managed_ssh: None,
                pending_ssh_resume: None,
                remote: carried.remote,
                agent: carried.agent,
                foreground_app: carried.foreground_app,
                core_report: None,
                agent_input_suspended: false,
                agent_session: carried.agent_session,
                last_agent_activity: None,
                last_terminal_activity_ms: None,
                agent_reply: carried.agent_reply,
                agent_turns: carried.agent_turns,
                requests: Default::default(),
                agent_argv: carried.agent_argv,
                ended_agent: carried.ended_agent,
                command_input: CommandInput::default(),
                alive: true,
                exit_code: None,
            },
            carried.owner,
            on_dead,
        ))
    }

    pub fn spawn_native_ssh(
        id: u64,
        size: WinSize,
        spec: Box<NativeSshSpec>,
        remote_start_dir: Option<String>,
        on_dead: impl FnOnce() + Send + 'static,
    ) -> anyhow::Result<Arc<Self>> {
        let bridge = crate::daemon::ssh::session::make_bridge();
        let reader_handle: Box<dyn Read + Send> = Box::new(bridge.reader);
        let writer: Arc<Mutex<Box<dyn Write + Send>>> =
            Arc::new(Mutex::new(Box::new(bridge.writer)));
        // The connect task fills this once authenticated; the pane exposes it to
        // WS4/WS5 via `ssh_connection()`.
        let connection: crate::daemon::ssh::SharedConnection = Arc::new(Mutex::new(Weak::new()));

        let target = spec
            .display_name
            .clone()
            .unwrap_or_else(|| format!("{}@{}", spec.user, spec.host));
        let remote = RemoteContext {
            kind: RemoteKind::NativeSsh,
            argv: Vec::new(),
            target,
        };

        let state = Arc::new(Mutex::new(PaneState {
            id,
            ring: ReplayRing::new(size),
            subscriber: None,
            subscriber_epoch: 0,
            observers: Vec::new(),
            observer_seq: 0,
            // A native ssh pane is not running a shell of this machine's; what
            // it is, `ssh_spec` already says.
            shell_spec: None,
            cwd: remote_start_dir.as_ref().map(PathBuf::from),
            pre_ssh_cwd: None,
            osc_title: None,
            shell: ShellState::default(),
            ssh_phase: None,
            managed_ssh: spec.managed.clone(),
            pending_ssh_resume: None,
            remote: Some(remote),
            agent: None,
            foreground_app: None,
            core_report: None,
            agent_input_suspended: false,
            agent_session: None,
            last_agent_activity: None,
            last_terminal_activity_ms: None,
            agent_reply: None,
            agent_turns: 0,
            requests: Default::default(),
            agent_argv: None,
            ended_agent: None,
            command_input: CommandInput::default(),
            alive: true,
            exit_code: None,
        }));
        let shutting_down = Arc::new(AtomicBool::new(false));
        let gate = Arc::new(OutputGate::new());

        let broker = {
            let state = state.clone();
            crate::daemon::ssh::PromptBroker::new(Box::new(move |msg: DaemonMsg| {
                let mut st = state.lock().unwrap();
                if let DaemonMsg::SshStatus { phase } = &msg {
                    st.ssh_phase = Some(phase.clone());
                }
                match &st.subscriber {
                    Some(sub) => sub.send(msg).is_ok(),
                    None => false,
                }
            }))
        };

        let pane = Arc::new(Self {
            id,
            owner: None,
            backend: PaneBackend::NativeSsh(NativeSshBackend {
                handle: bridge.handle,
                connection: connection.clone(),
            }),
            writer: writer.clone(),
            input_failed: AtomicBool::new(false),
            shutting_down: shutting_down.clone(),
            gate: gate.clone(),
            state: state.clone(),
            agent_reports: Mutex::new(()),
            reader: Mutex::new(None),
            broker: Some(broker.clone()),
        });

        let death = Arc::new(DeathReporter::new(on_dead));
        let exit_state = state.clone();
        death.probe_exit_code(move || exit_state.lock().unwrap().exit_code);
        let mut proxy = ManagedSshProxy::new(state.clone(), gate.clone(), writer.clone());

        let reader = Self::spawn_reader(
            state,
            shutting_down,
            gate,
            reader_handle,
            writer.clone(),
            StartupQuery::new(false),
            |_| false,
            ForegroundProbes {
                remote: Box::new(|| None),
                agent: Box::new(|| None),
                app: Box::new(|| None),
                cwd: Box::new(|| None),
            },
            death,
        );
        *pane.reader.lock().unwrap() = Some(reader);

        crate::daemon::ssh::SshManager::global().spawn_native_session(
            id,
            spec,
            remote_start_dir,
            size,
            broker,
            bridge.data_tx,
            bridge.cmd_rx,
            connection,
            move |event| proxy.accept(event),
        );

        Ok(pane)
    }

    pub fn deliver_auth_response(&self, request_id: u64, response: AuthResponse) {
        if let Some(broker) = &self.broker {
            broker.deliver(request_id, response);
        }
    }

    #[allow(dead_code)]
    pub fn ssh_connection(&self) -> Option<Arc<crate::daemon::ssh::SshConnection>> {
        match &self.backend {
            PaneBackend::NativeSsh(b) => b.connection.lock().unwrap().upgrade(),
            PaneBackend::Pty(_) => None,
        }
    }

    fn spawn_reader(
        state: Arc<Mutex<PaneState>>,
        shutting_down: Arc<AtomicBool>,
        gate: Arc<OutputGate>,
        mut reader: Box<dyn Read + Send>,
        // The pane's input side, shared so the reader can write kitty-graphics
        // query replies (`\x1b_G…;OK\x1b\\`) straight back to the PTY — see the
        // graphics sniff in the loop below.
        writer: Arc<Mutex<Box<dyn Write + Send>>>,
        mut startup: StartupQuery,
        foreground_running: impl Fn(bool) -> bool + Send + 'static,
        probes: ForegroundProbes,
        death: Arc<DeathReporter>,
    ) -> JoinHandle<()> {
        let ForegroundProbes {
            remote: foreground_remote,
            agent: foreground_agent_fn,
            app: foreground_app_fn,
            cwd: foreground_cwd_fn,
        } = probes;
        std::thread::Builder::new()
            .name("hitty-daemon-pane-reader".to_string())
            .spawn(move || {
                crate::core::threads::promote_to_user_interactive();
                let mut sniffer = OscSniffer::new();
                let mut output_activity = None;
                // A hook without command-start support cannot acknowledge each
                // queued line. Retain the process-tree fallback between its
                // prompt reports until the process tree is idle again.
                let mut cmd_input_queued = false;
                // Kitty graphics interception (issue #213): lifts image
                // sequences out of the stream *before* the ring/subscriber see
                // them, so the base64 pixels never enter replay and the client's
                // VT parser never chews through them. Zero-copy on the common
                // no-graphics chunk — see [`GraphicsSniffer::sniff`].
                //
                // File/shm transfer (`t=s`/`t=f`/`t=t`) is honored only while the
                // pane is *local*: the object/path names resolve on this host, and
                // reading them can't leak across an SSH tunnel. A pane that starts
                // local can `ssh` out mid-session, so the flag is refreshed from
                // the same remote-context poll below. Seed it from the pane's
                // current context so the first probe answers correctly.
                let starts_local = state.lock().unwrap().remote.is_none();
                let mut graphics = GraphicsSniffer::new_local(starts_local);
                let mut buf = [0u8; 65536];

                let trace = std::env::var("HITTY_TRACE").is_ok_and(|v| !v.is_empty() && v != "0");
                let mut tr_last = std::time::Instant::now();
                let mut tr_bytes: u64 = 0;
                let mut tr_reads: u32 = 0;
                let mut tr_read_t = std::time::Duration::ZERO;
                let mut tr_disp_t = std::time::Duration::ZERO;
                let mut next_remote_check = std::time::Instant::now();

                loop {
                    if trace && tr_last.elapsed() >= std::time::Duration::from_secs(1) {
                        // Not `eprintln!`: a daemon can be running without any
                        // standard error at all (see `daemon::server`), and a
                        // failed write there would panic the reader thread.
                        let _ = writeln!(
                            std::io::stderr(),
                            "[trace daemon] {:.1} MB/s | {} reads ({} B/read) | pty wait {:?} dispatch {:?}",
                            tr_bytes as f64 / tr_last.elapsed().as_secs_f64() / 1e6,
                            tr_reads,
                            if tr_reads > 0 { tr_bytes / tr_reads as u64 } else { 0 },
                            tr_read_t,
                            tr_disp_t,
                        );
                        tr_last = std::time::Instant::now();
                        tr_bytes = 0;
                        tr_reads = 0;
                        tr_read_t = std::time::Duration::ZERO;
                        tr_disp_t = std::time::Duration::ZERO;
                    }
                    gate.wait_below_high_water();
                    let tr0 = trace.then(std::time::Instant::now);
                    match reader.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => {
                            if let Some(tr0) = tr0 {
                                tr_read_t += tr0.elapsed();
                                tr_reads += 1;
                                tr_bytes += n as u64;
                            }
                            // ConPTY's startup query is answered here, before the
                            // ring or a client can see it: the shell is held back
                            // until the answer lands, and a query left in the stream
                            // would be answered a second time by whoever attached.
                            // Past a pane's first bytes this borrows the read as is.
                            let (raw, asked) = startup.strip(&buf[..n]);
                            if asked && let Ok(mut w) = writer.lock() {
                                let _ = w.write_all(startup_query::REPLY);
                                let _ = w.flush();
                            }
                            if raw.is_empty() {
                                continue;
                            }
                            let raw: &[u8] = &raw;
                            // Kitty graphics: strip any image sequences out of the
                            // stream before anything else sees them. On the common
                            // no-graphics chunk this borrows `raw` unchanged; only a
                            // chunk that actually carries `\x1b_G…` allocates. Query
                            // replies are written straight back to the PTY here, and
                            // any images/deletes are forwarded to the subscriber
                            // out-of-band below — none of it enters the replay ring.
                            //
                            // `frames` is the ordered list of out-of-band frames to
                            // forward *in stream position*: a kitty image anchors to
                            // the cursor cell as it stood when its command appeared,
                            // so the client must apply the text before an image, then
                            // the image, then the text after it, in that order. On
                            // the no-graphics fast path `frames` stays empty and the
                            // whole chunk is sent as one `Output`; only a chunk with
                            // graphics splits into interleaved frames.
                            let mut frames: Vec<GraphicsFrame> = Vec::new();
                            // The Windows monitor can detect a login between reads.
                            #[cfg(windows)]
                            graphics.set_local(state.lock().unwrap().remote.is_none());
                            let mut passthrough: std::borrow::Cow<[u8]> = match graphics.sniff(raw) {
                                Sniffed::Plain(b) => std::borrow::Cow::Borrowed(b),
                                Sniffed::Segments(segs) => {
                                    let mut pass = Vec::new();
                                    for seg in segs {
                                        match seg {
                                            Segment::Output(b) => {
                                                pass.extend_from_slice(&b);
                                                frames.push(GraphicsFrame::Output(b));
                                            }
                                            Segment::Query(reply) => {
                                                if let Ok(mut w) = writer.lock() {
                                                    let _ = w.write_all(&reply);
                                                    let _ = w.flush();
                                                }
                                            }
                                            Segment::Image(img) => {
                                                push_image_frame(&mut frames, img.encode_frame());
                                            }
                                            Segment::ImageFromMedium(transfer) => {
                                                // File/shm handoff on a local pane:
                                                // read (and unlink) the object here,
                                                // then forward the raw pixels exactly
                                                // like an inline image. This is the
                                                // fast path that skips the client-side
                                                // inflate the compressed-inline `t=d`
                                                // fallback would force. A failed read
                                                // just drops the frame — the sender
                                                // reclaims its own object.
                                                if let Some(img) = transfer.resolve() {
                                                    push_image_frame(
                                                        &mut frames,
                                                        img.encode_frame(),
                                                    );
                                                }
                                            }
                                            Segment::Delete(d) => {
                                                frames.push(GraphicsFrame::Delete(d.encode()));
                                            }
                                        }
                                    }
                                    std::borrow::Cow::Owned(pass)
                                }
                            };
                            let bytes: &[u8] = &passthrough;
                            // Sniff first (cheap, over the same bytes); collect any
                            // cwd/prompt change to emit while we hold the lock.
                            if sniffer.clink_prompt_seen {
                                let st = state.lock().unwrap();
                                sniffer.cmd_command_pending |= st.command_input.submitted;
                                cmd_input_queued |= st.command_input.queued;
                            }
                            let mut signals = sniffer.feed(bytes);

                            let poll_now = std::time::Instant::now() >= next_remote_check;
                            if poll_now {
                                next_remote_check =
                                    std::time::Instant::now() + REMOTE_CONTEXT_POLL_INTERVAL;
                                if cmd_input_queued
                                    && !sniffer.reports_command_start()
                                    && !foreground_running(false)
                                {
                                    cmd_input_queued = false;
                                }
                            }

                            // Clink's raw cwd report comes from its own prompt.
                            // Its helper may still be a child process then.
                            // The batch wrapper's earlier report is guarded by
                            // the process tree until Clink takes over editing.
                            let own_cmd_prompt = sniffer.clink_prompt_seen
                                && !sniffer.cmd_command_pending
                                && (!cmd_input_queued
                                    || sniffer.reports_command_start()
                                    || signals.clink_prompt_report);

                            if signals.shell.iter().any(|s| s.at_prompt)
                                && !own_cmd_prompt
                                && (sniffer.cmd_command_pending
                                    || foreground_running(sniffer.reports_command_start()))
                            {
                                for s in signals.shell.iter_mut() {
                                    s.at_prompt = false;
                                }
                                signals.shell.dedup();
                            }

                            // The guard above can only refuse to arm the editor
                            // at the moment a prompt mark arrives. A shell that
                            // reports no command start emits nothing when the
                            // user presses Enter, so nothing re-evaluates the
                            // pane for the whole run of what was submitted —
                            // bare cmd hands a full-screen program the line and
                            // hitty keeps drawing over it. Ask the process tree
                            // on the probe cadence instead. The next prompt's
                            // own report is what arms the editor again.
                            if poll_now
                                && sniffer.shell.at_prompt
                                && !own_cmd_prompt
                                && (sniffer.cmd_command_pending
                                    || foreground_running(sniffer.reports_command_start()))
                            {
                                sniffer.shell.at_prompt = false;
                                signals.shell.push(sniffer.shell.clone());
                            }

                            let remote = if poll_now || signals.cwd.is_some() || !signals.shell.is_empty() {
                                let managed = {
                                    let st = state.lock().unwrap();
                                    st.remote
                                        .as_ref()
                                        .is_some_and(|remote| remote.kind != RemoteKind::Ssh)
                                };
                                (!managed).then(&foreground_remote)
                            } else {
                                None
                            };
                            let agent = poll_now.then(&foreground_agent_fn).flatten();
                            let app = poll_now.then(&foreground_app_fn).flatten();
                            let probed_cwd = poll_now.then(&foreground_cwd_fn).flatten();

                            let tr1 = trace.then(std::time::Instant::now);
                            let may_change_facts = signals.cwd.is_some()
                                || signals.title.is_some()
                                || !signals.agent_events.is_empty()
                                || signals.notification.is_some()
                                || !signals.shell.is_empty()
                                || remote.is_some()
                                || agent.is_some()
                                || probed_cwd.is_some();
                            let mut st = state.lock().unwrap();
                            let facts_before = may_change_facts.then(|| observed_facts(&st));
                            let previous_activity = st.last_terminal_activity_ms;
                            let defer_output = !signals.agent_events.is_empty();
                            if !defer_output {
                                st.ring.append(bytes);
                                fan_out_output(&mut st, bytes, std::mem::take(&mut frames), &gate);
                            }
                            // The probe was taken before parsing these hooks;
                            // the hook and shell lifecycle must have the last word.
                            if let Some(agent) = agent {
                                apply_agent(&mut st, agent);
                            }
                            if let Some(app) = app {
                                apply_foreground_app(&mut st, app);
                            }
                            // A prompt and its directory can arrive in the same
                            // read that first reveals the SSH transition.
                            if let Some(remote) = remote {
                                apply_remote_context(&mut st, remote);
                            }
                            let (agent_ended, command_started, rejected) = apply_signals(&mut st, signals);
                            if !rejected.is_empty() {
                                suppress_markers(passthrough.to_mut(), 0, &rejected);
                                let mut offset = 0;
                                for frame in &mut frames {
                                    if let GraphicsFrame::Output(text) = frame {
                                        let len = text.len();
                                        suppress_markers(text, offset, &rejected);
                                        offset += len;
                                    }
                                }
                            }
                            let bytes: &[u8] = &passthrough;
                            if defer_output {
                                st.ring.append(bytes);
                                fan_out_output(&mut st, bytes, frames, &gate);
                            }
                            if st.agent.is_none() {
                                output_activity = None;
                            } else {
                                let size = st.ring.tail_size();
                                let observation = output_activity.get_or_insert_with(|| {
                                    super::terminal_activity::OutputActivity::new(size)
                                });
                                if observation.feed(bytes, size) {
                                    note_terminal_activity(&mut st);
                                }
                            }
                            // Keep kitty file/shm transfer gated on the pane's
                            // *current* locality: an `ssh` that just took the PTY
                            // must stop us honoring host-local object names. Cheap
                            // and only meaningful when a probe follows.
                            graphics.set_local(st.remote.is_none());
                            apply_probed_cwd(&mut st, probed_cwd);
                            write_ready_ssh_resume(&mut st, &writer);
                            if let Some(tr1) = tr1 {
                                tr_disp_t += tr1.elapsed();
                            }
                            let pane = st.id;
                            let alive = st.alive;
                            let facts_after = may_change_facts.then(|| observed_facts(&st));
                            let activity = st.last_terminal_activity_ms;
                            drop(st);
                            if shutting_down.load(Ordering::SeqCst) {
                                continue;
                            }
                            if let (Some(before), Some(after)) = (facts_before, facts_after)
                                && (facts_changed(&before, &after) || agent_ended || command_started)
                            {
                                let agent_changed = agent_ended || agent_facts_changed(
                                    before.agent.as_ref(),
                                    after.agent.as_ref(),
                                );
                                publish_facts(pane, alive, after, agent_changed, command_started);
                            } else if activity != previous_activity {
                                publish_terminal_activity(pane, activity);
                            }
                        }
                        Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(_) => break,
                    }
                }

                death.report(&state, &shutting_down);
            })
            .expect("spawn daemon pane reader thread")
    }

    pub fn attach(&self, subscriber: Sender<DaemonMsg>) -> u64 {
        let mut st = self.state.lock().unwrap();
        let epoch = attach_subscriber(&mut st, subscriber);
        self.gate.reset();
        epoch
    }

    pub fn detach(&self, epoch: u64) -> bool {
        let mut st = self.state.lock().unwrap();
        if st.subscriber_epoch == epoch {
            st.subscriber = None;
            self.gate.reset();
        }
        !st.alive && st.subscriber.is_none()
    }

    pub fn observe(&self, observer: Sender<DaemonMsg>, gate: Arc<OutputGate>) -> u64 {
        let mut st = self.state.lock().unwrap();
        observe_subscriber(&mut st, observer, gate)
    }

    pub fn unobserve(&self, observer_id: u64) {
        let mut st = self.state.lock().unwrap();
        st.observers.retain(|obs| obs.id != observer_id);
    }

    pub fn controls(&self, epoch: u64) -> bool {
        self.state.lock().unwrap().subscriber_epoch == epoch
    }

    pub fn agent_state(&self) -> Option<crate::daemon::control::PaneAgentState> {
        agent_state_snapshot(&self.state.lock().unwrap())
    }

    pub(crate) fn collaboration_send(
        self: &Arc<Self>,
        request_id: String,
        session_id: String,
        text: String,
    ) -> std::io::Result<crate::daemon::collaboration::RequestResult> {
        use crate::core::cli_agent::AgentStatus;
        use crate::daemon::collaboration::{RequestResult, request_in_prompt};
        let _ordered = self.agent_reports.lock().unwrap();
        if text.len() > 256 * 1024 || request_in_prompt(&text) != Some(request_id.as_str()) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "invalid collaboration envelope or message too large",
            ));
        }
        let hc = self.hc_session();
        let cancelled = Arc::new(AtomicBool::new(false));
        let result = {
            let mut st = self.state.lock().unwrap();
            let session = st
                .agent_session
                .as_ref()
                .filter(|s| s.session_id.as_deref() == Some(&session_id))
                .ok_or_else(|| {
                    std::io::Error::other("agent conversation changed or has no reported identity")
                })?;
            if !st.alive || !matches!(session.status, AgentStatus::Idle | AgentStatus::Done) {
                return Err(std::io::Error::other(
                    "agent is busy, blocked, or unavailable; nothing was sent",
                ));
            }
            let result = RequestResult {
                pane: self.id,
                request_id: request_id.clone(),
                session_id,
                agent: st
                    .agent
                    .ok_or_else(|| std::io::Error::other("no agent"))?
                    .slug()
                    .into(),
                terminal: hc.as_ref().map(|s| s.address().into()),
                status: "sending".into(),
                delivery: "pending".into(),
                prompt_accepted: false,
                turn_id: None,
                reply: None,
                reason: None,
                message: None,
            };
            st.requests.begin(result.clone())?;
            st.requests.sending(request_id.clone(), cancelled.clone());
            result
        };
        let pane = self.clone();
        // hc's send deadline does not cover waiting for a human draft. Keep
        // the one delivery worker alive independently of the CLI wait budget.
        std::thread::Builder::new()
            .name("hitty-agent-send".into())
            .spawn(move || {
                let delivered = if let Some(hc) = hc {
                    hc.send_guarded(text, format!("hitty-request-{request_id}"), &cancelled)
                } else {
                    pane.collaboration_send_native(&request_id, &text, &cancelled)
                };
                pane.state
                    .lock()
                    .unwrap()
                    .requests
                    .delivery(&request_id, delivered);
            })
            .map_err(|error| {
                self.state.lock().unwrap().requests.delivery(
                    &result.request_id,
                    crate::daemon::collaboration::Delivery::Rejected(error.to_string()),
                );
                std::io::Error::other(error)
            })?;
        Ok(result)
    }

    fn collaboration_send_native(
        &self,
        request_id: &str,
        text: &str,
        cancelled: &AtomicBool,
    ) -> crate::daemon::collaboration::Delivery {
        use crate::daemon::collaboration::Delivery;
        let send = |bytes: &[u8], pasted: bool| {
            // Hold the state through this write so an accepted permission or
            // replacement hook cannot slip between the guard and Enter.
            let mut state = self.state.lock().unwrap();
            let request = state
                .requests
                .get(request_id)
                .map_err(|e| Delivery::Rejected(e.to_string()))?;
            if cancelled.load(Ordering::SeqCst)
                || !state.alive
                || state.agent_session.as_ref().is_none_or(|s| {
                    s.session_id.as_deref() != Some(&request.session_id)
                        || !matches!(
                            s.status,
                            crate::core::cli_agent::AgentStatus::Idle
                                | crate::core::cli_agent::AgentStatus::Done
                        )
                })
            {
                return Err(if pasted {
                    Delivery::Uncertain("agent changed after paste; Enter was not sent; inspect the draft before retrying".into())
                } else {
                    Delivery::Cancelled
                });
            }
            let mut writer = self
                .writer
                .lock()
                .map_err(|_| Delivery::Uncertain("terminal writer unavailable".into()))?;
            writer
                .write_all(bytes)
                .and_then(|_| writer.flush())
                .map_err(|e| Delivery::Uncertain(e.to_string()))?;
            drop(writer);
            note_agent_input(&mut state, bytes);
            let activity = note_terminal_activity(&mut state);
            drop(state);
            publish_terminal_activity(self.id, activity);
            Ok(())
        };
        let text = text
            .replace("\r\n", "\n")
            .replace('\r', "\n")
            .replace('\x1b', "");
        if let Err(result) = send(format!("\x1b[200~{text}\x1b[201~").as_bytes(), false) {
            return result;
        }
        std::thread::sleep(Duration::from_millis(200));
        match send(b"\r", true) {
            Ok(()) => Delivery::Delivered,
            Err(result) => result,
        }
    }

    pub(crate) fn collaboration_screen_blocked(
        &self,
        request_id: &str,
        session_id: &str,
    ) -> std::io::Result<crate::daemon::collaboration::RequestResult> {
        let mut state = self.state.lock().unwrap();
        state.requests.screen_blocked(request_id, session_id)
    }

    pub(crate) fn collaboration_wait(
        &self,
        request_id: &str,
        timeout_ms: u64,
    ) -> std::io::Result<crate::daemon::collaboration::RequestResult> {
        let snapshot = || {
            let mut st = self.state.lock().unwrap();
            if !st.alive {
                st.requests.ended("exited");
            }
            st.requests.get(request_id)
        };
        let mut result = snapshot()?;
        let timeout = Duration::from_millis(timeout_ms.min(1000));
        if !result.finished() && result.status != "sending" && !timeout.is_zero() {
            if let Some(hc) = self.hc_session() {
                let waited = hc.call_terminal("terminal.wait", serde_json::json!({
                    "caller": format!("hitty-request-{request_id}"), "timeout": timeout.as_secs_f64()
                }), Duration::from_secs(3));
                result = snapshot()?;
                if !result.finished() {
                    match waited {
                        Ok(wait) if wait["reason"] == "exit" => result.status = "exited".into(),
                        Ok(wait) if wait["status"] == "blocked" => result.status = "waiting".into(),
                        Ok(wait) if wait["status"] == "error" => {
                            result.status = "core_error".into();
                        }
                        Ok(wait)
                            if wait["ended"] == true
                                && wait["reason"] == "status"
                                && wait["status"].is_null() =>
                        {
                            result.status = "core_cleared".into();
                        }
                        Ok(_) => {}
                        Err(error) => {
                            result.reason = Some("core_unavailable".into());
                            result.message = Some(error.to_string());
                        }
                    }
                }
            } else {
                std::thread::sleep(timeout);
                result = snapshot()?;
            }
        }
        Ok(result)
    }

    pub(crate) fn agent_prompt(
        &self,
        text: String,
        caller: String,
    ) -> std::io::Result<crate::daemon::collaboration::PromptSendResult> {
        use crate::daemon::collaboration::PromptSendResult;
        if text.len() > 256 * 1024 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "prompt too large",
            ));
        }
        let hc = self.hc_session();
        let engine = if hc.is_some() {
            "herdr-core"
        } else if matches!(self.backend, PaneBackend::NativeSsh(_)) {
            "native-ssh"
        } else {
            "native"
        };
        if let Some(hc) = hc {
            check_prompt_target(&self.state.lock().unwrap(), false)?;
            let mut result = hc.prompt(text, caller).map_err(std::io::Error::other)?;
            result.pane = self.id;
            return Ok(result);
        }

        let send = |bytes: &[u8], pasted: bool| -> std::io::Result<(Option<String>, u64)> {
            let mut state = self.state.lock().unwrap();
            check_prompt_target(&state, pasted)?;
            let mut writer = self
                .writer
                .lock()
                .map_err(|_| std::io::Error::other("terminal writer unavailable"))?;
            writer.write_all(bytes)?;
            writer.flush()?;
            drop(writer);
            note_agent_input(&mut state, bytes);
            let activity = note_terminal_activity(&mut state);
            let status = state
                .agent_session
                .as_ref()
                .map(|s| s.status.name().to_string());
            let turns = state.agent_turns;
            drop(state);
            publish_terminal_activity(self.id, activity);
            Ok((status, turns))
        };

        let sanitized = text
            .replace("\r\n", "\n")
            .replace('\r', "\n")
            .replace('\x1b', "");
        send(format!("\x1b[200~{sanitized}\x1b[201~").as_bytes(), false)?;
        std::thread::sleep(Duration::from_millis(200));
        let (status, turns) = send(b"\r", true)?;
        Ok(PromptSendResult {
            pane: self.id,
            engine: engine.into(),
            terminal: None,
            status,
            turn: Some(turns),
            started: None,
        })
    }

    pub(crate) fn agent_prompt_wait(
        &self,
        caller: String,
        timeout_ms: u64,
    ) -> std::io::Result<crate::daemon::collaboration::PromptWaitResult> {
        use crate::daemon::collaboration::PromptWaitResult;
        let hc = self.hc_session();
        let (alive, engine, status, turns) = {
            let st = self.state.lock().unwrap();
            let engine = if hc.is_some() {
                "herdr-core"
            } else if matches!(self.backend, PaneBackend::NativeSsh(_)) {
                "native-ssh"
            } else {
                "native"
            };
            (
                st.alive,
                engine,
                st.agent_session
                    .as_ref()
                    .map(|s| s.status.name().to_string()),
                st.agent_turns,
            )
        };
        if !alive {
            return Ok(PromptWaitResult {
                pane: self.id,
                engine: engine.into(),
                terminal: hc.as_ref().map(|s| s.address().to_string()),
                ended: true,
                reason: Some("exit".into()),
                status: Some("exited".into()),
                turn: Some(turns),
            });
        }
        if let Some(hc) = hc {
            let mut waited = hc
                .prompt_wait(caller, timeout_ms)
                .map_err(std::io::Error::other)?;
            waited.pane = self.id;
            return Ok(waited);
        }
        let timeout = Duration::from_millis(timeout_ms.min(1000));
        if !timeout.is_zero() {
            std::thread::sleep(timeout);
        }
        let st = self.state.lock().unwrap();
        Ok(PromptWaitResult {
            pane: self.id,
            engine: engine.into(),
            terminal: None,
            ended: !st.alive,
            reason: (!st.alive).then(|| "exit".into()),
            status: if st.alive {
                st.agent_session
                    .as_ref()
                    .map(|s| s.status.name().to_string())
                    .or(status)
            } else {
                Some("exited".into())
            },
            turn: Some(st.agent_turns),
        })
    }

    pub(super) fn catch_up_agent(&self, machine: &Arc<crate::core::machine::MachineStore>) {
        // Hold the pane lock through publication so a newer hook or exit
        // cannot be overtaken by this replay of an early observation.
        catch_up_agent(&self.state.lock().unwrap(), machine);
    }

    pub(super) fn managed_ssh(&self) -> Option<crate::daemon::protocol::ManagedSshPane> {
        self.state.lock().unwrap().managed_ssh.clone()
    }

    pub(super) fn recent_activity(&self) -> Option<(Option<AgentActivity>, Option<u64>)> {
        let state = self.state.lock().ok()?;
        Some((state.last_agent_activity, state.last_terminal_activity_ms))
    }

    pub(super) fn remember_screen_activity(&self, activity: AgentActivity) {
        let mut state = self.state.lock().unwrap();
        if state.alive
            && state
                .last_agent_activity
                .is_none_or(|old| old.unix_ms < activity.unix_ms)
        {
            state.last_agent_activity = Some(activity);
        }
    }

    /// Enter can submit a first turn or select a different conversation in
    /// an agent's own picker. An existing ID may still name the old thread.
    /// Check only the submitting pane and coalesce repeated submits.
    pub(super) fn write_interactive_input(self: &Arc<Self>, bytes: &[u8]) {
        if let Err(error) = self.try_write_interactive_input(bytes) {
            self.report_input_failure(&error);
        }
    }

    pub(super) fn try_write_interactive_input(self: &Arc<Self>, bytes: &[u8]) -> io::Result<()> {
        self.try_write_input(bytes)?;
        if !contains_enter(bytes) {
            return Ok(());
        }
        let Some(pty) = self.pty() else {
            return Ok(());
        };
        if self.state.lock().unwrap().probe_eligible_agent().is_none()
            || !pty.submission_probes.request()
        {
            return Ok(());
        }
        let weak = Arc::downgrade(self);
        let probes = pty.submission_probes.clone();
        let worker = std::thread::Builder::new()
            .name("hitty-agent-session".into())
            .spawn(move || {
                while probes.wait_for_probe() {
                    let Some(pane) = weak.upgrade() else { return };
                    if pane.shutting_down.load(Ordering::Acquire) {
                        return;
                    }
                    pane.refresh_agent_session();
                }
            });
        if let Err(error) = worker {
            *pty.submission_probes.next.lock().unwrap() = None;
            log::warn!("could not start early agent session check: {error}");
        }
        Ok(())
    }

    pub(crate) fn refresh_agent_session(&self) {
        use crate::daemon::agent_session::{LiveSession, probe};

        let Some(pty) = self.pty() else { return };
        let Some(shell_pid) = pty.shell_pid else {
            return;
        };
        let (agent, before, argv) = {
            let state = self.state.lock().unwrap();
            let Some(agent) = state.probe_eligible_agent() else {
                return;
            };
            (agent, state.agent_session.clone(), state.agent_argv.clone())
        };
        let Some(observed) = probe(agent, shell_pid, pty_foreground_pgid(&pty.master)) else {
            return;
        };
        let (id, config_dir) = match observed {
            LiveSession::Saved { id, config_dir } => (Some(id), config_dir),
            LiveSession::Unsaved(id) => {
                if before
                    .as_ref()
                    .and_then(|session| session.session_id.as_deref())
                    .is_none_or(|saved| saved == id)
                {
                    return;
                }
                (None, None)
            }
        };
        let mut state = self.state.lock().unwrap();
        if state.probe_eligible_agent() != Some(agent)
            || state.agent_session != before
            || state.agent_argv != argv
        {
            return;
        }
        let detected_argv = config_dir.as_deref().and_then(|dir| {
            let saved = before
                .as_ref()
                .and_then(|session| session.launch_argv.as_deref());
            agent.qoder_observed_argv(argv.as_deref().or(saved), dir)
        });
        if config_dir.is_some() && detected_argv.is_none() {
            return;
        }
        state.requests.session(id.as_deref());
        let session = state.agent_session.get_or_insert_with(Default::default);
        if session.session_id == id
            && detected_argv
                .as_ref()
                .is_none_or(|args| session.launch_argv.as_ref() == Some(args))
        {
            return;
        }
        if agent == crate::core::cli_agent::CLIAgent::Codex {
            session.reset_on_codex_switch(id.as_deref());
        }
        session.session_id = id;
        session.unstarted = false;
        if session.session_id.is_none() {
            // An in-app switch to an empty conversation invalidates an older
            // resume selector. Keep the original argv separately for when
            // the new conversation has history of its own.
            session.launch_argv = Some(Vec::new());
        } else if detected_argv.is_some() {
            session.launch_argv = detected_argv;
        } else if session.launch_argv.as_ref().is_none_or(Vec::is_empty) {
            session.launch_argv = argv;
        }
        let facts = observed_facts(&state).agent;
        crate::core::machine::observe_pane(state.id, |record| record.agent = facts);
        publish_agent_status(&mut state);
    }

    pub fn report_agent_event(&self, pid: u32, body: &str) -> Result<(), String> {
        let shell = self
            .pty()
            .and_then(|pty| pty.shell_pid)
            .ok_or_else(|| format!("pane {} runs no local process", self.id))?;
        if !crate::daemon::procinfo::descends_from(pid, shell) {
            return Err(format!("process {pid} does not run in pane {}", self.id));
        }
        self.apply_reported_agent_event(body, AgentEventOrigin::Process)
    }

    /// Apply a socket report and preserve the fork's conversation markers.
    pub(super) fn apply_reported_agent_event(
        &self,
        body: &str,
        origin: AgentEventOrigin<'_>,
    ) -> Result<(), String> {
        let _ordered = self.agent_reports.lock().unwrap();
        let mut st = self.state.lock().unwrap();
        let event = crate::core::cli_agent::parse_agent_event_body(body.as_bytes())
            .ok_or_else(|| "not an agent event".to_string())?;
        if let AgentEventOrigin::SharedCodex(expected) = origin
            && *expected != CodexCandidate::from_state(&st)
        {
            return Ok(());
        }
        if !accepts_agent_event(&st, &event, &origin) {
            return Ok(());
        }
        let before = observed_facts(&st);
        // A repeated Stop can fill in a missing reply. Do not let it
        // publish idle again after the terminal has started another turn.
        let duplicate = duplicate_stop(&st, &event);
        apply_socket_agent_event(&mut st, body, &self.gate, origin)?;
        let after = observed_facts(&st);
        let publication = self.hc_session().filter(|_| !duplicate).and_then(|hc| {
            crate::core::agent_hooks::hc_status_sequence(
                st.agent,
                st.agent_session.as_ref().map(|s| s.status),
                event.kind,
            )
            .map(|bytes| (hc, bytes))
        });
        drop(st);
        if let Some((hc, bytes)) = publication {
            let shell = hc.publication_pid().map_err(|e| e.to_string())?;
            crate::core::agent_hooks::publish_to_process_terminal(shell, &bytes)
                .map_err(|e| format!("accepted hook could not publish hc status: {e}"))?;
        }
        if !self.shutting_down.load(Ordering::SeqCst) && facts_changed(&before, &after) {
            publish_facts(self.id, true, after, true, false);
        }
        Ok(())
    }

    pub(super) fn shell_pid(&self) -> Option<u32> {
        self.pty()?.shell_pid
    }

    pub fn codex_candidate(&self) -> CodexCandidate {
        CodexCandidate::from_state(&self.state.lock().unwrap())
    }

    pub fn gate(&self) -> Arc<OutputGate> {
        self.gate.clone()
    }

    pub fn write_input(&self, bytes: &[u8]) {
        if let Err(error) = self.try_write_input(bytes) {
            self.report_input_failure(&error);
        }
    }

    pub(crate) fn try_write_input(&self, bytes: &[u8]) -> io::Result<()> {
        if bytes.is_empty() {
            return Ok(());
        }
        dismiss_pending_restore_on_submit(self.id, bytes);
        let activity = {
            let mut state = self.state.lock().unwrap();
            let interactive = !only_terminal_replies(bytes);
            if interactive && state.pending_ssh_resume.take().is_some() {
                end_agent(&mut state);
                crate::core::machine::observe_pane(self.id, |pane| pane.agent = None);
            }
            note_agent_input(&mut state, bytes);
            interactive
                .then(|| note_terminal_activity(&mut state))
                .flatten()
        };
        if let Some(activity) = activity {
            publish_terminal_activity(self.id, Some(activity));
        }
        self.write_to_terminal(bytes)
    }

    pub(super) fn write_passive_input(&self, bytes: &[u8]) {
        if let PaneBackend::NativeSsh(backend) = &self.backend {
            backend.handle.passive_input(bytes);
        } else if let Some(hc) = self.hc_session() {
            if let Err(error) = hc.automatic_input(bytes) {
                self.report_input_failure(&io::Error::other(format!(
                    "pane {} input delivery failed: {error}; input was not retried",
                    self.id
                )));
            }
        } else if let Err(error) = self.write_to_terminal(bytes) {
            self.report_input_failure(&error);
        }
    }

    fn write_to_terminal(&self, bytes: &[u8]) -> io::Result<()> {
        let result = self
            .writer
            .lock()
            .map_err(|_| io::Error::other("terminal writer is unavailable"))
            .and_then(|mut writer| writer.write_all(bytes).and_then(|_| writer.flush()));
        match result {
            Ok(()) => {
                self.input_failed.store(false, Ordering::SeqCst);
                Ok(())
            }
            Err(error) => Err(io::Error::other(format!(
                "pane {} input delivery failed: {error}; delivery may be partial; input was not retried",
                self.id
            ))),
        }
    }

    fn report_input_failure(&self, error: &io::Error) {
        log::warn!("{error}");
        if self.input_failed.swap(true, Ordering::SeqCst) {
            return;
        }
        let message: String = error
            .to_string()
            .chars()
            .take(500)
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect();
        let bytes = format!("\r\n[Hitty: {message}]\r\n");
        let mut state = self.state.lock().unwrap();
        state.ring.append(bytes.as_bytes());
        fan_out_output(&mut state, bytes.as_bytes(), Vec::new(), &self.gate);
    }

    pub fn resume_agent(&self, resume: &crate::daemon::protocol::AgentResume) -> io::Result<()> {
        let mut state = self.state.lock().unwrap();
        remember_agent_resume(&mut state, resume)?;
        if state
            .remote
            .as_ref()
            .is_some_and(|remote| remote.kind == RemoteKind::NativeSsh)
        {
            state.pending_ssh_resume = Some(resume.clone());
            write_ready_ssh_resume(&mut state, &self.writer);
            return Ok(());
        }
        drop(state);
        self.try_write_input(format!("{}\r", resume.command).as_bytes())
    }

    pub fn procs(&self) -> crate::daemon::protocol::PaneProcs {
        let Some(pty) = self.pty() else {
            return Default::default();
        };
        let Some(shell_pid) = pty.shell_pid else {
            return Default::default();
        };
        crate::daemon::procinfo::snapshot(shell_pid, pty_foreground_pgid(&pty.master))
    }

    fn pty(&self) -> Option<&PtyBackend> {
        match &self.backend {
            PaneBackend::Pty(p) => Some(p),
            PaneBackend::NativeSsh(_) => None,
        }
    }

    pub(super) fn refresh_core_report(&self) {
        let Some(hc) = self.hc_session() else { return };
        let mut st = self.state.lock().unwrap();
        if !st.alive || self.shutting_down.load(Ordering::SeqCst) {
            return;
        }
        let report = hc.agent_report(st.id);
        if st.core_report != report {
            st.core_report = report;
            if st.agent.is_some() {
                publish_agent_status(&mut st);
            }
        }
        // A quiet agent can emit its only status before Core identifies the
        // foreground process. Retry on either event, even for an unchanged
        // report. Only the live process may establish the missing identity.
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        if st.agent.is_none()
            && st.core_report.is_some()
            && let Some(pid) = hc.foreground_pid().and_then(|p| i32::try_from(p).ok())
            && let Some(detected) = agent_for_pid(pid)
        {
            apply_agent(&mut st, Some(detected));
            if st.agent.is_some() {
                let id = st.id;
                let facts = observed_facts(&st);
                drop(st);
                publish_facts(id, true, facts, true, false);
            }
        }
    }

    /// The existing hc terminal, for adapters that must share its identity.
    pub(crate) fn hc_session(&self) -> Option<Arc<crate::daemon::hc::Session>> {
        self.pty()?.hc.clone()
    }

    pub(crate) fn runtime(&self) -> crate::daemon::protocol::PaneRuntime {
        if let Some(session) = self.hc_session() {
            session.runtime()
        } else {
            crate::daemon::protocol::PaneRuntime {
                engine: if matches!(self.backend, PaneBackend::NativeSsh(_)) {
                    "native-ssh"
                } else {
                    "native"
                }
                .into(),
                fallback_reason: self.pty().and_then(|p| p.fallback_reason.clone()),
                ..Default::default()
            }
        }
    }

    pub fn resize(&self, size: WinSize) {
        let mut state = self.state.lock().unwrap();
        // The remote server echoes the size in stream order with its output.
        if state.managed_ssh.is_none() {
            resize_state(&mut state, size);
        }
        drop(state);
        match &self.backend {
            PaneBackend::Pty(p) => {
                if let Ok(master) = p.master.lock() {
                    if let Some(master) = master.as_ref() {
                        let _ = master.resize(pty_size(size));
                    }
                }
            }
            PaneBackend::NativeSsh(b) => b.handle.resize(size),
        }
    }

    pub fn alive(&self) -> bool {
        self.state.lock().unwrap().alive
    }

    pub fn info(&self) -> PaneInfo {
        let (cwd, osc_title, alive) = {
            let st = self.state.lock().unwrap();
            (st.cwd.clone(), st.osc_title.clone(), st.alive)
        };
        PaneInfo {
            pane_id: self.id,
            cwd: cwd.or_else(|| self.foreground_cwd()),
            title: self.foreground_title(),
            osc_title,
            alive,
            owner: self.owner.clone(),
            runtime: self.runtime(),
        }
    }

    pub(crate) fn remote_context(&self) -> Option<RemoteContext> {
        let cached = self.state.lock().unwrap().remote.clone();
        cached.or_else(|| self.foreground_remote_context())
    }

    /// The pane's screen, capped for storage, with the mark that says how much
    /// output it had produced when the copy was taken.
    ///
    /// Both come from one acquisition of the state lock. Reading them apart
    /// would let output land in between, and the writer would then record a
    /// mark that claims to cover bytes its snapshot does not have — a pane
    /// that stopped producing at that moment would keep the stale copy for
    /// good, because its mark would never move again.
    /// The mark alone, for deciding whether a snapshot is worth taking:
    /// [`scrollback_snapshot`](Self::scrollback_snapshot) clones the whole
    /// ring under the state lock, which is a lot to pay every tick for the
    /// answer "nothing changed". A pane that moves between this read and the
    /// snapshot is fine — the snapshot returns its own mark, and that pair is
    /// what gets recorded.
    pub fn scrollback_mark(&self) -> u64 {
        self.state.lock().unwrap().ring.appended
    }

    pub fn scrollback_snapshot(
        &self,
    ) -> (Vec<crate::daemon::scrollback::Segment>, Option<String>, u64) {
        let st = self.state.lock().unwrap();
        let mut segments = st.ring.snapshot();
        crate::daemon::scrollback::trim_to(&mut segments, crate::daemon::scrollback::SNAPSHOT_CAP);
        (segments, st.osc_title.clone(), st.ring.appended)
    }

    /// A daemon restart detaches externally hosted terminals without ending them.
    pub(crate) fn shutdown(&self) {
        if let PaneBackend::NativeSsh(backend) = &self.backend {
            if !self.shutting_down.swap(true, Ordering::SeqCst) {
                backend.handle.detach();
            }
        } else if let Some(hc) = self.pty().and_then(|p| p.hc.as_ref()) {
            self.shutting_down.store(true, Ordering::SeqCst);
            hc.preserve();
        } else {
            self.kill();
        }
    }

    #[cfg(unix)]
    pub(crate) fn is_hc(&self) -> bool {
        self.pty().is_some_and(|p| p.hc.is_some())
    }

    pub fn kill(&self) {
        self.hangup();
    }

    fn hangup(&self) {
        if self.shutting_down.swap(true, Ordering::SeqCst) {
            return;
        }
        match &self.backend {
            PaneBackend::Pty(p) => {
                if let Some(hc) = &p.hc {
                    if let Err(e) = hc.close() {
                        log::warn!("could not close hc pane {}: {e}", self.id);
                    }
                    return;
                }
                #[cfg(unix)]
                Self::signal_group(p, libc::SIGHUP);
                #[cfg(windows)]
                Self::kill_descendants(p);
                if let Ok(mut child) = p.child.lock() {
                    let _ = child.kill();
                }
                #[cfg(unix)]
                Self::signal_group(p, libc::SIGKILL);
            }
            PaneBackend::NativeSsh(b) => b.handle.close(),
        }
    }

    #[cfg(windows)]
    fn kill_descendants(pty: &PtyBackend) {
        if let Some(pid) = pty.shell_pid {
            let procs = crate::daemon::winproc::snapshot();
            for target in crate::daemon::winproc::owned_descendants(&procs, pid) {
                crate::daemon::winproc::terminate(target);
            }
        }
    }

    #[cfg(windows)]
    fn spawn_process_monitor(
        shell_pid: Option<u32>,
        report_exit: bool,
        master: Arc<Mutex<Option<Box<dyn MasterPty + Send>>>>,
        state: Arc<Mutex<PaneState>>,
        shutting_down: Arc<AtomicBool>,
        death: Arc<DeathReporter>,
    ) {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::Foundation::WAIT_TIMEOUT;
        use windows_sys::Win32::System::Threading::{
            OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
        };

        let Some(pid) = shell_pid else { return };
        let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
        if handle.is_null() {
            if !report_exit {
                return; // hc reports exit through its stream and lifecycle events.
            }
            // The process may have exited before OpenProcess ran, so go
            // straight to the close-and-report path — off this thread, since
            // pane construction is what calls us.
            std::thread::Builder::new()
                .name("hitty-daemon-pane-exit-fallback".to_string())
                .spawn(move || {
                    drain_then_report(master, state, shutting_down, death, EXIT_DRAIN_WINDOW);
                })
                .expect("spawn daemon pane exit fallback thread");
            return;
        }
        let handle = handle as isize;
        std::thread::Builder::new()
            .name("hitty-daemon-pane-exit-monitor".to_string())
            .spawn(move || {
                let handle = handle as windows_sys::Win32::Foundation::HANDLE;
                let mut process_agent = None;
                while unsafe {
                    WaitForSingleObject(handle, REMOTE_CONTEXT_POLL_INTERVAL.as_millis() as u32)
                } == WAIT_TIMEOUT
                {
                    if !report_exit && shutting_down.load(Ordering::SeqCst) {
                        break; // A preserved hc shell can outlive this pane.
                    }
                    if shutting_down.load(Ordering::SeqCst) {
                        continue;
                    }
                    // An idle editor may emit no more output after taking or
                    // returning console input. Refresh independently of reads.
                    let previous = state.lock().unwrap().remote.clone();
                    let procs = crate::daemon::winproc::snapshot();
                    let ssh = previous
                        .as_ref()
                        .is_none_or(|ctx| ctx.kind == RemoteKind::Ssh)
                        .then(|| crate::daemon::winproc::foreground_ssh(&procs, pid));
                    let (detected, suspended) = crate::daemon::winproc::foreground_agent_input(
                        &procs,
                        pid,
                        crate::core::config::agent_commands_cached(),
                    );
                    let mut st = state.lock().unwrap();
                    let before = observed_facts(&st);
                    // A silent pane has no reader poll. Discard this snapshot
                    // if the reader already observed a transition during it.
                    if st.remote == previous
                        && let Some(ssh) = ssh
                    {
                        apply_remote_context(&mut st, ssh);
                    }
                    // The first TUI frame can arrive before its process scan
                    // is due. An idle agent then emits no more output to trigger
                    // detection, so the monitor also establishes its identity.
                    if let Some(change) =
                        windows_agent_probe_signal(&mut process_agent, detected, st.agent)
                    {
                        apply_agent(&mut st, change);
                    }
                    apply_agent_input_suspended(&mut st, suspended);
                    let after = observed_facts(&st);
                    let id = st.id;
                    let alive = st.alive;
                    drop(st);
                    if !shutting_down.load(Ordering::SeqCst) && facts_changed(&before, &after) {
                        let changed =
                            agent_facts_changed(before.agent.as_ref(), after.agent.as_ref());
                        publish_facts(id, alive, after, changed, false);
                    }
                }
                unsafe {
                    CloseHandle(handle);
                }
                if report_exit {
                    drain_then_report(master, state, shutting_down, death, EXIT_DRAIN_WINDOW);
                }
            })
            .expect("spawn daemon pane exit monitor thread");
    }

    #[cfg(unix)]
    fn signal_group(pty: &PtyBackend, sig: libc::c_int) {
        if let Some(pid) = pty.shell_pid {
            unsafe {
                libc::killpg(pid as libc::pid_t, sig);
            }
        }
        let fg = pty
            .master
            .lock()
            .ok()
            .and_then(|m| m.as_ref().and_then(|m| m.process_group_leader()));
        if let Some(fg) = fg {
            if Some(fg as u32) != pty.shell_pid {
                unsafe {
                    libc::killpg(fg, sig);
                }
            }
        }
    }

    fn foreground_cwd(&self) -> Option<PathBuf> {
        let pty = self.pty()?;
        foreground_cwd(&pty.master, pty.shell_pid)
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn foreground_title(&self) -> String {
        let Some(pty) = self.pty() else {
            return String::new();
        };
        pty.master
            .lock()
            .ok()
            .and_then(|m| m.as_ref().and_then(|m| m.process_group_leader()))
            .and_then(super::procinfo::proc_name)
            .unwrap_or_default()
    }

    #[cfg(windows)]
    fn foreground_title(&self) -> String {
        let Some(pty) = self.pty() else {
            return String::new();
        };
        let Some(pid) = pty.shell_pid else {
            return String::new();
        };
        let procs = crate::daemon::winproc::snapshot();
        crate::daemon::winproc::foreground_name(&procs, pid).unwrap_or_default()
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    fn foreground_title(&self) -> String {
        String::new()
    }

    fn foreground_remote_context(&self) -> Option<RemoteContext> {
        match &self.backend {
            PaneBackend::Pty(p) => foreground_remote_context(&p.master, p.shell_pid),
            PaneBackend::NativeSsh(_) => None,
        }
    }
}

impl Drop for DaemonPane {
    fn drop(&mut self) {
        if matches!(self.backend, PaneBackend::NativeSsh(_)) {
            crate::daemon::ssh::SshManager::global().teardown_pane_forwards(self.id);
        }
        let preserved = self
            .pty()
            .and_then(|p| p.hc.as_ref())
            .is_some_and(|s| s.is_preserved());
        if !preserved {
            self.hangup();
        }
        if !preserved && let PaneBackend::Pty(p) = &self.backend {
            if let Ok(mut child) = p.child.lock() {
                let _ = child.wait();
            }
        }
        if let Some(handle) = self.reader.lock().unwrap().take() {
            join_bounded(handle, Duration::from_secs(2));
        }
        if !preserved && let PaneBackend::Pty(p) = &mut self.backend {
            if let Some(dir) = p.integration_dir.take() {
                let _ = std::fs::remove_dir_all(&dir);
            }
        }
        // The pane is over — by a kill, by the shell exiting, or by the daemon
        // shutting down — so whatever it typed goes back to the history file it
        // was seeded from. A handoff does not come through here: nothing is
        // dropped across an `exec`, which is exactly right, because the pane on
        // the other side is the same pane and still owns its file.
        if !preserved {
            crate::daemon::history::retire(self.id);
        }
    }
}

fn join_bounded(handle: JoinHandle<()>, timeout: Duration) -> bool {
    let (tx, rx) = mpsc::channel();
    if std::thread::Builder::new()
        .name("hitty-daemon-pane-join".to_string())
        .spawn(move || {
            let _ = handle.join();
            let _ = tx.send(());
        })
        .is_err()
    {
        return false;
    }
    rx.recv_timeout(timeout).is_ok()
}

fn pty_size(size: WinSize) -> PtySize {
    PtySize {
        rows: size.rows.max(1),
        cols: size.cols.max(1),
        pixel_width: size.cols.saturating_mul(size.cell_w),
        pixel_height: size.rows.saturating_mul(size.cell_h),
    }
}

struct ReplayRing {
    // ConPTY usually negotiates just once, long before the oldest retained byte.
    win32_scan: crate::daemon::win32_input::Win32InputModeScanner,
    win32_mode: Option<bool>,
    segments: VecDeque<RingSegment>,
    len: usize,
    /// Bytes ever appended, never reset — the mark the scrollback writer uses to
    /// tell a ring that has moved from one that has not. Comparing lengths would
    /// not do it: a ring at its cap stays exactly `RING_CAP` long no matter how
    /// much output flows through it, which is precisely the busy pane whose
    /// snapshot is most stale.
    appended: u64,
}

struct RingSegment {
    size: WinSize,
    bytes: VecDeque<u8>,
}

impl RingSegment {
    fn empty(size: WinSize) -> Self {
        Self {
            size,
            bytes: VecDeque::new(),
        }
    }

    fn to_vec_with_prefix(&self, prefix: &[u8]) -> Vec<u8> {
        let (a, b) = self.bytes.as_slices();
        let mut out = Vec::with_capacity(prefix.len() + self.bytes.len());
        out.extend_from_slice(prefix);
        out.extend_from_slice(a);
        out.extend_from_slice(b);
        out
    }
}

impl ReplayRing {
    fn new(size: WinSize) -> Self {
        Self {
            win32_scan: Default::default(),
            win32_mode: None,
            segments: VecDeque::from([RingSegment::empty(size)]),
            len: 0,
            appended: 0,
        }
    }

    /// A ring that starts with output some earlier pane produced.
    ///
    /// Used when a pane is restored from disk: the saved segments go in ahead
    /// of anything the new shell writes, so a client attaching sees the screen
    /// it lost and then the new prompt below it. The seeded bytes are counted
    /// into `len` — they are subject to the same cap as live output, and the
    /// cap is far above what a snapshot can hold — but not into `appended`,
    /// which exists to answer "has this pane produced anything since the last
    /// snapshot?" and would otherwise answer yes for a pane that never ran.
    fn seeded(segments: Vec<crate::daemon::scrollback::Segment>, size: WinSize) -> Self {
        let mut ring = Self::new(size);
        if segments.is_empty() {
            return ring;
        }
        ring.segments.clear();
        for seg in segments {
            ring.len += seg.bytes.len();
            ring.segments.push_back(RingSegment {
                size: seg.size,
                bytes: seg.bytes.into(),
            });
        }
        // Whatever the shell writes from here was written at *this* pane's
        // size, which is not necessarily the size the snapshot was taken at.
        ring.resize(size);
        ring
    }

    /// The geometry new output would be recorded at.
    fn tail_size(&self) -> WinSize {
        self.segments
            .back()
            .map(|seg| seg.size)
            .expect("ring always has a tail")
    }

    fn snapshot(&self) -> Vec<crate::daemon::scrollback::Segment> {
        self.segments
            .iter()
            .filter(|seg| !seg.bytes.is_empty())
            .map(|seg| crate::daemon::scrollback::Segment {
                size: seg.size,
                bytes: seg.to_vec_with_prefix(&[]),
            })
            .collect()
    }

    fn tail(&mut self) -> &mut RingSegment {
        self.segments.back_mut().expect("ring always has a tail")
    }

    fn resize(&mut self, size: WinSize) {
        let tail = self.tail();
        if tail.size == size {
            return;
        }
        if tail.bytes.is_empty() {
            tail.size = size;
            return;
        }
        if self.segments.len() >= MAX_RING_SEGMENTS {
            let old = self.segments.pop_front().expect("len >= cap");
            let head = self.segments.front_mut().expect("cap >= 2");
            let mut merged = old.bytes;
            merged.extend(head.bytes.drain(..));
            head.bytes = merged;
        }
        self.segments.push_back(RingSegment::empty(size));
    }

    fn append(&mut self, bytes: &[u8]) {
        self.win32_scan.feed(bytes, |on| self.win32_mode = Some(on));
        self.appended = self.appended.saturating_add(bytes.len() as u64);
        if bytes.len() >= RING_CAP {
            let size = self.tail().size;
            self.segments.clear();
            let mut tail = RingSegment::empty(size);
            tail.bytes.extend(&bytes[bytes.len() - RING_CAP..]);
            self.segments.push_back(tail);
            self.len = RING_CAP;
            return;
        }
        self.tail().bytes.extend(bytes);
        self.len += bytes.len();
        let mut overflow = self.len.saturating_sub(RING_CAP);
        while overflow > 0 {
            let head = self
                .segments
                .front_mut()
                .expect("len > 0 implies a segment");
            let drop = overflow.min(head.bytes.len());
            head.bytes.drain(..drop);
            self.len -= drop;
            overflow -= drop;
            if head.bytes.is_empty() && self.segments.len() > 1 {
                self.segments.pop_front();
            }
        }
    }

    // Only live output negotiates the current PTY's mode. Never infer it
    // from a previous shell's disk scrollback. Prefix the first snapshot so
    // even an older viewer can recover it without disturbing a partial tail.
    fn replay_prefix(&self) -> &'static [u8] {
        if self.appended <= RING_CAP as u64 {
            return b"";
        }
        match self.win32_mode {
            Some(true) => b"\x1b[?9001h",
            Some(false) => b"\x1b[?9001l",
            None => b"",
        }
    }

    fn replay(&self, subscriber: &Sender<DaemonMsg>) {
        let mut prefix = self.replay_prefix();
        for seg in &self.segments {
            let _ = subscriber.send(DaemonMsg::Size(seg.size));
            let _ = subscriber.send(DaemonMsg::Snapshot(seg.to_vec_with_prefix(prefix)));
            prefix = b"";
        }
    }

    #[cfg(test)]
    fn flatten(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.len);
        for seg in &self.segments {
            out.extend(&seg.bytes);
        }
        out
    }
}

fn replay_state(st: &PaneState, subscriber: &Sender<DaemonMsg>) {
    st.ring.replay(subscriber);
    if st.remote.is_some() {
        let _ = subscriber.send(DaemonMsg::RemoteContext(st.remote.clone()));
    }
    if let Some(cwd) = &st.cwd {
        let _ = subscriber.send(DaemonMsg::Cwd(cwd.clone()));
    }
    if st.shell.active {
        let _ = subscriber.send(DaemonMsg::Prompt {
            active: st.shell.active,
            at_prompt: st.shell.at_prompt,
            last_exit: st.shell.last_exit_code,
        });
    }
    if let Some(phase) = &st.ssh_phase {
        let _ = subscriber.send(DaemonMsg::SshStatus {
            phase: phase.clone(),
        });
    }
    if let Some(backing) = &st.managed_ssh {
        let _ = subscriber.send(DaemonMsg::ManagedSsh(backing.clone()));
    }
    if st.agent.is_some() {
        let _ = subscriber.send(DaemonMsg::Agent(st.agent));
    }
    if st.agent_input_suspended {
        let _ = subscriber.send(DaemonMsg::AgentInputSuspended(true));
    }
    if st.foreground_app.is_some() {
        let _ = subscriber.send(DaemonMsg::ForegroundApp(st.foreground_app));
    }
    if let Some(session) = published_session(st) {
        let _ = subscriber.send(DaemonMsg::AgentStatus(Some(session)));
    }
    if !st.alive {
        let _ = subscriber.send(DaemonMsg::Exited { code: st.exit_code });
    }
}

fn attach_subscriber(st: &mut PaneState, subscriber: Sender<DaemonMsg>) -> u64 {
    st.subscriber_epoch += 1;
    replay_state(st, &subscriber);
    st.subscriber = Some(subscriber);
    st.subscriber_epoch
}

fn observe_subscriber(
    st: &mut PaneState,
    observer: Sender<DaemonMsg>,
    gate: Arc<OutputGate>,
) -> u64 {
    st.observer_seq += 1;
    replay_state(st, &observer);
    // The replay just queued the whole ring into this channel. Charge it, or
    // the first budget check would read zero while a full scrollback is already
    // sitting there unread — an observer that never drains would be allowed a
    // ring plus a full budget before anyone noticed.
    gate.add(st.ring.len + st.ring.replay_prefix().len());
    st.observers.push(Observer {
        id: st.observer_seq,
        tx: observer,
        gate,
    });
    st.observer_seq
}

// An agent can remain visible in peers while its editor owns console input.
// Check the live pane again at submission, including before the native Enter.
fn check_prompt_target(st: &PaneState, pasted: bool) -> io::Result<()> {
    use crate::core::cli_agent::AgentStatus;
    let reason = if !st.alive {
        "pane has exited"
    } else if st.agent.is_none() {
        "no recognized agent in this pane"
    } else if st.agent_input_suspended {
        "another program owns the agent's input"
    } else {
        match st.agent_session.as_ref().map(|s| s.status) {
            Some(AgentStatus::Waiting) if !pasted => {
                return Err(io::Error::other(
                    "agent is blocked waiting on its user; nothing was sent",
                ));
            }
            Some(AgentStatus::Error) => "agent reported an error",
            Some(AgentStatus::Waiting) => "agent is waiting on its user",
            Some(AgentStatus::Working) => "agent is working on a turn",
            Some(AgentStatus::Idle | AgentStatus::Done) | None => return Ok(()),
        }
    };
    let outcome = if pasted {
        "text was pasted but Enter was not sent; inspect the pane before retrying"
    } else {
        "nothing was sent"
    };
    Err(io::Error::other(format!("{reason}; {outcome}")))
}

// A Core status describes a terminal, not a conversation. Project it only
// onto the current foreground agent, without altering hook bookkeeping.
fn current_report(st: &PaneState) -> Option<&crate::core::cli_agent::CoreAgentReport> {
    let agent = st.agent?;
    st.core_report.as_ref().filter(|r| {
        r.app.as_deref().is_none_or(|app| {
            app.is_empty()
                || app.eq_ignore_ascii_case(agent.slug())
                || app.eq_ignore_ascii_case(agent.display_name())
                || agent
                    .aliases()
                    .iter()
                    .any(|name| app.eq_ignore_ascii_case(name))
        })
    })
}

fn published_session(st: &PaneState) -> Option<crate::core::cli_agent::AgentSessionState> {
    let mut session = st.agent_session.clone();
    if let Some(report) = current_report(st) {
        session.get_or_insert_with(Default::default).core = Some(report.clone());
    }
    session
}

fn publish_agent_status(st: &mut PaneState) {
    notify(st, DaemonMsg::AgentStatus(published_session(st)));
}

fn agent_state_snapshot(st: &PaneState) -> Option<crate::daemon::control::PaneAgentState> {
    published_session(st).map(|state| crate::daemon::control::PaneAgentState {
        pane_id: st.id,
        agent: st.agent,
        state,
        reply: st.agent_reply.clone(),
        turns: st.agent_turns,
    })
}

/// What the daemon has learned about a pane that the machine tree wants to
/// hold. Compared before and after each read, and written out only when it
/// moved — every field here costs a `PaneFacts` delta to every attached client.
#[derive(Debug, PartialEq)]
struct ObservedFacts {
    cwd: Option<String>,
    osc_title: Option<String>,
    agent: Option<crate::core::machine::AgentFacts>,
    last_agent_activity: Option<AgentActivity>,
    last_terminal_activity_ms: Option<u64>,
    shell: Option<ShellSpec>,
}

fn observed_facts(st: &PaneState) -> ObservedFacts {
    let cwd = st.cwd.as_ref().map(|p| p.to_string_lossy().into_owned());
    let agent = st.agent.map(|agent| crate::core::machine::AgentFacts {
        agent,
        session_id: st.agent_session.as_ref().and_then(|s| s.session_id.clone()),
        launch_argv: st
            .agent_session
            .as_ref()
            .and_then(|s| s.launch_argv.clone())
            .or_else(|| st.agent_argv.clone()),
        restore_pending: false,
        unstarted: st.agent_session.as_ref().is_some_and(|s| s.unstarted),
        status: st.agent_session.as_ref().map(|s| s.status),
    });
    ObservedFacts {
        cwd,
        osc_title: st.osc_title.clone(),
        agent,
        last_agent_activity: st.last_agent_activity,
        last_terminal_activity_ms: st.last_terminal_activity_ms,
        shell: st.shell_spec.clone(),
    }
}

fn catch_up_agent(st: &PaneState, machine: &Arc<crate::core::machine::MachineStore>) {
    if !st.alive || st.agent.is_none() {
        return;
    }
    let Some(observed) = observed_facts(st).agent else {
        return;
    };
    if observed.session_id.is_none() && !observed.unstarted {
        return;
    }
    machine.note_pane_facts(st.id, |record| record.catch_up_agent(observed));
}

fn publish_facts(
    pane: u64,
    alive: bool,
    after: ObservedFacts,
    agent_changed: bool,
    command_started: bool,
) {
    crate::core::machine::observe_pane(pane, |p| {
        if after.cwd.is_some() {
            p.cwd = after.cwd;
        }
        // Unlike the others this one is also cleared
        // by a reset, so it is assigned either way.
        p.osc_title = after.osc_title;
        // The window may have seeded a queued resume
        // before process detection. A title/cwd update
        // must not erase that identity.
        if agent_changed {
            let mut agent = after.agent;
            if let (Some(known), Some(observed)) = (&p.agent, &mut agent)
                && known.agent == observed.agent
                && observed.launch_argv.as_deref().is_none_or(|argv| {
                    known
                        .session_id
                        .as_deref()
                        .is_some_and(|id| observed.agent.resumes_session(id, argv))
                })
            {
                // Keep a known id while the same queued
                // resume starts, even for agents with no
                // hook. Windows identity-only probes also
                // cannot invalidate the saved command.
                observed.session_id = observed
                    .session_id
                    .take()
                    .or_else(|| known.session_id.clone());
                observed.launch_argv = observed
                    .launch_argv
                    .take()
                    .or_else(|| known.launch_argv.clone());
            }
            p.agent = agent;
        } else if command_started && p.agent.as_ref().is_some_and(|a| a.restore_pending) {
            p.agent = None;
        }
        p.note_activity(after.last_agent_activity, after.last_terminal_activity_ms);
        if after.shell.is_some() {
            p.shell = after.shell;
        }
        if alive {
            p.live = true;
        }
    });
}

fn facts_changed(before: &ObservedFacts, after: &ObservedFacts) -> bool {
    before.cwd != after.cwd
        || before.osc_title != after.osc_title
        || agent_facts_changed(before.agent.as_ref(), after.agent.as_ref())
        || before.last_agent_activity != after.last_agent_activity
        || before.last_terminal_activity_ms != after.last_terminal_activity_ms
        || before.shell != after.shell
}

fn agent_facts_changed(
    before: Option<&crate::core::machine::AgentFacts>,
    after: Option<&crate::core::machine::AgentFacts>,
) -> bool {
    match (before, after) {
        (None, None) => false,
        (Some(a), Some(b)) => !a.same_launch(b) || a.status != b.status,
        _ => true,
    }
}

/// Returns whether a hook or a completed shell command ended the agent. Even
/// if no process ever started, or it started and ended in this same read,
/// that invalidates a resume seeded only in the machine tree. The second
/// result marks a command starting, which dismisses a pending user choice.
/// The final result identifies rejected hooks to omit from output and replay.
fn apply_signals(st: &mut PaneState, signals: SniffSignals) -> (bool, bool, Vec<AgentMarker>) {
    if let Some(cwd) = signals.cwd {
        if st.cwd.as_ref() != Some(&cwd) {
            notify(st, DaemonMsg::Cwd(cwd.clone()));
            st.cwd = Some(cwd);
        }
    }
    if let Some(title) = signals.title {
        // No `notify`: a window renders its own tabs from its own terminal,
        // which parsed the same sequence. This is only for the tree.
        st.osc_title = (!title.is_empty()).then_some(title);
    }
    let mut command_finished = false;
    let mut command_started = false;
    for shell in signals.shell {
        let finished = shell.active && shell.at_prompt && st.shell.active && !st.shell.at_prompt;
        command_finished |= finished;
        // Only a real completion mark carries this command's exit status.
        // An initial prompt, a failed launch or a lost process proves no exit.
        if finished && !shell.prompt_ready && shell.last_exit_code == Some(0) && st.agent.is_some()
        {
            retire_recovery_target(st, None);
        }
        if shell.active && !shell.at_prompt && st.shell.at_prompt {
            command_started = true;
            st.ended_agent = None;
            st.command_input.used = st.command_input.queued;
            st.command_input.submitted = false;
            st.command_input.queued = false;
        } else if shell.active && shell.at_prompt {
            st.command_input = CommandInput::default();
        }
        #[cfg(windows)]
        if shell_mark_capture_changed(&st.shell, &shell) {
            apply_agent(
                st,
                agent_from_shell_mark(&shell, crate::core::config::agent_commands_cached()),
            );
        }
        st.shell = shell.clone();
        notify(
            st,
            DaemonMsg::Prompt {
                active: shell.active,
                at_prompt: shell.at_prompt,
                last_exit: shell.last_exit_code,
            },
        );
    }
    let result = apply_agent_signals(st, signals.agent_events, signals.notification);
    let command_finished = command_finished && st.shell.at_prompt;
    if command_finished {
        let had_session = st.agent_session.is_some();
        end_agent(st);
        if had_session {
            notify(st, DaemonMsg::AgentStatus(None));
        }
    }
    let rejected = result
        .rejected
        .into_iter()
        .map(|i| signals.agent_markers[i])
        .collect();
    (
        command_finished || result.session_ended,
        command_started,
        rejected,
    )
}

fn retire_recovery_target(st: &PaneState, event_id: Option<&str>) {
    let Some(agent) = st.agent else { return };
    let session = st.agent_session.as_ref();
    let id = event_id
        .or_else(|| session?.session_id.as_deref())
        .or_else(|| {
            let argv = session
                .and_then(|s| s.launch_argv.as_deref())
                .or(st.agent_argv.as_deref())?;
            agent.resumed_session_id(argv)
        });
    if let Some(id) = id
        && let Some(store) = crate::core::machine::observed_store()
    {
        store.retire_recovery_target(st.id, agent, id);
    }
}

fn end_agent(st: &mut PaneState) {
    st.core_report = None;
    st.requests.ended("exited");
    apply_agent_input_suspended(st, false);
    if let Some(agent) = st.agent {
        let argv = st.agent_argv.take().or_else(|| {
            st.agent_session
                .as_ref()
                .and_then(|session| session.launch_argv.clone())
        });
        st.ended_agent = Some((agent, argv));
    }
    st.agent_session = None;
    st.agent_reply = None;
    st.agent_argv = None;
    st.agent = None;
    // Even if process detection stayed at None, a client may have seeded a
    // queued resume. A completed shell command invalidates that seed too.
    notify(st, DaemonMsg::Agent(None));
}

#[cfg_attr(not(windows), allow(dead_code))]
fn shell_mark_capture_changed(prev: &ShellState, next: &ShellState) -> bool {
    prev.command != next.command
}

#[cfg_attr(not(windows), allow(dead_code))]
fn agent_from_shell_mark(
    shell: &ShellState,
    custom: &std::collections::HashMap<String, String>,
) -> Option<(crate::core::cli_agent::CLIAgent, Vec<String>)> {
    let cmd = shell.command.as_deref()?;
    let agent = crate::core::cli_agent::CLIAgent::detect_from_command_with(cmd, custom)?;
    Some((agent, crate::core::cli_agent::command_argv(cmd)))
}

fn duplicate_stop(st: &PaneState, event: &crate::core::cli_agent::AgentEvent) -> bool {
    use crate::core::cli_agent::{AgentEventKind, AgentStatus};
    event.kind == AgentEventKind::Stop
        && event.agent.is_none_or(|agent| st.agent == Some(agent))
        && st
            .agent_session
            .as_ref()
            .is_some_and(|s| s.status == AgentStatus::Done)
}

fn apply_agent_signals(
    st: &mut PaneState,
    events: Vec<crate::core::cli_agent::AgentEvent>,
    notification: Option<String>,
) -> AgentSignalResult {
    apply_agent_events(st, events, notification, AgentEventOrigin::Terminal)
}

pub(super) enum AgentEventOrigin<'a> {
    Terminal,
    Process,
    SharedCodex(&'a CodexCandidate),
}

#[derive(Default)]
struct AgentSignalResult {
    rejected: Vec<usize>,
    session_ended: bool,
}

fn accepts_agent_event(
    st: &PaneState,
    event: &crate::core::cli_agent::AgentEvent,
    origin: &AgentEventOrigin<'_>,
) -> bool {
    use crate::core::cli_agent::{AgentEventKind, AgentStatus, CLIAgent};

    if !st.requests.accepts(event) {
        return false;
    }
    let same_agent = event.agent.is_none() || event.agent == st.agent;
    let active = st
        .agent_session
        .as_ref()
        .and_then(|s| s.session_id.as_deref());
    let incoming = event.session_id.as_deref();
    let different = active.zip(incoming).is_some_and(|(a, b)| a != b);
    if matches!(origin, AgentEventOrigin::Terminal)
        && active.is_some()
        && event.agent == Some(CLIAgent::Codex)
        && (!same_agent || incoming.is_none())
    {
        // A fallback with no conversation ID cannot stop or redirect a
        // known session. It cannot evict a different agent either.
        return false;
    }
    if event.kind == AgentEventKind::SessionEnd {
        return st.agent.is_some() && same_agent && !different;
    }
    if event.kind != AgentEventKind::SessionStart {
        // Delayed hooks cannot reclaim a replaced or ended conversation.
        return !different
            && (st.agent.is_none() || same_agent)
            && !st
                .ended_agent
                .as_ref()
                .is_some_and(|(agent, _)| event.agent.is_none_or(|reported| reported == *agent));
    }
    if st.agent.is_some() && !same_agent {
        return incoming.is_some();
    }
    if st.agent == Some(CLIAgent::Antigravity)
        && different
        && st
            .agent_session
            .as_ref()
            .is_some_and(|s| matches!(s.status, AgentStatus::Working | AgentStatus::Waiting))
    {
        // A subagent or swarm worker starts with its own conversationId while
        // the main turn is active; letting it claim the pane would clobber
        // session_id, reset status to Idle, and drop subsequent main events.
        return false;
    }
    if st.agent != Some(CLIAgent::Codex) || active.is_none() || incoming == active {
        return true;
    }
    if incoming.is_none() {
        return false;
    }
    if matches!(origin, AgentEventOrigin::Process) {
        return true;
    }
    // An inherited terminal or shared server cannot identify which client
    // resumed history. Only allow /new after the current turn has ended.
    let Some(session) = &st.agent_session else {
        return false;
    };
    if event.source.as_deref() != Some("clear")
        || matches!(session.status, AgentStatus::Working | AgentStatus::Waiting)
    {
        return false;
    }
    // Socket routing already matched the directory and rechecked the snapshot.
    matches!(origin, AgentEventOrigin::SharedCodex(_))
        || session
            .cwd
            .as_deref()
            .or(st.cwd.as_deref())
            .is_none_or(|cwd| event.cwd.as_deref().is_some_and(|next| same_dir(cwd, next)))
}

fn apply_agent_events(
    st: &mut PaneState,
    events: Vec<crate::core::cli_agent::AgentEvent>,
    notification: Option<String>,
    origin: AgentEventOrigin<'_>,
) -> AgentSignalResult {
    use crate::core::cli_agent::{AgentEventKind, AgentSessionState, AgentStatus};

    let mut result = AgentSignalResult::default();
    if events.is_empty() && notification.is_none() {
        return result;
    }
    let before = st.agent_session.clone();
    let mut activity = None;

    for (index, event) in events.iter().enumerate() {
        if !accepts_agent_event(st, event, &origin) {
            result.rejected.push(index);
            continue;
        }
        if event.kind == AgentEventKind::SessionEnd {
            retire_recovery_target(st, event.session_id.as_deref());
            end_agent(st);
            result.session_ended = true;
            continue;
        }
        st.requests.event(event);
        st.ended_agent = None;

        if let Some(agent) = event.agent
            && st.agent != Some(agent)
        {
            if st.agent.is_some() {
                st.core_report = None;
            }
            // Hook identity is stronger than a stale pane value. Reset the
            // old session before applying this event so the two agents cannot
            // share an id/status/launch argv.
            st.agent_session = None;
            st.agent_reply = None;
            st.agent_argv = None;
            st.agent = Some(agent);
            notify(st, DaemonMsg::Agent(Some(agent)));
        }
        let duplicate_stop = duplicate_stop(st, event);
        let session = st
            .agent_session
            .get_or_insert_with(AgentSessionState::default);
        let kind = match event.kind {
            AgentEventKind::PromptSubmit => Some(AgentActivityKind::PromptSubmitted),
            AgentEventKind::PermissionRequest | AgentEventKind::QuestionAsked => {
                Some(AgentActivityKind::InputNeeded)
            }
            AgentEventKind::Notification if session.status == AgentStatus::Working => {
                Some(AgentActivityKind::InputNeeded)
            }
            AgentEventKind::Stop => Some(AgentActivityKind::TurnFinished),
            _ => None,
        };
        activity = kind.or(activity);
        session.apply_event(event);
        if event.kind == AgentEventKind::ToolComplete {
            note_terminal_activity(st);
        }
        // A new prompt/session retires the previous answer. The next completed
        // turn replaces it, even when that turn reports no text.
        match event.kind {
            AgentEventKind::Stop => {
                // Socket/OSC reports and some hook adapters can repeat the
                // same completion. Count its edge once, but allow a later
                // full-text report to fill an answer the first lacked.
                if !duplicate_stop {
                    st.agent_reply = event.reply.clone();
                    st.agent_turns += 1;
                } else if st.agent_reply.is_none() {
                    st.agent_reply = event.reply.clone();
                }
            }
            AgentEventKind::PromptSubmit | AgentEventKind::SessionStart => st.agent_reply = None,
            _ => {}
        }
    }

    if let Some(body) = notification
        && st.agent.is_some()
        && !st.agent_session.as_ref().is_some_and(|s| s.rich)
    {
        let sess = st
            .agent_session
            .get_or_insert_with(AgentSessionState::default);
        sess.status = AgentStatus::Waiting;
        sess.message = Some(body);
    }

    if let Some(activity) = activity.and_then(AgentActivity::now) {
        st.last_agent_activity = Some(activity);
    }

    if let (Some(sess), Some(argv)) = (&mut st.agent_session, &st.agent_argv)
        && (sess.launch_argv.is_none()
            || (sess.session_id.is_some() && sess.launch_argv.as_ref().is_some_and(Vec::is_empty)))
    {
        sess.launch_argv = Some(argv.clone());
    }

    if st.agent_session != before {
        publish_agent_status(st);
    }
    result.session_ended &= st.agent.is_none();
    result
}

fn apply_probed_cwd(st: &mut PaneState, probed: Option<PathBuf>) {
    let Some(probed) = probed else {
        return;
    };
    if st.remote.is_some() {
        return;
    }
    if st.cwd.as_deref().is_some_and(|cur| same_dir(cur, &probed)) {
        return;
    }
    notify(st, DaemonMsg::Cwd(probed.clone()));
    st.cwd = Some(probed);
}

/// A running Codex pane as seen by a hook from its shared app-server.
#[derive(Debug, Clone, PartialEq)]
pub struct CodexCandidate {
    pub pane: u64,
    pub runs_codex: bool,
    pub cwd: Option<PathBuf>,
    pub session: Option<String>,
}

impl CodexCandidate {
    fn from_state(st: &PaneState) -> Self {
        use super::procinfo::{CodexLaunch, codex_launch};
        let launch = codex_launch(st.agent_argv.as_deref().unwrap_or_default());
        let directory = match launch {
            CodexLaunch::Client {
                directory: Some(dir),
            } => {
                let path = Path::new(dir);
                if path.is_absolute() {
                    Some(path.to_owned())
                } else {
                    st.cwd.as_ref().map(|cwd| cwd.join(path))
                }
            }
            _ => st.cwd.clone(),
        };
        Self {
            pane: st.id,
            runs_codex: st.alive
                && st.remote.is_none()
                && !matches!(launch, CodexLaunch::SharedServer)
                && st.agent == Some(crate::core::cli_agent::CLIAgent::Codex),
            cwd: st
                .agent_session
                .as_ref()
                .and_then(|s| s.cwd.clone())
                .or(directory),
            session: st.agent_session.as_ref().and_then(|s| s.session_id.clone()),
        }
    }
}

/// Codex's shared app-server inherits its first client's HITTY_PANE, so that
/// value cannot break ties. Match a unique session or new-session candidate.
/// Only `/new` can replace a binding, and only in its own directory.
pub fn codex_report_target(
    panes: &[CodexCandidate],
    event: &crate::core::cli_agent::AgentEvent,
) -> Option<u64> {
    let codex = || panes.iter().filter(|p| p.runs_codex);
    let session = event.session_id.as_deref()?;
    let mut owners = codex().filter(|p| p.session.as_deref() == Some(session));
    if let Some(owner) = owners.next() {
        return owners.next().is_none().then_some(owner.pane);
    }
    if event.kind != crate::core::cli_agent::AgentEventKind::SessionStart {
        // Later hooks for an unresolved session cannot establish its owner.
        return None;
    }
    let cwd = event.cwd.as_deref()?;
    let cleared = event.source.as_deref() == Some("clear");
    // A lone unbound pane elsewhere is not evidence of a -C launch.
    let mut eligible = codex()
        .filter(|p| p.session.is_some() == cleared)
        .filter(|p| p.cwd.as_deref().is_some_and(|c| same_dir(c, cwd)));
    let owner = eligible.next()?;
    eligible.next().is_none().then_some(owner.pane)
}

fn redundant_agy_event(st: &PaneState, event: &crate::core::cli_agent::AgentEvent) -> bool {
    use crate::core::cli_agent::{AgentEventKind, AgentStatus, CLIAgent};
    event.agent == Some(CLIAgent::Antigravity)
        && st.agent == event.agent
        && event.session_id.is_some()
        && st.agent_session.as_ref().is_some_and(|s| {
            s.rich
                && s.session_id == event.session_id
                && matches!(
                    (s.status, event.kind),
                    (
                        AgentStatus::Working,
                        AgentEventKind::PromptSubmit | AgentEventKind::ToolComplete
                    ) | (AgentStatus::Done, AgentEventKind::Stop)
                )
        })
}

fn apply_socket_agent_event(
    st: &mut PaneState,
    body: &str,
    gate: &OutputGate,
    origin: AgentEventOrigin<'_>,
) -> Result<(), String> {
    // Selection took place outside this lock. A different hook may already
    // have claimed or switched the pane. Acknowledge without replaying it.
    if let AgentEventOrigin::SharedCodex(expected) = origin
        && *expected != CodexCandidate::from_state(st)
    {
        return Ok(());
    }
    if !st.alive {
        return Err(format!("pane {} is not running", st.id));
    }
    let event = crate::core::cli_agent::parse_agent_event_body(body.as_bytes())
        .ok_or_else(|| "not an agent event".to_string())?;
    // A SwarmWait wake starts another invocation 0 within the same user turn.
    // Acknowledge repeats before recording another prompt in the outline.
    if redundant_agy_event(st, &event) {
        return Ok(());
    }
    if !apply_agent_events(st, vec![event], None, origin)
        .rejected
        .is_empty()
    {
        return Ok(());
    }
    // The GUI's conversation outline scans these markers. Record and deliver
    // the complete sequence under the same lock as PTY output, never by
    // writing into the agent's console from another process. The reply stays
    // out of it: it is not part of the outline, and a marker past the OSC
    // tokenizer's limit is dropped whole, taking the turn boundary with it.
    let marker =
        crate::core::agent_hooks::hook_sequence(&crate::core::agent_hooks::without_reply(body));
    st.ring.append(&marker);
    fan_out_output(st, &marker, Vec::new(), gate);
    Ok(())
}

fn same_dir(a: &Path, b: &Path) -> bool {
    a == b
        || match (a.canonicalize(), b.canonicalize()) {
            (Ok(a), Ok(b)) => a == b,
            _ => false,
        }
}

fn apply_remote_context(st: &mut PaneState, remote: Option<RemoteContext>) {
    if st.remote == remote {
        return;
    }
    if st.remote.is_none() {
        st.pre_ssh_cwd = st.cwd.take();
    } else {
        st.cwd = None;
    }
    // Clients invalidate cwd on each context change. Restore it afterwards
    // even when an agent keeps the shell from printing another prompt.
    notify(st, DaemonMsg::RemoteContext(remote.clone()));
    st.remote = remote;
    if st.remote.is_none() {
        st.cwd = st.pre_ssh_cwd.take();
        if let Some(cwd) = &st.cwd {
            notify(st, DaemonMsg::Cwd(cwd.clone()));
        }
    }
}

fn apply_foreground_app(
    st: &mut PaneState,
    app: Option<crate::core::foreground_app::ForegroundApp>,
) {
    if st.foreground_app != app {
        st.foreground_app = app;
        crate::core::machine::observe_pane(st.id, |record| record.foreground_app = app);
        notify(st, DaemonMsg::ForegroundApp(app));
    }
}

fn apply_agent_input_suspended(st: &mut PaneState, suspended: bool) {
    if st.agent_input_suspended != suspended {
        st.agent_input_suspended = suspended;
        notify(st, DaemonMsg::AgentInputSuspended(suspended));
    }
}

fn apply_agent(
    st: &mut PaneState,
    detected: Option<(crate::core::cli_agent::CLIAgent, Vec<String>)>,
) {
    let detected = detected.filter(|(agent, argv)| {
        *agent != crate::core::cli_agent::CLIAgent::Codex
            || !super::procinfo::codex_shared_server(argv)
    });
    if let (Some((ended, previous)), Some((agent, argv))) = (&st.ended_agent, &detected)
        && ended == agent
        && (argv.is_empty() || previous.as_ref().is_none_or(|previous| previous == argv))
    {
        return;
    }
    st.ended_agent = None;
    let (agent, argv) = match detected {
        Some((agent, argv)) => (Some(agent), Some(argv)),
        None => (None, None),
    };
    if st.agent == agent {
        stamp_launch_argv(st, argv);
        return;
    }
    // Identity changed — including A → B, not just A → none. A leftover
    // Claude session must not sit under a process-detected Cursor icon.
    let had_status = st.agent_session.is_some() || current_report(st).is_some();
    if st.agent.is_some() {
        st.core_report = None;
    }
    if had_status {
        st.requests.session(None);
        st.agent_session = None;
        notify(st, DaemonMsg::AgentStatus(None));
    }
    st.agent_reply = None;
    st.agent_argv = None;
    notify(st, DaemonMsg::Agent(agent));
    st.agent = agent;
    stamp_launch_argv(st, argv);
    if st.agent_session.is_none() && current_report(st).is_some() {
        publish_agent_status(st);
    }
}

fn dismiss_pending_restore_on_submit(pane: u64, bytes: &[u8]) {
    // A shell without integration may never report a command-start mark.
    // Submitting input is still an explicit choice to use its waiting shell.
    if bytes.contains(&b'\r') || bytes.contains(&b'\n') {
        crate::core::machine::observe_pane(pane, |record| {
            if record.agent.as_ref().is_some_and(|a| a.restore_pending) {
                record.agent = None;
            }
        });
    }
}

fn write_ready_ssh_resume(st: &mut PaneState, writer: &Mutex<Box<dyn Write + Send>>) {
    // Login scripts can report complete command cycles before the first
    // interactive prompt. Keep the queued identity through those reports.
    if let Some(resume) = st.pending_ssh_resume.clone()
        && (st.agent != Some(resume.agent)
            || st
                .agent_session
                .as_ref()
                .and_then(|s| s.session_id.as_deref())
                != Some(resume.session_id.as_str()))
    {
        let _ = remember_agent_resume(st, &resume);
    }
    if !st.alive
        || st.ssh_phase != Some(crate::daemon::protocol::SshPhase::Connected)
        || !st.shell.active
        || !st.shell.at_prompt
        || !st.shell.prompt_ready
    {
        return;
    }
    let Some(resume) = st.pending_ssh_resume.take() else {
        return;
    };
    let command = format!("{}\r", resume.command);
    note_agent_input(st, command.as_bytes());
    if let Ok(mut writer) = writer.lock() {
        let _ = writer.write_all(command.as_bytes());
        let _ = writer.flush();
    }
}

fn remember_agent_resume(
    st: &mut PaneState,
    resume: &crate::daemon::protocol::AgentResume,
) -> io::Result<()> {
    use crate::core::cli_agent::{AgentSessionState, command_argv};

    if command_argv(&resume.command) != resume.launch_argv
        || !resume
            .agent
            .resumes_session(&resume.session_id, &resume.launch_argv)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "resume target does not match its command",
        ));
    }
    st.ended_agent = None;
    st.requests.session(Some(&resume.session_id));
    st.agent = Some(resume.agent);
    st.agent_argv = Some(resume.launch_argv.clone());
    st.agent_session = Some(AgentSessionState {
        session_id: Some(resume.session_id.clone()),
        launch_argv: Some(resume.launch_argv.clone()),
        ..Default::default()
    });
    let facts = observed_facts(st).agent;
    crate::core::machine::observe_pane(st.id, |pane| pane.agent = facts);
    notify(st, DaemonMsg::Agent(st.agent));
    publish_agent_status(st);
    Ok(())
}

fn stamp_launch_argv(st: &mut PaneState, argv: Option<Vec<String>>) {
    let Some(argv) = argv else { return };
    if argv.is_empty() {
        return;
    }
    if st.agent_argv.as_ref() == Some(&argv) {
        return;
    }
    let before = st.agent_session.clone();
    let resumed_id = st
        .agent
        .and_then(|agent| agent.resumed_session_id(&argv))
        .map(str::to_string);
    if st.agent_session.is_none() {
        let unstarted = !st.command_input.used
            && st
                .agent
                .is_some_and(|agent| agent.unstarted_command(&argv).is_some());
        if resumed_id.is_some() || unstarted {
            st.agent_session = Some(crate::core::cli_agent::AgentSessionState {
                unstarted,
                ..Default::default()
            });
        }
    }
    st.agent_argv = Some(argv.clone());
    if let Some(sess) = &mut st.agent_session {
        if !sess.rich {
            sess.session_id = resumed_id;
        }
        sess.launch_argv = Some(argv);
    }
    if st.agent_session != before {
        st.requests.session(
            st.agent_session
                .as_ref()
                .and_then(|s| s.session_id.as_deref()),
        );
        publish_agent_status(st);
    }
}

fn note_terminal_activity(st: &mut PaneState) -> Option<u64> {
    note_terminal_activity_at(st, activity_now_ms()?)
}

fn note_terminal_activity_at(st: &mut PaneState, now: u64) -> Option<u64> {
    if !st.alive || st.last_terminal_activity_ms.is_some_and(|last| now <= last) {
        return None;
    }
    st.last_terminal_activity_ms = Some(now);
    Some(now)
}

fn publish_terminal_activity(pane: u64, activity: Option<u64>) {
    crate::core::machine::observe_pane(pane, |record| {
        record.note_activity(None, activity);
    });
}

impl PaneState {
    fn probe_eligible_agent(&self) -> Option<crate::core::cli_agent::CLIAgent> {
        let agent = self.agent?;
        if !self.alive
            || self.remote.is_some()
            || (self.shell.active && self.shell.at_prompt)
            || self
                .agent_argv
                .as_deref()
                .is_some_and(|args| agent.opts_out_of_sessions(args))
        {
            return None;
        }
        crate::daemon::agent_session::identifier(agent).map(|_| agent)
    }
}

fn note_agent_input(st: &mut PaneState, bytes: &[u8]) {
    if bytes.is_empty() || only_terminal_replies(bytes) {
        return;
    }
    if st.shell.active && st.shell.at_prompt {
        st.command_input.queued |= st.command_input.submitted;
        if let Some(submit) = bytes.iter().position(|b| matches!(b, b'\r' | b'\n')) {
            st.command_input.submitted = true;
            st.command_input.queued |= !bytes[submit + 1..].is_empty();
        }
    } else {
        st.command_input.used = true;
    }
    if let Some(session) = &mut st.agent_session
        && session.unstarted
    {
        session.unstarted = false;
        let facts = observed_facts(st).agent;
        crate::core::machine::observe_pane(st.id, |record| record.agent = facts);
        publish_agent_status(st);
    }
}

/// Startup capability/color answers and focus reports do not start a chat.
/// Unknown input is conservative: it may have selected history or sent text.
pub(crate) fn only_terminal_replies(mut bytes: &[u8]) -> bool {
    while !bytes.is_empty() {
        if let Some(csi) = bytes.strip_prefix(b"\x1b[") {
            let Some(end) = csi.iter().position(|b| (0x40..=0x7e).contains(b)) else {
                return false;
            };
            let params = &csi[..end];
            let reply = match csi[end] {
                b'c' | b'R' | b't' => params
                    .iter()
                    .all(|b| b.is_ascii_digit() || b";?>".contains(b)),
                b'u' => params.starts_with(b"?"),
                b'I' | b'O' => params.is_empty(),
                b'y' => {
                    params.ends_with(b"$")
                        && params[..params.len() - 1]
                            .iter()
                            .all(|b| b.is_ascii_digit() || b";?".contains(b))
                }
                _ => false,
            };
            if !reply {
                return false;
            }
            bytes = &csi[end + 1..];
        } else if let Some(osc) = bytes.strip_prefix(b"\x1b]") {
            let Some(end) = osc.iter().position(|b| *b == 7 || *b == 0x1b) else {
                return false;
            };
            if ![b"4;".as_slice(), b"10;", b"11;", b"12;"]
                .iter()
                .any(|prefix| osc.starts_with(prefix))
                || !osc[..end].windows(4).any(|w| w == b"rgb:")
            {
                return false;
            }
            bytes = match &osc[end..] {
                [7, rest @ ..] | [0x1b, b'\\', rest @ ..] => rest,
                _ => return false,
            };
        } else if let Some(graphics) = bytes.strip_prefix(b"\x1b_G") {
            let Some(end) = graphics.windows(2).position(|w| w == b"\x1b\\") else {
                return false;
            };
            let Some(separator) = graphics[..end].iter().position(|b| *b == b';') else {
                return false;
            };
            let id = &graphics[..separator];
            let status = &graphics[separator + 1..end];
            if id.len() < 3
                || !matches!(&id[..2], b"i=" | b"I=")
                || !id[2..].iter().all(u8::is_ascii_digit)
                || !matches!(status, b"OK" | b"ENOTSUPPORTED")
            {
                return false;
            }
            bytes = &graphics[end + 2..];
        } else {
            return false;
        }
    }
    true
}

/// Whether something other than the shell itself is running in the pane.
///
/// `reports_command_start` says whether this pane's shell reports OSC 133 C.
/// Unix ignores it: the pty's foreground process group is an exact answer and
/// is always available. Windows has no such thing under ConPTY, and falls back
/// to the process tree — but only for a shell that cannot say for itself, which
/// in practice means cmd. A shell that does report C already knows when it is
/// busy, and asking the tree on its behalf would misread the short-lived
/// helpers a prompt spawns (Cmder runs `git` for its own prompt) as a command.
fn foreground_command_running(
    master: &Mutex<Option<Box<dyn MasterPty + Send>>>,
    shell_pid: Option<u32>,
    reports_command_start: bool,
) -> bool {
    #[cfg(windows)]
    if !reports_command_start {
        return shell_pid.is_some_and(shell_has_child_process);
    }
    let _ = reports_command_start;
    is_foreground_command(pty_foreground_pgid(master), shell_pid)
}

/// The Windows stand-in for "the foreground process group is not the shell".
///
/// Only consulted when a prompt mark arrives — once or twice per prompt cycle,
/// never on the per-chunk output path — so the full-system snapshot it costs
/// is paid at human rather than terminal rates.
#[cfg(windows)]
fn shell_has_child_process(shell_pid: u32) -> bool {
    !crate::daemon::winproc::descendants(&crate::daemon::winproc::snapshot(), shell_pid).is_empty()
}

#[cfg(unix)]
fn pty_foreground_pgid(master: &Mutex<Option<Box<dyn MasterPty + Send>>>) -> Option<i32> {
    master
        .lock()
        .ok()
        .and_then(|m| m.as_ref().and_then(|m| m.process_group_leader()))
}

#[cfg(not(unix))]
fn pty_foreground_pgid(_master: &Mutex<Option<Box<dyn MasterPty + Send>>>) -> Option<i32> {
    None
}

fn is_foreground_command(fg_pgid: Option<i32>, shell_pid: Option<u32>) -> bool {
    match (fg_pgid, shell_pid) {
        (Some(pg), Some(shell)) if pg > 0 => pg as u32 != shell,
        _ => false,
    }
}

#[cfg(target_os = "macos")]
fn foreground_cwd(
    master: &Mutex<Option<Box<dyn MasterPty + Send>>>,
    shell_pid: Option<u32>,
) -> Option<PathBuf> {
    use std::ffi::CStr;

    let read_cwd = |pid: i32| -> Option<PathBuf> {
        if pid <= 0 {
            return None;
        }
        let mut vinfo: libc::proc_vnodepathinfo = unsafe { std::mem::zeroed() };
        let size = std::mem::size_of::<libc::proc_vnodepathinfo>() as libc::c_int;
        let ret = unsafe {
            libc::proc_pidinfo(
                pid,
                libc::PROC_PIDVNODEPATHINFO,
                0,
                &mut vinfo as *mut _ as *mut libc::c_void,
                size,
            )
        };
        if ret != size {
            return None;
        }
        let s = unsafe { CStr::from_ptr(vinfo.pvi_cdir.vip_path.as_ptr() as *const libc::c_char) }
            .to_str()
            .ok()?;
        if s.is_empty() {
            None
        } else {
            Some(PathBuf::from(s))
        }
    };

    pty_foreground_pgid(master)
        .and_then(read_cwd)
        .or_else(|| read_cwd(shell_pid.map(|p| p as i32).unwrap_or(0)))
}

#[cfg(target_os = "linux")]
fn foreground_cwd(
    master: &Mutex<Option<Box<dyn MasterPty + Send>>>,
    shell_pid: Option<u32>,
) -> Option<PathBuf> {
    let read_cwd = |pid: i32| -> Option<PathBuf> {
        if pid <= 0 {
            return None;
        }
        let cwd = std::fs::read_link(format!("/proc/{pid}/cwd")).ok()?;
        cwd.is_dir().then_some(cwd)
    };
    pty_foreground_pgid(master)
        .and_then(read_cwd)
        .or_else(|| read_cwd(shell_pid.map(|p| p as i32).unwrap_or(0)))
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn foreground_cwd(
    _master: &Mutex<Option<Box<dyn MasterPty + Send>>>,
    _shell_pid: Option<u32>,
) -> Option<PathBuf> {
    None
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn foreground_remote_context(
    master: &Mutex<Option<Box<dyn MasterPty + Send>>>,
    _shell_pid: Option<u32>,
) -> Option<RemoteContext> {
    let pid = master
        .lock()
        .ok()
        .and_then(|m| m.as_ref().and_then(|m| m.process_group_leader()))?;
    let argv = crate::daemon::remote::foreground_argv(pid)?;
    crate::daemon::remote::parse_ssh_invocation(&argv).map(|inv| inv.context)
}

#[cfg(windows)]
fn foreground_remote_context(
    _master: &Mutex<Option<Box<dyn MasterPty + Send>>>,
    shell_pid: Option<u32>,
) -> Option<RemoteContext> {
    crate::daemon::winproc::foreground_ssh(&crate::daemon::winproc::snapshot(), shell_pid?)
}

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
fn foreground_remote_context(
    _master: &Mutex<Option<Box<dyn MasterPty + Send>>>,
    _shell_pid: Option<u32>,
) -> Option<RemoteContext> {
    None
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn agent_for_pid(pid: i32) -> Option<(crate::core::cli_agent::CLIAgent, Vec<String>)> {
    let argv = crate::daemon::remote::foreground_argv(pid)?;
    let agent = crate::core::cli_agent::CLIAgent::detect_from_argv_with(
        &argv,
        crate::core::config::agent_commands_cached(),
    )?;
    Some((agent, argv))
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn foreground_agent(
    master: &Mutex<Option<Box<dyn MasterPty + Send>>>,
    _shell_pid: Option<u32>,
    _process_agent_seen: &Mutex<Option<crate::core::cli_agent::CLIAgent>>,
    _state: &Mutex<PaneState>,
) -> Option<Option<(crate::core::cli_agent::CLIAgent, Vec<String>)>> {
    let pid = pty_foreground_pgid(master);
    Some(pid.and_then(agent_for_pid))
}

#[cfg(windows)]
fn foreground_agent(
    _master: &Mutex<Option<Box<dyn MasterPty + Send>>>,
    shell_pid: Option<u32>,
    process_agent_seen: &Mutex<Option<crate::core::cli_agent::CLIAgent>>,
    state: &Mutex<PaneState>,
) -> Option<Option<(crate::core::cli_agent::CLIAgent, Vec<String>)>> {
    let detected = shell_pid.and_then(|pid| {
        crate::daemon::winproc::foreground_agent(pid, crate::core::config::agent_commands_cached())
    });
    let active_agent = state.lock().ok()?.agent;
    let mut seen = process_agent_seen.lock().ok()?;
    windows_agent_probe_signal(&mut seen, detected, active_agent)
}

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
fn foreground_agent(
    _master: &Mutex<Option<Box<dyn MasterPty + Send>>>,
    _shell_pid: Option<u32>,
    _process_agent_seen: &Mutex<Option<crate::core::cli_agent::CLIAgent>>,
    _state: &Mutex<PaneState>,
) -> Option<Option<(crate::core::cli_agent::CLIAgent, Vec<String>)>> {
    None
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn foreground_app(
    master: &Mutex<Option<Box<dyn MasterPty + Send>>>,
    _shell_pid: Option<u32>,
) -> Option<Option<crate::core::foreground_app::ForegroundApp>> {
    let pid = master
        .lock()
        .ok()?
        .as_ref()
        .and_then(|m| m.process_group_leader())?;
    Some(
        crate::daemon::procinfo::proc_name(pid)
            .as_deref()
            .and_then(crate::core::foreground_app::ForegroundApp::from_process_name),
    )
}

#[cfg(windows)]
fn foreground_app(
    _master: &Mutex<Option<Box<dyn MasterPty + Send>>>,
    shell_pid: Option<u32>,
) -> Option<Option<crate::core::foreground_app::ForegroundApp>> {
    let procs = crate::daemon::winproc::snapshot();
    Some(crate::daemon::winproc::foreground_app(&procs, shell_pid?))
}

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
fn foreground_app(
    _master: &Mutex<Option<Box<dyn MasterPty + Send>>>,
    _shell_pid: Option<u32>,
) -> Option<Option<crate::core::foreground_app::ForegroundApp>> {
    None
}

#[cfg(windows)]
fn windows_agent_probe_signal(
    process_agent: &mut Option<crate::core::cli_agent::CLIAgent>,
    detected: Option<(crate::core::cli_agent::CLIAgent, Vec<String>)>,
    active_agent: Option<crate::core::cli_agent::CLIAgent>,
) -> Option<Option<(crate::core::cli_agent::CLIAgent, Vec<String>)>> {
    match detected {
        Some(found) => {
            *process_agent = Some(found.0);
            Some(Some(found))
        }
        None => {
            let departed = process_agent.take()?;
            (active_agent == Some(departed)).then_some(None)
        }
    }
}

#[derive(Default, Clone, PartialEq, Eq)]
struct ShellState {
    active: bool,
    at_prompt: bool,
    /// An actual prompt mark (A/B), rather than command completion (D).
    prompt_ready: bool,
    last_exit_code: Option<i32>,
    command: Option<String>,
}

#[derive(Default)]
struct SniffSignals {
    cwd: Option<PathBuf>,
    /// Clink itself reported this cwd, without the batch wrapper's OSC 133 A.
    clink_prompt_report: bool,
    /// The last title the pane set in this read, already capped. `Some("")` is
    /// a reset — an empty OSC 0/2 clears the title rather than setting a blank
    /// one, the same way the GUI's terminal treats it.
    title: Option<String>,
    shell: Vec<ShellState>,
    agent_events: Vec<crate::core::cli_agent::AgentEvent>,
    agent_markers: Vec<AgentMarker>,
    notification: Option<String>,
}

#[derive(Clone, Copy)]
struct AgentMarker {
    // None if the sequence began in a previous PTY read.
    start: Option<usize>,
    end: usize,
}

/// Keep the outline and reattachment stream consistent with accepted hooks.
/// Offsets refer to the text stream, which may span inline graphics frames.
fn suppress_markers(bytes: &mut Vec<u8>, offset: usize, rejected: &[AgentMarker]) {
    let end = offset + bytes.len();
    for marker in rejected.iter().rev() {
        let start = marker.start.unwrap_or(0).max(offset);
        let stop = marker.end.min(end);
        if start >= stop {
            continue;
        }
        bytes.drain(start - offset..stop - offset);
        if marker.start.is_none() && offset == 0 {
            // Cancel an unfinished OSC, even if all its JSON already went out.
            bytes.splice(..0, *b"\x18\x1b\\");
        }
    }
}

struct OscSniffer {
    tok: OscTokenizer,
    shell: ShellState,
    reports_command_start: bool,
    clink_prompt_seen: bool,
    // Unlike CommandInput, this survives a busy transition. Update it in OSC
    // order: one read can contain a prompt followed by the next queued command.
    cmd_command_pending: bool,
    osc133_prompt_start: bool,
}

impl OscSniffer {
    fn new() -> Self {
        Self {
            tok: OscTokenizer::new(&[b"0", b"2", b"7", b"133", b"9", b"777"]),
            shell: ShellState::default(),
            reports_command_start: false,
            clink_prompt_seen: false,
            cmd_command_pending: false,
            osc133_prompt_start: false,
        }
    }

    fn feed(&mut self, bytes: &[u8]) -> SniffSignals {
        let mut signals = SniffSignals::default();
        let shell = &mut self.shell;
        let reports_command_start = &mut self.reports_command_start;
        let clink_prompt_seen = &mut self.clink_prompt_seen;
        let cmd_command_pending = &mut self.cmd_command_pending;
        let osc133_prompt_start = &mut self.osc133_prompt_start;
        self.tok.feed_at(bytes, |end, payload| {
            if let Some(path) = parse_osc7(payload) {
                signals.cwd = Some(path);
            } else if let Some((path, hitty_cmd_prompt)) = parse_osc9_cwd_report(payload) {
                signals.cwd = Some(path);
                if hitty_cmd_prompt {
                    if !*osc133_prompt_start {
                        *clink_prompt_seen = true;
                        *cmd_command_pending = false;
                        signals.clink_prompt_report = true;
                    }
                    // Clink consumes OSC 133 embedded in its prompt renderer,
                    // so hitty's cmd hook marks its OSC 9;9 report explicitly.
                    // A generic OSC 9;9 only updates cwd: applications such as
                    // file managers emit it while using alt-screen and mouse
                    // modes, and must never be mistaken for a shell prompt.
                    shell.active = true;
                    shell.at_prompt = true;
                    // A prompt means whatever the C mark named has finished.
                    // cmd reports no D to say so, so this report is what ends
                    // the cycle — and what lets the agent a Cmder pane was
                    // running stop being the pane's agent when it exits.
                    shell.command = None;
                    match signals.shell.last_mut() {
                        Some(last) if last.at_prompt => *last = shell.clone(),
                        _ => signals.shell.push(shell.clone()),
                    }
                }
            } else if let Some(title) = parse_osc_title(payload) {
                signals.title = Some(title);
            } else if let Some(rest) = payload.strip_prefix(b"133;") {
                match rest.first() {
                    Some(b'A') => *osc133_prompt_start = true,
                    Some(b'B' | b'C' | b'D') => *osc133_prompt_start = false,
                    _ => {}
                }
                if rest.first() == Some(&b'C') {
                    *reports_command_start = true;
                }
                // Clink consumes its prompt's 133 marks and reports via raw
                // OSC 9;9 instead. Any 133 lifecycle mark after that belongs
                // to a command, including a queued command on an older hook.
                if *clink_prompt_seen && matches!(rest.first(), Some(b'A' | b'B' | b'C' | b'D')) {
                    *cmd_command_pending = true;
                }
                if handle_osc133(shell, rest) {
                    match signals.shell.last_mut() {
                        Some(last) if last.at_prompt == shell.at_prompt => {
                            *last = shell.clone();
                        }
                        _ => signals.shell.push(shell.clone()),
                    }
                }
            } else if let Some(event) = crate::core::cli_agent::parse_agent_event(payload) {
                let terminator = if bytes[end - 1] == 7 { 1 } else { 2 };
                signals.agent_markers.push(AgentMarker {
                    start: end.checked_sub(2 + payload.len() + terminator),
                    end,
                });
                signals.agent_events.push(event);
            } else if let Some((title, body)) = crate::core::osc::parse_notification(payload) {
                if title.as_deref() != Some(crate::core::cli_agent::AGENT_EVENT_SENTINEL) {
                    signals.notification = Some(body);
                }
            }
        });
        signals
    }

    /// Whether this pane's shell has ever said "a command is starting".
    ///
    /// Every integrated shell but one reports OSC 133 C, and that report is
    /// what takes the pane out of its prompt for the duration of a command.
    /// cmd is the exception — it can run no code between Enter and the next
    /// prompt — so a cmd pane needs the process tree consulted instead. Asking
    /// the tree costs a full-system snapshot, so it is worth knowing which
    /// panes actually need it.
    fn reports_command_start(&self) -> bool {
        self.reports_command_start
    }
}

fn handle_osc133(shell: &mut ShellState, rest: &[u8]) -> bool {
    shell.active = true;
    match rest.first() {
        Some(b'A') | Some(b'B') => {
            shell.at_prompt = true;
            shell.prompt_ready = true;
        }
        Some(b'C') => {
            shell.at_prompt = false;
            shell.prompt_ready = false;
            shell.command = rest
                .strip_prefix(b"C;")
                .map(|c| String::from_utf8_lossy(&percent_decode(c)).into_owned())
                .filter(|s| !s.trim().is_empty());
        }
        Some(b'D') => {
            shell.at_prompt = true;
            shell.prompt_ready = false;
            shell.command = None;
            shell.last_exit_code = rest
                .strip_prefix(b"D;")
                .and_then(|c| std::str::from_utf8(c).ok())
                .and_then(|s| s.trim().parse::<i32>().ok());
        }
        _ => return false,
    }
    true
}

#[cfg(unix)]
fn path_from_bytes(bytes: &[u8]) -> PathBuf {
    use std::os::unix::ffi::OsStrExt;
    PathBuf::from(std::ffi::OsStr::from_bytes(bytes))
}

#[cfg(not(unix))]
fn path_from_bytes(bytes: &[u8]) -> PathBuf {
    let s = String::from_utf8_lossy(bytes);
    PathBuf::from(strip_uri_drive_slash(s.as_ref()))
}

#[cfg_attr(unix, allow(dead_code))]
fn strip_uri_drive_slash(path: &str) -> &str {
    let b = path.as_bytes();
    if b.len() >= 3 && b[0] == b'/' && b[1].is_ascii_alphabetic() && b[2] == b':' {
        &path[1..]
    } else {
        path
    }
}

/// ConEmu / Windows Terminal cwd report (`OSC 9;9;<windows-path>`).
///
/// cmd.exe cannot assemble an OSC 7 `file://` URI from prompt codes, so its
/// injected `PROMPT` emits this instead, with `$P` expanded to the drive path.
fn parse_osc9_cwd_report(payload: &[u8]) -> Option<(PathBuf, bool)> {
    let rest = payload.strip_prefix(b"9;9;")?;
    let marker = shell_integration::CMD_OSC9_MARKER.as_bytes();
    let (rest, hitty_cmd_prompt) = match rest.strip_prefix(marker) {
        Some(path) => (path, true),
        None => (rest, false),
    };
    let path = String::from_utf8_lossy(rest);
    let path = path.trim();
    let path = path
        .strip_prefix('"')
        .and_then(|path| path.strip_suffix('"'))
        .unwrap_or(path);
    if path.is_empty() {
        return None;
    }
    Some((PathBuf::from(path), hitty_cmd_prompt))
}

#[cfg(test)]
pub(crate) fn parse_osc9_cwd(payload: &[u8]) -> Option<PathBuf> {
    parse_osc9_cwd_report(payload).map(|(path, _)| path)
}

pub(crate) fn parse_osc7(payload: &[u8]) -> Option<PathBuf> {
    let rest = payload.strip_prefix(b"7;")?;
    let path_bytes: &[u8] = if let Some(after) = rest.strip_prefix(b"file://") {
        let idx = after.iter().position(|&c| c == b'/')?;
        &after[idx..]
    } else if rest.first() == Some(&b'/') {
        rest
    } else {
        return None;
    };
    let decoded = percent_decode(path_bytes);
    if decoded.is_empty() {
        return None;
    }
    Some(path_from_bytes(&decoded))
}

/// Longest title the tree will keep. The window that owns the pane shows about
/// forty columns of it; the rest is only ever paid for — in `machine.json`, and
/// in a `PaneFacts` delta to every attached client — so it is cut here rather
/// than at each place that renders one.
const MAX_OSC_TITLE: usize = 256;

/// The title from an OSC 0 (icon *and* window) or OSC 2 (window) payload,
/// capped. An empty payload comes back as `Some("")`: that is a reset, which
/// the caller has to tell apart from "no title in this read".
///
/// OSC 1 is deliberately not read. It sets the icon name alone, which the GUI's
/// terminal ignores — and the point of recording a title at all is to agree
/// with what the GUI shows.
pub(crate) fn parse_osc_title(payload: &[u8]) -> Option<String> {
    let rest = payload
        .strip_prefix(b"0;")
        .or_else(|| payload.strip_prefix(b"2;"))?;
    let title = String::from_utf8_lossy(rest);
    let title = title.trim();
    Some(match title.chars().count() > MAX_OSC_TITLE {
        true => title.chars().take(MAX_OSC_TITLE).collect(),
        false => title.to_string(),
    })
}

#[cfg(test)]
mod tests {

    /// A pane inherits the directory the last one *reported* — the logical
    /// path, `/tmp/x` and not the `/private/tmp/x` the kernel resolves it to.
    /// `cwd()` alone loses that: the shell falls back to `getcwd()` and one
    /// tab reads `/tmp/x` while the tab opened from it reads `/private/tmp/x`.
    /// `PWD` is what carries the name across, and what the shell checks.
    #[cfg(unix)]
    #[test]
    fn an_inherited_directory_keeps_the_name_it_was_reached_by() {
        let mut cmd = CommandBuilder::new("/bin/sh");
        // `CommandBuilder` starts from this process's environment, so `PWD`
        // already names wherever the daemon happens to be. The pane's own
        // directory has to win over it.
        let inherited = cmd.get_env("PWD").map(std::ffi::OsStr::to_owned);
        let dir = Some(std::path::PathBuf::from("/tmp"));
        apply_common_command_setup(
            &mut cmd,
            &dir,
            1,
            None,
            "sh",
            &std::collections::HashMap::new(),
        );
        assert_ne!(cmd.get_env("PWD").map(std::ffi::OsStr::to_owned), inherited);
        assert_eq!(
            cmd.get_env("PWD"),
            Some(std::ffi::OsStr::new("/tmp")),
            "the shell is told which name it arrived by"
        );
    }
    use super::*;
    use crate::core::kitty_graphics::ImageDelete;
    use std::path::Path;

    #[test]
    fn pane_prefers_its_bundled_cli_over_the_installed_version() {
        let package = tempfile::tempdir().unwrap();
        let cli = package.path().join("hitty");
        std::fs::write(&cli, "").unwrap();
        let older = package.path().join("other install");
        let mut cmd = CommandBuilder::new("shell");
        cmd.env(
            "PATH",
            std::env::join_paths([&older, package.path()]).unwrap(),
        );
        use_bundled_cli(&mut cmd, &cli);
        assert_eq!(cmd.get_env("HITTY_CLI"), Some(cli.as_os_str()));
        let paths: Vec<_> = std::env::split_paths(cmd.get_env("PATH").unwrap()).collect();
        assert_eq!(paths, [package.path(), &older]);
    }

    /// The herdr-core pane engine end to end, against a scripted fake core
    /// (cloudy-liu/hitty#23): spawn through `DaemonPane::spawn` with the
    /// engine switched, watch the terminal's identity reach `terminal.run`,
    /// typed input arrive as `DATA`, bytes come back, and `CLOSE` map to an
    /// `Exited` with the right code. Runs in a child process of this test
    /// binary so the engine environment and the test-core override cannot
    /// race other tests — same pattern as the redirection probe in
    /// `daemon::spawn`.
    #[test]
    fn herdr_pane_engine_hosts_the_pty_in_a_fake_core() {
        use crate::daemon::hc::tests::{
            full_methods, hello_reply, read_frame, read_json_line, terminal_doc, transport,
            write_frame_to, write_json_reply, write_line_reply,
        };
        use crate::daemon::hc::{self, CLOSE, CREDIT, DATA};

        const INNER_ENV: &str = "HITTY_TEST_HERDR_ENGINE_INNER";
        const TEST_NAME: &str =
            "daemon::pane::tests::herdr_pane_engine_hosts_the_pty_in_a_fake_core";

        if std::env::var_os(INNER_ENV).is_none() {
            let output = std::process::Command::new(
                std::env::current_exe().expect("locate test executable"),
            )
            .args(["--exact", TEST_NAME, "--nocapture"])
            .env(INNER_ENV, "1")
            .env("HITTY_PANE_ENGINE", "herdr-core")
            .output()
            .expect("spawn isolated herdr-engine test process");
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success(),
                "isolated herdr-engine test failed:\nstdout:\n{stdout}\nstderr:\n{}",
                String::from_utf8_lossy(&output.stderr)
            );
            // libtest exits 0 when `--exact` matches nothing, so a stale
            // TEST_NAME would turn this whole test into a silent pass.
            assert!(
                stdout.contains("1 passed"),
                "the isolated test must actually run; TEST_NAME is probably stale:\n{stdout}"
            );
            return;
        }

        let profile = tempfile::tempdir().expect("isolated hc test profile");
        crate::core::config::set_config_dir(profile.path().to_path_buf());
        let (read, write, mut fake_read, mut fake_write) = transport();
        let fake = std::thread::spawn(move || {
            let hello = read_json_line(&mut fake_read);
            assert_eq!(hello["params"]["framed"], serde_json::Value::Bool(true));
            write_line_reply(
                &mut fake_write,
                0,
                hello_reply(hc::GENERATION, "0.1.15", &full_methods())["result"].clone(),
            );

            // A document without a pid: the pane must not arm the Windows
            // process-exit monitor against a process that never existed.
            let mut doc = terminal_doc("t7", "live");
            doc["pid"] = serde_json::Value::Null;

            // terminal.list (adoption probe) answers empty; terminal.run then
            // carries the pane's identity.
            let mut run = None;
            while run.is_none() {
                let (channel, ty, payload) = read_frame(&mut fake_read);
                if (channel, ty) == (20, CREDIT) {
                    continue;
                }
                assert_eq!((channel, ty), (0, DATA));
                let message: serde_json::Value = serde_json::from_slice(&payload).unwrap();
                match message["method"].as_str() {
                    Some("terminal.list" | "events.subscribe") => write_json_reply(
                        &mut fake_write,
                        message["id"].as_u64().unwrap(),
                        serde_json::json!({"terminals": [], "hidden_finished": 0, "machines": [], "channel": 20, "seq": 0}),
                    ),
                    Some("terminal.run") => run = Some(message),
                    other => panic!("unexpected call {other:?}"),
                }
            }
            let run = run.unwrap();
            let params = &run["params"];
            doc["labels"] = params["labels"].clone();
            assert_eq!(params["labels"]["hitty.pane"], "%7");
            assert_eq!(params["env"]["HITTY_PANE"], "7");
            assert_eq!(params["env"]["TERM_PROGRAM"], "hitty");
            assert!(
                params["argv"]
                    .as_array()
                    .is_some_and(|argv| !argv.is_empty()),
                "argv: {}",
                params["argv"]
            );
            write_json_reply(&mut fake_write, run["id"].as_u64().unwrap(), doc.clone());

            // terminal.attach, then bytes both ways.
            let (channel, ty, payload) = read_frame(&mut fake_read);
            assert_eq!((channel, ty), (0, DATA));
            let attach: serde_json::Value = serde_json::from_slice(&payload).unwrap();
            assert_eq!(attach["method"], "terminal.attach");
            write_json_reply(
                &mut fake_write,
                attach["id"].as_u64().unwrap(),
                serde_json::json!({"channel": 6, "terminal": doc}),
            );
            let (channel, ty, _payload) = read_frame(&mut fake_read);
            assert_eq!((channel, ty), (6, CREDIT));
            write_frame_to(&mut fake_write, 6, DATA, b"hello-from-core\r\n");
            // The reader replenishes credit as it consumes bytes; skip those
            // frames until the typed input arrives.
            let payload = loop {
                let (channel, ty, payload) = read_frame(&mut fake_read);
                assert_eq!(channel, 6);
                match ty {
                    CREDIT => continue,
                    DATA => break payload,
                    other => panic!("unexpected frame type {other}"),
                }
            };
            assert_eq!(payload, b"typed\r".to_vec());
            write_frame_to(&mut fake_write, 6, CLOSE, br#"{"exit_code": 7}"#);
        });

        let core = hc::Core::from_transport(read, write, None).expect("fake core handshake");
        hc::set_test_core(Some(core));

        let (tx, rx) = mpsc::channel();
        let pane = DaemonPane::spawn(
            7,
            Some(std::env::temp_dir()),
            ws(80, 24),
            Some(ShellSpec {
                program: "hitty-test-shell".into(),
                args: Vec::new(),
                args_are_hitty_defaults: false,
            }),
            None,
            None,
            None,
            || {},
        )
        .expect("spawn pane on the fake core");
        pane.attach(tx);

        // Give the attach/credit exchange a beat, then type.
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(pane.recent_activity(), Some((None, None)));
        pane.write_input(b"typed\r");
        assert!(pane.recent_activity().unwrap().1.is_some());

        let mut output = Vec::new();
        let mut exited = None;
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while std::time::Instant::now() < deadline && exited.is_none() {
            let Ok(message) = rx.recv_timeout(Duration::from_millis(200)) else {
                continue;
            };
            match message {
                DaemonMsg::Output(bytes) => output.extend_from_slice(&bytes),
                DaemonMsg::Exited { code } => exited = Some(code),
                _ => {}
            }
        }
        fake.join().expect("fake core thread");
        assert!(
            output
                .windows(b"hello-from-core\r\n".len())
                .any(|window| window == b"hello-from-core\r\n"),
            "pane output: {:?}",
            String::from_utf8_lossy(&output)
        );
        assert_eq!(
            exited,
            Some(Some(7)),
            "the CLOSE exit code must reach the client"
        );
        hc::set_test_core(None);
    }

    #[cfg(windows)]
    fn append_cmd_output(pane: &DaemonPane, transcript: &mut Vec<u8>, bytes: &[u8]) {
        let scan_from = transcript.len().saturating_sub(2);
        transcript.extend_from_slice(bytes);
        let replies = transcript[scan_from..]
            .windows(3)
            .filter(|window| *window == b"\x1b[c")
            .count();
        for _ in 0..replies {
            pane.write_input(b"\x1b[?62;c");
        }
    }

    #[test]
    fn a_shell_that_cannot_run_is_named_once_not_wrapped_four_deep() {
        let dir = tempfile::tempdir().expect("tempdir");
        let missing = dir.path().join("not-a-shell");
        let problem = shell_program_problem(&missing.to_string_lossy()).expect("a problem");
        assert!(problem.contains("no such shell"), "{problem}");
        assert!(problem.contains("not-a-shell"), "{problem}");
        // One sentence: none of the layers this used to arrive wrapped in.
        assert!(!problem.contains("ENOENT"), "{problem}");
        assert!(!problem.contains("Unable to spawn"), "{problem}");

        // A directory is a different mistake and says so.
        let as_dir = dir.path().to_string_lossy().to_string();
        assert!(
            shell_program_problem(&as_dir)
                .expect("a problem")
                .contains("directory")
        );

        // A bare name goes through PATH; guessing at it here would be worse
        // than saying nothing.
        assert_eq!(shell_program_problem("zsh"), None);

        // Something real passes. The test binary is the one path guaranteed
        // to exist and carry the execute bit on every platform this runs on —
        // `/bin/sh` named a file that is simply absent on Windows, so the
        // check meant to prove a good shell passes proved the opposite there.
        let real = std::env::current_exe().expect("the running test binary");
        assert_eq!(shell_program_problem(&real.to_string_lossy()), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_shell_without_the_execute_bit_says_so() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("not-executable");
        std::fs::write(&path, b"#!/bin/sh\n").expect("write");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).expect("chmod");
        let problem = shell_program_problem(&path.to_string_lossy()).expect("a problem");
        assert!(problem.contains("not executable"), "{problem}");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        assert_eq!(shell_program_problem(&path.to_string_lossy()), None);
    }

    #[test]
    fn spawn_preparation_uses_one_supplied_config_without_stale_settings() {
        let cwd = std::env::temp_dir();
        let program = if cfg!(windows) { "cmd.exe" } else { "/bin/sh" };
        let mut config: crate::core::config::Config = serde_json::from_value(serde_json::json!({
            "shell": {"program": program, "args": ["literal startup argument"]},
            "env": {"HITTY_SPAWN_SNAPSHOT_TEST": "first"},
            "restore_agent_sessions": false
        }))
        .unwrap();
        for value in ["first", "second"] {
            config
                .env
                .insert("HITTY_SPAWN_SNAPSHOT_TEST".into(), value.into());
            let spawn = build_spawn_config(42, Some(cwd.clone()), None, Some("ws-test"), &config)
                .expect("prepare the configured shell");
            assert_eq!(spawn.initial_cwd.as_ref(), Some(&cwd));
            assert_eq!(spawn.shell.as_ref().unwrap().program, program);
            assert_eq!(
                spawn.shell.as_ref().unwrap().args,
                ["literal startup argument"]
            );
            assert_eq!(
                spawn.cmd.get_env("HITTY_SPAWN_SNAPSHOT_TEST"),
                Some(std::ffi::OsStr::new(value))
            );
            assert_eq!(
                spawn.cmd.get_env("HITTY_CODEX_PROGRAM"),
                CommandBuilder::new(program).get_env("HITTY_CODEX_PROGRAM"),
                "disabled restore preserves the inherited environment"
            );
            if let Some(dir) = spawn.integration_dir {
                std::fs::remove_dir_all(dir).unwrap();
            }
        }
    }

    #[test]
    fn initial_working_directory_skips_paths_that_are_not_directories() {
        let real = std::env::temp_dir();
        assert!(real.is_dir(), "temp dir should exist");

        assert_eq!(
            initial_working_directory(Some(real.clone()), &crate::core::config::Config::default()),
            Some(real.clone())
        );

        for bogus in [
            "/home/someone/definitely-not-here",
            "/c/Users/definitely-not-here",
        ] {
            let got = initial_working_directory(
                Some(PathBuf::from(bogus)),
                &crate::core::config::Config::default(),
            );
            assert_ne!(
                got.as_deref(),
                Some(Path::new(bogus)),
                "{bogus} is not a directory here and must not be handed to spawn"
            );
            if let Some(d) = got {
                assert!(d.is_dir(), "fallback {d:?} must be a real directory");
            }
        }

        let file = real.join("hitty-iwd-probe");
        std::fs::write(&file, b"x").expect("write probe file");
        let got =
            initial_working_directory(Some(file.clone()), &crate::core::config::Config::default());
        assert_ne!(got.as_deref(), Some(file.as_path()));
        let _ = std::fs::remove_file(&file);
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn live_pane_reports_an_uninstrumented_shells_cwd() {
        let target = std::path::Path::new("/usr");

        let (tx, rx) = mpsc::channel();
        let pane = DaemonPane::spawn(
            1,
            Some(PathBuf::from("/")),
            ws(80, 24),
            Some(ShellSpec {
                program: "sh".into(),
                args: vec!["-c".into(), "cd /usr && exec cat".into()],
                args_are_hitty_defaults: false,
            }),
            None,
            None,
            None,
            || {},
        )
        .expect("spawn pane");
        pane.attach(tx);

        let mut reported = None;
        for _ in 0..200 {
            pane.write_input(b"\n");
            while let Ok(msg) = rx.try_recv() {
                if let DaemonMsg::Cwd(p) = msg {
                    reported = Some(p);
                }
            }
            if reported.as_deref() == Some(target) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        pane.kill();

        assert_eq!(
            reported.as_deref(),
            Some(target),
            "a pane whose shell emits no OSC 7 must still report where it \
             actually is — this is what a new tab inherits (issue #187)"
        );
    }

    /// The shell-integration unit test starts cmd.exe from an `Injection`
    /// directly.  This one keeps the production pane construction in the
    /// loop: shell selection, refreshed Windows environment, ConPTY, OSC
    /// sniffing, and finally the Prompt message that lets the UI own the line.
    #[cfg(windows)]
    #[test]
    fn live_cmd_pane_arms_the_prompt_editor() {
        let cmd =
            std::env::var("ComSpec").unwrap_or_else(|_| r"C:\Windows\System32\cmd.exe".to_string());
        assert!(Path::new(&cmd).is_file(), "cmd.exe not found at {cmd}");

        let (tx, rx) = mpsc::channel();
        let pane = DaemonPane::spawn(
            1,
            Some(std::env::current_dir().expect("cwd")),
            ws(80, 24),
            Some(ShellSpec {
                program: cmd,
                args: Vec::new(),
                args_are_hitty_defaults: true,
            }),
            None,
            None,
            None,
            || {},
        )
        .expect("spawn cmd pane");
        pane.attach(tx);

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let mut prompt = None;
        while std::time::Instant::now() < deadline {
            let Ok(msg) = rx.recv_timeout(Duration::from_millis(100)) else {
                continue;
            };
            if let DaemonMsg::Prompt {
                active,
                at_prompt,
                last_exit,
            } = msg
            {
                prompt = Some((active, at_prompt, last_exit));
                if active && at_prompt {
                    break;
                }
            }
        }
        pane.kill();

        assert!(
            matches!(prompt, Some((true, true, _))),
            "a selected cmd.exe pane never reported an editable prompt; last report: {prompt:?}"
        );
    }

    /// The UI hands a one-line draft to cmd and follows it with CSI Up. Keep a
    /// real ConPTY and DOSKEY in this test so that pair of writes must recall
    /// and execute the complete command, not merely look correct on the wire.
    #[cfg(windows)]
    #[test]
    fn live_cmd_up_replays_the_complete_activation_command() {
        const MARKER: &[u8] = b"HITTY_ACTIVATE_HISTORY_OK";

        let fixture = tempfile::tempdir().expect("tempdir");
        let scripts = fixture.path().join(".venv").join("Scripts");
        std::fs::create_dir_all(&scripts).expect("create virtualenv fixture");
        std::fs::write(
            scripts.join("activate.bat"),
            b"@echo HITTY_ACTIVATE_HISTORY_OK\r\n",
        )
        .expect("write activation fixture");

        let cmd =
            std::env::var("ComSpec").unwrap_or_else(|_| r"C:\Windows\System32\cmd.exe".to_string());
        let (tx, rx) = mpsc::channel();
        let pane = DaemonPane::spawn(
            5,
            Some(fixture.path().to_path_buf()),
            ws(80, 24),
            Some(ShellSpec {
                program: cmd,
                args: vec!["/D".into()],
                args_are_hitty_defaults: true,
            }),
            None,
            None,
            None,
            || {},
        )
        .expect("spawn cmd pane");
        pane.attach(tx);

        let mut transcript = Vec::new();

        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let mut armed = false;
        while std::time::Instant::now() < deadline {
            let Ok(msg) = rx.recv_timeout(Duration::from_millis(100)) else {
                continue;
            };
            match msg {
                DaemonMsg::Snapshot(bytes) | DaemonMsg::Output(bytes) => {
                    append_cmd_output(&pane, &mut transcript, &bytes);
                }
                DaemonMsg::Prompt {
                    active: true,
                    at_prompt: true,
                    ..
                } => {
                    armed = true;
                    break;
                }
                _ => {}
            }
        }
        assert!(armed, "cmd never reached its first editable prompt");

        pane.write_input(b".venv\\Scripts\\activate.bat\r");
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let mut first_run = false;
        let mut rearmed = false;
        while std::time::Instant::now() < deadline {
            let Ok(msg) = rx.recv_timeout(Duration::from_millis(100)) else {
                continue;
            };
            match msg {
                DaemonMsg::Snapshot(bytes) | DaemonMsg::Output(bytes) => {
                    append_cmd_output(&pane, &mut transcript, &bytes);
                    first_run |= transcript.windows(MARKER.len()).any(|w| w == MARKER);
                }
                DaemonMsg::Prompt {
                    active: true,
                    at_prompt: true,
                    ..
                } if first_run => {
                    rearmed = true;
                    break;
                }
                _ => {}
            }
        }
        assert!(
            first_run,
            "the activation fixture did not run the first time"
        );
        assert!(rearmed, "cmd did not return to its prompt after activation");

        while rx.try_recv().is_ok() {}
        transcript.clear();
        pane.write_input(b".venv\\");
        pane.write_input(b"\x1b[A");
        pane.write_input(b"\r");

        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let mut recalled = false;
        while std::time::Instant::now() < deadline {
            let Ok(msg) = rx.recv_timeout(Duration::from_millis(100)) else {
                continue;
            };
            if let DaemonMsg::Snapshot(bytes) | DaemonMsg::Output(bytes) = msg {
                append_cmd_output(&pane, &mut transcript, &bytes);
                if transcript.windows(MARKER.len()).any(|w| w == MARKER) {
                    recalled = true;
                    break;
                }
            }
        }
        pane.kill();

        assert!(
            recalled,
            "draft + Up did not recall and execute .venv\\Scripts\\activate.bat; transcript: {:?}",
            String::from_utf8_lossy(&transcript)
        );
    }

    /// A configured `cmd.exe /K init.bat` remains the user's opaque launch
    /// contract. The init script must run unchanged, and hitty must not arm its
    /// prompt editor without shell-integration reports.
    #[cfg(windows)]
    #[test]
    fn live_cmd_pane_with_custom_k_init_is_not_instrumented() {
        let cmd =
            std::env::var("ComSpec").unwrap_or_else(|_| r"C:\Windows\System32\cmd.exe".to_string());
        assert!(Path::new(&cmd).is_file(), "cmd.exe not found at {cmd}");
        let fixture = tempfile::tempdir().expect("tempdir");
        let init = fixture.path().join("init.bat");
        std::fs::write(&init, b"@echo off\r\nprompt CUSTOM$G\r\n").expect("write cmd init fixture");

        let (tx, rx) = mpsc::channel();
        let pane = DaemonPane::spawn(
            2,
            Some(std::env::current_dir().expect("cwd")),
            ws(80, 24),
            Some(ShellSpec {
                program: cmd,
                // Isolate the fixture from this machine's HKCU AutoRun. The
                // custom `/K init.bat` route itself remains the one under test.
                args: vec![
                    "/D".into(),
                    "/k".into(),
                    init.to_string_lossy().into_owned(),
                ],
                args_are_hitty_defaults: false,
            }),
            None,
            None,
            None,
            || {},
        )
        .expect("spawn configured cmd pane");
        pane.attach(tx);

        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let mut prompt = None;
        let mut transcript = Vec::new();
        while std::time::Instant::now() < deadline {
            let Ok(msg) = rx.recv_timeout(Duration::from_millis(100)) else {
                continue;
            };
            match msg {
                DaemonMsg::Snapshot(bytes) | DaemonMsg::Output(bytes) => {
                    let scan_from = transcript.len().saturating_sub(2);
                    transcript.extend(bytes);
                    // ConPTY's own startup query never gets this far: the
                    // pane's reader answers it. A program in the pane may
                    // still ask — Clink versions legitimately do after loading
                    // their Lua scripts — and that answer is the client's,
                    // which this daemon-only harness stands in for.
                    let replies = transcript[scan_from..]
                        .windows(3)
                        .filter(|window| *window == b"\x1b[c")
                        .count();
                    for _ in 0..replies {
                        pane.write_input(b"\x1b[?62;c");
                    }
                    if transcript
                        .windows(b"CUSTOM>".len())
                        .any(|w| w == b"CUSTOM>")
                    {
                        break;
                    }
                }
                DaemonMsg::Prompt {
                    active,
                    at_prompt,
                    last_exit,
                } => {
                    prompt = Some((active, at_prompt, last_exit));
                    if active && at_prompt {
                        break;
                    }
                }
                _ => {}
            }
        }
        pane.kill();

        assert!(
            transcript
                .windows(b"CUSTOM>".len())
                .any(|w| w == b"CUSTOM>"),
            "cmd.exe /K init.bat did not preserve the user's prompt; transcript: {:?}",
            String::from_utf8_lossy(&transcript)
        );
        assert!(
            prompt.is_none(),
            "custom cmd argv unexpectedly enabled shell integration: {prompt:?}"
        );
    }

    /// Cmder's init script loads Clink, which consumes the env-only
    /// `CLINK_PATH` injection and reports an editable prompt without hitty
    /// changing the configured `/K` command line.
    #[cfg(windows)]
    #[test]
    fn live_cmder_custom_k_arms_the_prompt_editor() {
        let Some(init) = std::env::var_os("HITTY_TEST_CMD_INIT").map(PathBuf::from) else {
            eprintln!("skipping: set HITTY_TEST_CMD_INIT to a Cmder-style init.bat");
            return;
        };
        assert!(
            init.is_file(),
            "HITTY_TEST_CMD_INIT is not a file: {init:?}"
        );
        let cmd =
            std::env::var("ComSpec").unwrap_or_else(|_| r"C:\Windows\System32\cmd.exe".to_string());

        let (tx, rx) = mpsc::channel();
        let pane = DaemonPane::spawn(
            3,
            Some(std::env::current_dir().expect("cwd")),
            ws(80, 24),
            Some(ShellSpec {
                program: cmd,
                args: vec![
                    "/D".into(),
                    "/K".into(),
                    init.to_string_lossy().into_owned(),
                ],
                args_are_hitty_defaults: false,
            }),
            None,
            None,
            None,
            || {},
        )
        .expect("spawn Cmder pane");
        pane.attach(tx);

        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        let mut prompt = None;
        let mut transcript = Vec::new();
        while std::time::Instant::now() < deadline {
            let Ok(msg) = rx.recv_timeout(Duration::from_millis(100)) else {
                continue;
            };
            match msg {
                DaemonMsg::Snapshot(bytes) | DaemonMsg::Output(bytes) => {
                    let scan_from = transcript.len().saturating_sub(2);
                    transcript.extend(bytes);
                    let replies = transcript[scan_from..]
                        .windows(3)
                        .filter(|window| *window == b"\x1b[c")
                        .count();
                    for _ in 0..replies {
                        pane.write_input(b"\x1b[?62;c");
                    }
                }
                DaemonMsg::Prompt {
                    active,
                    at_prompt,
                    last_exit,
                } => {
                    prompt = Some((active, at_prompt, last_exit));
                    if active && at_prompt {
                        break;
                    }
                }
                _ => {}
            }
        }
        pane.kill();

        assert!(
            matches!(prompt, Some((true, true, _))),
            "Cmder's custom /K init never armed hitty's prompt editor; \
             last report: {prompt:?}; transcript: {:?}",
            String::from_utf8_lossy(&transcript)
        );
    }

    /// Bare cmd — no Clink, so no command-start report exists at all. The
    /// process-tree probe is the only thing that can take the pane out of its
    /// prompt, and it has to do so on its own cadence: pressing Enter in cmd
    /// puts nothing on the wire for the daemon to react to.
    #[cfg(windows)]
    #[test]
    fn live_bare_cmd_pane_leaves_the_prompt_while_a_command_runs() {
        let cmd =
            std::env::var("ComSpec").unwrap_or_else(|_| r"C:\Windows\System32\cmd.exe".to_string());

        let (tx, rx) = mpsc::channel();
        let pane = DaemonPane::spawn(
            4,
            Some(std::env::current_dir().expect("cwd")),
            ws(80, 24),
            Some(ShellSpec {
                program: cmd,
                // /D keeps this machine's AutoRun — which may inject Clink —
                // out of a test that is about cmd with hitty's own hooks only.
                // Treat this fixture flag as a hitty default so it does not
                // exercise the custom-argv opt-out covered above.
                args: vec!["/D".into()],
                args_are_hitty_defaults: true,
            }),
            None,
            None,
            None,
            || {},
        )
        .expect("spawn bare cmd pane");
        pane.attach(tx);

        let deadline = std::time::Instant::now() + Duration::from_secs(45);
        let mut transcript = Vec::new();
        let mut armed = false;
        let mut submitted = false;
        let mut left_the_prompt = false;
        let mut rearmed = false;
        while std::time::Instant::now() < deadline {
            let Ok(msg) = rx.recv_timeout(Duration::from_millis(100)) else {
                continue;
            };
            match msg {
                DaemonMsg::Snapshot(bytes) | DaemonMsg::Output(bytes) => {
                    let scan_from = transcript.len().saturating_sub(2);
                    transcript.extend(bytes);
                    let replies = transcript[scan_from..]
                        .windows(3)
                        .filter(|window| *window == b"\x1b[c")
                        .count();
                    for _ in 0..replies {
                        pane.write_input(b"\x1b[?62;c");
                    }
                }
                DaemonMsg::Prompt { at_prompt, .. } => {
                    if at_prompt && !submitted {
                        armed = true;
                        // Output while it runs: the reader loop is what drives
                        // the probe, so a wholly silent command would leave
                        // nothing to poll on — and nothing to draw over either.
                        pane.write_input(b"ping -n 6 127.0.0.1\r");
                        submitted = true;
                    } else if !at_prompt && submitted {
                        left_the_prompt = true;
                    } else if at_prompt && left_the_prompt {
                        rearmed = true;
                        break;
                    }
                }
                _ => {}
            }
        }
        pane.kill();

        assert!(armed, "the bare cmd pane never reported its first prompt");
        assert!(
            left_the_prompt,
            "bare cmd stayed 'at a prompt' while a command ran; \
             transcript: {:?}",
            String::from_utf8_lossy(&transcript)
        );
        assert!(
            rearmed,
            "the editor never came back after the command finished; \
             transcript: {:?}",
            String::from_utf8_lossy(&transcript)
        );
    }

    /// ConPTY holds the shell back until its startup query is answered and
    /// gives up only after three seconds. Nothing here plays the emulator, so
    /// the pane has to reach its prompt on the daemon's answer alone — and the
    /// query must not stay in the stream for a client to answer a second time.
    ///
    /// The wait is a floor under every start it is not answered for, so one
    /// start that beats it shows the answer was taken. A machine that is
    /// merely busy gets more than one try.
    #[cfg(windows)]
    #[test]
    fn live_bare_cmd_pane_starts_without_a_client_answering_conpty() {
        let cmd =
            std::env::var("ComSpec").unwrap_or_else(|_| r"C:\Windows\System32\cmd.exe".to_string());

        let mut first_prompts = Vec::new();
        for _ in 0..3 {
            let (tx, rx) = mpsc::channel();
            let started = std::time::Instant::now();
            let pane = DaemonPane::spawn(
                8,
                Some(std::env::current_dir().expect("cwd")),
                ws(80, 24),
                Some(ShellSpec {
                    program: cmd.clone(),
                    // /D keeps this machine's AutoRun — which may inject Clink —
                    // out of a test that is about ConPTY's own handshake.
                    args: vec!["/D".into()],
                    args_are_hitty_defaults: true,
                }),
                None,
                None,
                None,
                || {},
            )
            .expect("spawn bare cmd pane");
            pane.attach(tx);

            let deadline = started + Duration::from_secs(10);
            let mut transcript = Vec::new();
            let mut first_prompt = None;
            while std::time::Instant::now() < deadline {
                let Ok(msg) = rx.recv_timeout(Duration::from_millis(50)) else {
                    continue;
                };
                match msg {
                    DaemonMsg::Snapshot(bytes) | DaemonMsg::Output(bytes) => {
                        transcript.extend(bytes)
                    }
                    DaemonMsg::Prompt {
                        at_prompt: true, ..
                    } => {
                        first_prompt = Some(started.elapsed());
                        break;
                    }
                    _ => {}
                }
            }
            pane.kill();

            assert!(
                !transcript.windows(3).any(|window| window == b"\x1b[c"),
                "ConPTY's startup query was left for a client to answer; transcript: {:?}",
                String::from_utf8_lossy(&transcript)
            );
            if first_prompt.is_some_and(|after| after < Duration::from_millis(2500)) {
                return;
            }
            first_prompts.push(first_prompt);
        }
        panic!(
            "every start sat out ConPTY's three-second wait; first prompts after {first_prompts:?}"
        );
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn live_pty_child_argv_detects_the_agent() {
        use portable_pty::{CommandBuilder, PtySize, native_pty_system};

        let pty = native_pty_system()
            .openpty(PtySize {
                rows: 24,
                cols: 80,
                pixel_width: 0,
                pixel_height: 0,
            })
            .expect("openpty");
        let mut cmd = CommandBuilder::new("bash");
        cmd.args(["-c", "exec -a codex cat"]);
        let mut child = pty.slave.spawn_command(cmd).expect("spawn child");
        let master = Mutex::new(Some(pty.master));
        let seen = Mutex::new(None);
        let state = Mutex::new(test_state(true));

        let mut detected = None;
        for _ in 0..200 {
            if let Some(agent) = foreground_agent(&master, None, &seen, &state).flatten() {
                detected = Some(agent);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let _ = child.kill();
        let _ = child.wait();

        let (agent, argv) = detected.expect("agent detected from live PTY child");
        assert_eq!(
            agent,
            crate::core::cli_agent::CLIAgent::Codex,
            "a live PTY child with argv[0]=codex must be detected as Codex"
        );
        assert_eq!(
            argv.first().map(String::as_str),
            Some("codex"),
            "the observed argv rides along with the detection"
        );
    }

    #[test]
    fn choose_shell_prefers_override_then_config_then_default() {
        let over = ShellSpec {
            program: "fish".into(),
            args: vec!["-l".into()],
            args_are_hitty_defaults: true,
        };
        let cfg = ("zsh".to_string(), vec!["-i".to_string()]);

        assert_eq!(
            choose_shell(Some(over.clone()), Some(cfg.clone())),
            Some(ChosenShell {
                program: "fish".to_string(),
                args: vec!["-l".to_string()],
                args_are_hitty_defaults: true,
            })
        );
        assert_eq!(
            choose_shell(None, Some(cfg.clone())),
            Some(ChosenShell {
                program: "zsh".to_string(),
                args: vec!["-i".to_string()],
                args_are_hitty_defaults: false,
            })
        );
        assert_eq!(choose_shell(None, None), None);
    }

    #[test]
    fn only_user_authored_args_block_shell_integration() {
        let chosen = |args: Vec<&str>, hitty: bool| ChosenShell {
            program: r"C:\Program Files\Git\bin\bash.exe".to_string(),
            args: args.into_iter().map(str::to_string).collect(),
            args_are_hitty_defaults: hitty,
        };

        assert!(!has_custom_args(Some(&chosen(vec!["-i", "-l"], true))));
        assert!(has_custom_args(Some(&chosen(vec!["-i", "-l"], false))));
        assert!(!has_custom_args(Some(&chosen(vec![], false))));
        assert!(!has_custom_args(Some(&chosen(vec![], true))));
        assert!(!has_custom_args(None));
    }

    #[cfg(windows)]
    #[test]
    fn wsl_panes_are_tagged_as_a_foreign_filesystem() {
        let spec = |program: &str, args: Vec<&str>| ChosenShell {
            program: program.to_string(),
            args: args.into_iter().map(str::to_string).collect(),
            args_are_hitty_defaults: true,
        };

        let ctx = wsl_remote_context(Some(&spec(
            "wsl.exe",
            vec!["--distribution", "Ubuntu-24.04", "--cd", "~"],
        )))
        .expect("wsl.exe must be tagged");
        assert_eq!(ctx.kind, RemoteKind::Wsl);
        assert_eq!(ctx.target, "Ubuntu-24.04");
        assert!(ctx.argv.is_empty());

        assert_eq!(
            wsl_remote_context(Some(&spec("wsl.exe", vec!["-d", "Debian"])))
                .expect("short flag")
                .target,
            "Debian"
        );
        assert_eq!(
            wsl_remote_context(Some(&spec("wsl.exe", vec![])))
                .expect("default distro is still WSL")
                .target,
            crate::core::shells::default_wsl_distro().unwrap_or_default(),
            "no --distribution resolves to the machine's default distro"
        );
        assert_eq!(
            wsl_remote_context(Some(&spec("wsl.exe", vec!["--distribution=Arch"])))
                .expect("joined flag")
                .target,
            "Arch"
        );
        assert!(wsl_remote_context(Some(&spec(r"C:\Windows\System32\WSL.EXE", vec![]))).is_some());

        let from_config = choose_shell(None, Some(("wsl.exe".to_string(), Vec::new())));
        assert_eq!(
            wsl_remote_context(from_config.as_ref()).map(|c| c.kind),
            Some(RemoteKind::Wsl),
            "a configured wsl.exe is as much a WSL pane as a dropdown one"
        );

        assert!(wsl_remote_context(Some(&spec("powershell.exe", vec![]))).is_none());
        assert!(
            wsl_remote_context(Some(&spec(r"C:\Program Files\Git\bin\bash.exe", vec![]))).is_none()
        );
        assert!(wsl_remote_context(None).is_none());
    }

    #[test]
    fn arg_based_integration_rebuilds_default_shell_builder() {
        let mut cmd = CommandBuilder::new_default_prog();
        let injection = shell_integration::Injection {
            env: std::collections::HashMap::new(),
            env_lists: Vec::new(),
            args: vec!["-C".to_string(), "echo ready".to_string()],
            replaces_argv: false,
            dir: None,
        };

        apply_shell_integration(&mut cmd, "/bin/fish", &injection);

        assert!(!cmd.is_default_prog(), "argv can now be appended safely");
        let argv: Vec<_> = cmd
            .get_argv()
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert_eq!(argv, vec!["/bin/fish", "-C", "echo ready"]);
    }

    #[test]
    fn env_only_integration_keeps_default_login_shell_builder() {
        let mut cmd = CommandBuilder::new_default_prog();
        let mut env = std::collections::HashMap::new();
        env.insert("ZDOTDIR".to_string(), "/tmp/hitty-zdotdir-test".to_string());
        let injection = shell_integration::Injection {
            env,
            env_lists: Vec::new(),
            args: Vec::new(),
            replaces_argv: false,
            dir: None,
        };

        apply_shell_integration(&mut cmd, "/bin/zsh", &injection);

        assert!(
            cmd.is_default_prog(),
            "zsh still launches as the login shell"
        );
        assert_eq!(
            cmd.get_env("ZDOTDIR").and_then(|value| value.to_str()),
            Some("/tmp/hitty-zdotdir-test")
        );
    }

    #[cfg(unix)]
    #[test]
    fn herdr_default_shell_keeps_login_mode_and_explicit_argv() {
        for default in [true, false] {
            let mut cmd = if default {
                CommandBuilder::new_default_prog()
            } else {
                CommandBuilder::new("/bin/bash")
            };
            cmd.env("SHELL", "/bin/bash");
            let argv = pane_argv(&cmd);
            let status = std::process::Command::new(&argv[0])
                .args(["--noprofile", "--norc"])
                .args(&argv[1..])
                .args(["-c", "shopt -q login_shell"])
                .status()
                .unwrap();
            assert_eq!(status.success(), default, "login mode for {argv:?}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn integration_env_respects_config_and_merges_declared_lists() {
        let mut cmd = CommandBuilder::new("cmd.exe");
        cmd.env("ZDOTDIR", "FROM_CONFIG");
        cmd.env("CLINK_PATH", r" C:\hitty\ ; C:\Users\me\clink");
        cmd.env("WSLENV", "USER_FLAG/u");
        let injection = shell_integration::Injection {
            env: std::collections::HashMap::from([
                ("ZDOTDIR".to_string(), "FROM_INTEGRATION".to_string()),
                ("HITTY_SHELL_INTEGRATION".to_string(), String::new()),
            ]),
            env_lists: vec![
                shell_integration::EnvListInjection {
                    key: "CLINK_PATH".to_string(),
                    entries: vec![r"C:\hitty".to_string()],
                    kind: shell_integration::EnvListKind::WindowsPath,
                },
                shell_integration::EnvListInjection {
                    key: "WSLENV".to_string(),
                    entries: vec!["HITTY_RC/p".to_string(), "HITTY_ZDOTDIR/p".to_string()],
                    kind: shell_integration::EnvListKind::Wslenv,
                },
            ],
            args: Vec::new(),
            replaces_argv: false,
            dir: None,
        };
        let configured =
            std::collections::HashMap::from([("zdotdir".to_string(), "FROM_CONFIG".to_string())]);

        pin_integration_env(&mut cmd, &injection, &configured);
        assert_eq!(
            cmd.get_env("ZDOTDIR").and_then(|value| value.to_str()),
            Some("FROM_CONFIG"),
            "configured env outranks integration even when the key is recased"
        );
        assert_eq!(
            cmd.get_env("HITTY_SHELL_INTEGRATION")
                .and_then(|value| value.to_str()),
            Some("")
        );
        assert_eq!(
            cmd.get_env("CLINK_PATH").and_then(|value| value.to_str()),
            Some(r" C:\hitty\ ; C:\Users\me\clink"),
            "trimmed and trailing-slash-equivalent entries are not duplicated"
        );
        assert_eq!(
            cmd.get_env("WSLENV").and_then(|value| value.to_str()),
            Some("USER_FLAG/u:HITTY_RC/p:HITTY_ZDOTDIR/p"),
            "WSL integration entries preserve the pane's final WSLENV"
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn detected_shell_override_uses_explicit_command_builder() {
        let portable_shell = CommandBuilder::new_default_prog().get_shell();
        let detected_shell = format!("{portable_shell}-detected");
        let cmd = default_prog_with_override(Some(detected_shell.clone()));

        assert!(!cmd.is_default_prog());
        let argv: Vec<_> = cmd
            .get_argv()
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert_eq!(argv, vec![detected_shell]);
    }

    #[cfg(not(windows))]
    #[test]
    fn no_detected_shell_keeps_portable_login_default() {
        let cmd = default_prog_with_override(None);

        assert!(cmd.is_default_prog());
        assert!(!default_shell_name(&cmd).is_empty());
    }

    #[test]
    fn join_bounded_returns_true_when_the_thread_finishes() {
        let handle = std::thread::spawn(|| {});
        assert!(join_bounded(handle, Duration::from_secs(5)));
    }

    #[test]
    fn join_bounded_times_out_on_a_stuck_thread() {
        let (unblock, blocked) = mpsc::channel::<()>();
        let handle = std::thread::spawn(move || {
            let _ = blocked.recv();
        });
        assert!(!join_bounded(handle, Duration::from_millis(50)));
        drop(unblock);
    }

    #[test]
    fn gate_passes_below_high_water() {
        let gate = OutputGate::new();
        gate.add((OutputGate::HIGH_WATER - 1) as usize);
        let t0 = std::time::Instant::now();
        gate.wait_below_high_water();
        assert!(
            t0.elapsed() < Duration::from_millis(100),
            "no wait expected"
        );
    }

    #[test]
    fn gate_parks_at_high_water_until_drained() {
        let gate = Arc::new(OutputGate::new());
        gate.add(OutputGate::HIGH_WATER as usize);

        let drainer = {
            let gate = gate.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(50));
                gate.sub(OutputGate::HIGH_WATER as usize);
            })
        };
        let t0 = std::time::Instant::now();
        gate.wait_below_high_water();
        let waited = t0.elapsed();
        drainer.join().unwrap();
        assert!(waited >= Duration::from_millis(40), "must park until sub()");
        assert!(
            waited < OutputGate::MAX_WAIT,
            "the drain, not the escape timeout, must unpark"
        );
    }

    #[test]
    fn gate_reset_unparks_a_throttled_reader() {
        let gate = Arc::new(OutputGate::new());
        gate.add(OutputGate::HIGH_WATER as usize * 2);

        let resetter = {
            let gate = gate.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(50));
                gate.reset();
            })
        };
        let t0 = std::time::Instant::now();
        gate.wait_below_high_water();
        resetter.join().unwrap();
        assert!(t0.elapsed() < OutputGate::MAX_WAIT);
    }

    #[test]
    fn gate_tolerates_negative_drift() {
        let gate = OutputGate::new();
        gate.sub(1024);
        gate.add(512);
        let t0 = std::time::Instant::now();
        gate.wait_below_high_water();
        assert!(t0.elapsed() < Duration::from_millis(100));
    }

    fn ws(cols: u16, rows: u16) -> WinSize {
        WinSize {
            cols,
            rows,
            cell_w: 8,
            cell_h: 16,
        }
    }

    #[test]
    fn ring_under_cap_keeps_all() {
        let mut ring = ReplayRing::new(ws(80, 24));
        ring.append(b"hello ");
        ring.append(b"world");
        assert_eq!(ring.flatten(), b"hello world");
    }

    #[test]
    fn ring_over_cap_drops_oldest() {
        let mut ring = ReplayRing::new(ws(80, 24));
        ring.append(&vec![b'a'; RING_CAP]);
        assert_eq!(ring.len, RING_CAP);
        ring.append(&vec![b'b'; 100]);
        assert_eq!(ring.len, RING_CAP);
        let flat = ring.flatten();
        assert_eq!(&flat[..RING_CAP - 100], &vec![b'a'; RING_CAP - 100][..]);
        assert_eq!(&flat[RING_CAP - 100..], &vec![b'b'; 100][..]);
    }

    #[test]
    fn ring_giant_chunk_keeps_tail() {
        let mut ring = ReplayRing::new(ws(100, 24));
        ring.append(b"seed");
        ring.resize(ws(80, 24));
        let mut big = vec![b'x'; RING_CAP];
        big.extend_from_slice(b"TAIL");
        ring.append(&big);
        assert_eq!(ring.len, RING_CAP);
        assert_eq!(ring.segments.len(), 1);
        assert_eq!(&ring.flatten()[RING_CAP - 4..], b"TAIL");
    }

    fn replayed_win32_mode(ring: &ReplayRing) -> Option<bool> {
        let (tx, rx) = mpsc::channel();
        ring.replay(&tx);
        let mut scanner = crate::daemon::win32_input::Win32InputModeScanner::default();
        let mut mode = None;
        for msg in rx.try_iter() {
            if let DaemonMsg::Snapshot(bytes) = msg {
                scanner.feed(&bytes, |on| mode = Some(on));
            }
        }
        mode
    }

    #[test]
    fn restored_history_cannot_negotiate_for_the_new_shell() {
        let size = ws(80, 24);
        let mut old = ReplayRing::new(size);
        old.append(b"\x1b[?9001h");
        let mut restored = ReplayRing::seeded(old.snapshot(), size);
        restored.append(&restore_preamble(None));
        assert_eq!(replayed_win32_mode(&restored), Some(false));
        restored.append(b"\x1b[?9001h");
        assert_eq!(replayed_win32_mode(&restored), Some(true));
    }

    #[test]
    fn ring_replays_win32_mode_after_handshake_eviction() {
        let mut ring = ReplayRing::new(ws(80, 24));
        ring.append(b"\x1b[?1004;90");
        ring.resize(ws(100, 24));
        ring.append(b"01h");
        assert_eq!(replayed_win32_mode(&ring), Some(true));

        let output = vec![b'x'; RING_CAP];
        for chunk in output.chunks(65536) {
            ring.append(chunk);
        }
        assert_eq!(ring.flatten(), output);
        assert_eq!(replayed_win32_mode(&ring), Some(true));

        ring.append(b"\x1b[?9001l");
        ring.append(&output);
        assert_eq!(replayed_win32_mode(&ring), Some(false));
        assert_eq!(ring.len, RING_CAP);
    }

    #[test]
    fn ring_resize_splits_replay_into_geometry_segments() {
        let mut ring = ReplayRing::new(ws(100, 24));
        ring.append(b"wide bytes");
        ring.resize(ws(80, 24));
        ring.append(b"narrow bytes");

        let (tx, rx) = mpsc::channel();
        ring.replay(&tx);
        assert!(matches!(rx.try_recv(), Ok(DaemonMsg::Size(s)) if s == ws(100, 24)));
        assert!(matches!(rx.try_recv(), Ok(DaemonMsg::Snapshot(b)) if b == b"wide bytes"));
        assert!(matches!(rx.try_recv(), Ok(DaemonMsg::Size(s)) if s == ws(80, 24)));
        assert!(matches!(rx.try_recv(), Ok(DaemonMsg::Snapshot(b)) if b == b"narrow bytes"));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn a_seeded_ring_replays_the_old_screen_at_the_size_it_was_written() {
        use crate::daemon::scrollback::Segment;

        let mut ring = ReplayRing::seeded(
            vec![Segment {
                size: ws(100, 24),
                bytes: b"what the dead pane had on it".to_vec(),
            }],
            ws(80, 30),
        );
        ring.append(b"the new shell's prompt");

        let (tx, rx) = mpsc::channel();
        ring.replay(&tx);
        assert!(matches!(rx.try_recv(), Ok(DaemonMsg::Size(s)) if s == ws(100, 24)));
        assert!(
            matches!(rx.try_recv(), Ok(DaemonMsg::Snapshot(b)) if b == b"what the dead pane had on it"),
            "restored output has to be replayed at the width it was produced at, or the client \
             rewraps it to whatever the window happens to be now"
        );
        assert!(matches!(rx.try_recv(), Ok(DaemonMsg::Size(s)) if s == ws(80, 30)));
        assert!(
            matches!(rx.try_recv(), Ok(DaemonMsg::Snapshot(b)) if b == b"the new shell's prompt")
        );
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn seeding_does_not_make_an_untouched_pane_look_like_it_produced_output() {
        use crate::daemon::scrollback::Segment;

        let ring = ReplayRing::seeded(
            vec![Segment {
                size: ws(80, 24),
                bytes: b"restored".to_vec(),
            }],
            ws(80, 24),
        );
        assert_eq!(
            ring.appended, 0,
            "the mark answers 'has this pane written anything since the last snapshot', and \
             bytes it was handed at birth are not an answer of yes"
        );
    }

    #[test]
    fn an_empty_seed_leaves_an_ordinary_ring() {
        let mut ring = ReplayRing::seeded(Vec::new(), ws(80, 24));
        ring.append(b"output");
        assert_eq!(
            ring.segments.len(),
            1,
            "the ring always has exactly one tail"
        );
        assert_eq!(ring.flatten(), b"output");
    }

    #[cfg(unix)]
    #[test]
    fn a_descriptor_that_is_not_a_terminal_is_refused_rather_than_adopted() {
        use std::os::fd::AsRawFd as _;

        let file = std::fs::File::open("/dev/null").expect("open /dev/null");
        let err = AdoptedMaster::from_fd(file.as_raw_fd())
            .err()
            .expect("a plain file is not a pty");
        assert!(
            err.to_string().contains("not a terminal"),
            "the refusal was {err}"
        );
        // Refused means not taken: the caller still owns what it passed, and
        // dropping `file` here is what closes it. Adopting first and failing
        // later would have closed a descriptor belonging to someone else.
        drop(file);
    }

    #[cfg(unix)]
    #[test]
    fn an_adopted_master_goes_back_to_close_on_exec() {
        let pair = native_pty_system()
            .openpty(PtySize::default())
            .expect("open a pty");
        let fd = pair
            .master
            .as_raw_fd()
            .expect("a fresh master has a descriptor");
        // What crossing the exec leaves behind: `dup` hands out a descriptor
        // with close-on-exec clear, exactly like one that was deliberately
        // stripped to survive.
        let inherited = unsafe { libc::dup(fd) };
        assert!(inherited >= 0, "dup the master");
        let master = AdoptedMaster::from_fd(inherited).expect("a pty is adoptable");
        let flags = unsafe { libc::fcntl(inherited, libc::F_GETFD) };
        assert!(
            flags >= 0 && flags & libc::FD_CLOEXEC != 0,
            "an adopted master left inheritable ends up in every child this daemon spawns, \
             and a child holding it keeps the pty from ever hanging up"
        );
        drop(master);
    }

    #[test]
    fn the_restore_preamble_hands_the_new_shell_a_terminal_it_can_use() {
        let bytes = restore_preamble(Some("this shell is new"));
        let text = String::from_utf8(bytes).expect("the preamble is text");
        // A snapshot is cut at the front, so it can begin inside anything: an
        // unterminated SGR run, a hidden cursor, an alternate screen whose exit
        // never came because the daemon died while a full-screen app was up.
        assert!(text.contains("\x1b[?1049l"), "leave any alternate screen");
        assert!(text.contains("\x1b[?25h"), "give the cursor back");
        assert!(text.contains("\x1b[?7h"), "put autowrap back");
        assert!(text.contains("\x1b[0m"), "drop any colour left mid-run");
        assert!(text.contains("this shell is new"));
    }

    /// The ConPTY constraint, from the daemon's side. A pane whose shell runs
    /// on a ConPTY must open with an empty viewport and the cursor at the
    /// top-left, because that is the state conhost's own screen buffer starts
    /// in and every row it names afterwards is counted from there. Restored
    /// output left on screen shifts all of them, and the shell's first repaint
    /// of the line being typed lands on the old text — see
    /// [`SCROLL_RESTORED_AWAY`].
    #[test]
    fn the_preamble_clears_the_way_for_conpty_and_only_for_conpty() {
        let text = String::from_utf8(restore_preamble(Some("this shell is new"))).unwrap();
        if cfg!(windows) {
            assert!(
                text.ends_with("\x1b[2J\x1b[H"),
                "the restored screen has to be scrolled into history and the cursor \
                 homed *last*, after the banner: anything printed afterwards would \
                 take back the row conhost counts from. The preamble ends {:?}",
                &text[text.len().saturating_sub(16)..]
            );
        } else {
            assert!(
                !text.contains("\x1b[2J"),
                "on a real pty the shell positions itself relatively, so the screen \
                 the user asked to have back stays where they can see it"
            );
        }
    }

    #[test]
    fn a_restored_pane_reannounces_its_title() {
        let bytes = retitle("✳ fixing the switcher");
        assert_eq!(
            bytes, b"\x1b]0;\xe2\x9c\xb3 fixing the switcher\x07",
            "the OSC that set the title was trimmed out of the snapshot long ago; \
             the restore has to say it again or the tab comes back as the default name"
        );
    }

    #[test]
    fn a_stored_title_cannot_smuggle_control_bytes_into_the_stream() {
        let bytes = retitle("evil\x07\x1b]0;title\x1b\\rest");
        assert_eq!(
            bytes, b"\x1b]0;evil]0;title\\rest\x07",
            "a BEL or ESC inside the title would terminate the OSC early and leak \
             the rest as input to the terminal"
        );
    }

    #[test]
    fn a_banner_cannot_smuggle_extra_lines_into_the_pane() {
        let text = String::from_utf8(restore_preamble(Some("first\r\nsecond"))).unwrap();
        assert!(
            text.contains("first  second"),
            "the rule is drawn as one line, so the words placed in it stay on one line"
        );
        assert_eq!(
            text.matches("\r\n").count(),
            2,
            "one break before the rule and one after it, and no others"
        );
    }

    #[test]
    fn a_pane_with_nothing_to_say_still_gets_the_resets() {
        for banner in [None, Some(""), Some("   ")] {
            let text = String::from_utf8(restore_preamble(banner)).unwrap();
            assert!(
                text.starts_with("\x1b[?1049l"),
                "the terminal still has to be handed back in a usable state"
            );
            assert!(
                !text.contains('\n'),
                "with no words there is no rule to draw, so no line is spent on one"
            );
        }
    }

    #[test]
    fn ring_idle_resizes_collapse_and_replay_ends_at_current_size() {
        let mut ring = ReplayRing::new(ws(100, 24));
        ring.append(b"bytes");
        ring.resize(ws(100, 24));
        assert_eq!(ring.segments.len(), 1);
        ring.resize(ws(90, 24));
        ring.resize(ws(80, 30));
        assert_eq!(ring.segments.len(), 2);

        let (tx, rx) = mpsc::channel();
        ring.replay(&tx);
        assert!(matches!(rx.try_recv(), Ok(DaemonMsg::Size(s)) if s == ws(100, 24)));
        assert!(matches!(rx.try_recv(), Ok(DaemonMsg::Snapshot(b)) if b == b"bytes"));
        assert!(matches!(rx.try_recv(), Ok(DaemonMsg::Size(s)) if s == ws(80, 30)));
        assert!(matches!(rx.try_recv(), Ok(DaemonMsg::Snapshot(b)) if b.is_empty()));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn ring_eviction_drops_emptied_segments() {
        let mut ring = ReplayRing::new(ws(100, 24));
        ring.append(b"old");
        ring.resize(ws(80, 24));
        ring.append(&vec![b'n'; RING_CAP - 2]);
        assert_eq!(ring.segments.len(), 2, "two bytes of the old segment left");
        ring.append(b"nn");
        assert_eq!(ring.segments.len(), 1, "the emptied old segment is gone");
        assert_eq!(ring.len, RING_CAP);

        let (tx, rx) = mpsc::channel();
        ring.replay(&tx);
        assert!(matches!(rx.try_recv(), Ok(DaemonMsg::Size(s)) if s == ws(80, 24)));
    }

    #[test]
    fn ring_caps_segment_count_by_merging_oldest() {
        let mut ring = ReplayRing::new(ws(100, 24));
        let rounds = MAX_RING_SEGMENTS + 10;
        for i in 0..rounds {
            ring.append(format!("seg{i:02} ").as_bytes());
            ring.resize(ws(101 + i as u16, 24));
        }
        assert_eq!(ring.segments.len(), MAX_RING_SEGMENTS);

        let flat = String::from_utf8(ring.flatten()).unwrap();
        let expect: String = (0..rounds).map(|i| format!("seg{i:02} ")).collect();
        assert_eq!(flat, expect);

        let head = ring.segments.front().unwrap();
        assert_eq!(head.size, ws(111, 24));
        assert!(
            String::from_utf8(head.to_vec_with_prefix(&[]))
                .unwrap()
                .ends_with("seg11 ")
        );
    }

    #[test]
    fn sniff_osc7_cwd() {
        let mut s = OscSniffer::new();
        let sig = s.feed(b"\x1b]7;file://host/Users/me/dev\x07");
        assert_eq!(sig.cwd, Some(PathBuf::from("/Users/me/dev")));
    }

    /// The tree's only source of the name a window actually shows on a tab. A
    /// tokenizer that does not list 0 and 2 sniffs nothing here, and the
    /// switcher goes back to calling every agent tab "Claude Code".
    #[test]
    fn sniff_osc_title() {
        let mut s = OscSniffer::new();
        assert_eq!(
            s.feed(b"\x1b]0;user@host:~/dev\x07").title.as_deref(),
            Some("user@host:~/dev")
        );
        assert_eq!(
            s.feed(b"\x1b]2;\xe2\x9c\xb3 fixing the switcher\x1b\\")
                .title
                .as_deref(),
            Some("✳ fixing the switcher")
        );
        // The last one in a read is the one that stuck.
        assert_eq!(
            s.feed(b"\x1b]0;first\x07\x1b]0;second\x07")
                .title
                .as_deref(),
            Some("second")
        );
        // An empty title is a reset, and has to be told apart from a read with
        // no title in it at all.
        assert_eq!(s.feed(b"\x1b]2;\x07").title.as_deref(), Some(""));
        assert_eq!(s.feed(b"plain output\r\n").title, None);
        // OSC 1 names the icon, which the window ignores; so do we.
        assert_eq!(s.feed(b"\x1b]1;icon\x07").title, None);

        let long = format!("\x1b]0;{}\x07", "t".repeat(MAX_OSC_TITLE + 10));
        assert_eq!(
            s.feed(long.as_bytes()).title.map(|t| t.chars().count()),
            Some(MAX_OSC_TITLE)
        );
    }

    /// Titles arrive interleaved with everything else in the same read, and the
    /// tokenizer has one identifier filter for the lot: sniffing a title must
    /// not cost a cwd or a prompt mark.
    #[test]
    fn a_title_does_not_swallow_the_other_marks_in_the_same_read() {
        let mut s = OscSniffer::new();
        let sig = s.feed(b"\x1b]0;user@host:~/dev\x07\x1b]7;file://host/dev\x07\x1b]133;A\x07");
        assert_eq!(sig.title.as_deref(), Some("user@host:~/dev"));
        assert_eq!(sig.cwd, Some(PathBuf::from("/dev")));
        assert!(sig.shell.last().unwrap().at_prompt);
    }

    #[test]
    fn native_ssh_resume_waits_for_the_remote_prompt_without_a_window() {
        use crate::core::cli_agent::{CLIAgent, command_argv};
        use crate::daemon::protocol::AgentResume;
        use crate::daemon::ssh::session::ChannelCmd;

        for cancelled in [false, true] {
            let bridge = crate::daemon::ssh::session::make_bridge();
            let mut commands = bridge.cmd_rx;
            let mut state = test_state(true);
            state.remote = Some(RemoteContext {
                kind: RemoteKind::NativeSsh,
                argv: Vec::new(),
                target: "test-ssh".into(),
            });
            state.ssh_phase = Some(crate::daemon::protocol::SshPhase::Connected);
            let state = Arc::new(Mutex::new(state));
            let writer: Arc<Mutex<Box<dyn Write + Send>>> =
                Arc::new(Mutex::new(Box::new(bridge.writer)));
            let mut pane = DaemonPane {
                id: 0,
                owner: None,
                backend: PaneBackend::NativeSsh(NativeSshBackend {
                    handle: bridge.handle,
                    connection: Arc::new(Mutex::new(Weak::new())),
                }),
                writer: writer.clone(),
                input_failed: AtomicBool::new(false),
                shutting_down: Arc::new(AtomicBool::new(false)),
                gate: Arc::new(OutputGate::new()),
                state: state.clone(),
                agent_reports: Mutex::new(()),
                reader: Mutex::new(None),
                broker: None,
            };
            let id = "0199c3f2-1b0e-7c3a-9f21-6d4b8e2a5c17";
            let command = format!("codex resume {id} --yolo");
            pane.resume_agent(&AgentResume {
                agent: CLIAgent::Codex,
                session_id: id.into(),
                launch_argv: command_argv(&command),
                command: command.clone(),
            })
            .unwrap();
            assert!(
                commands.try_recv().is_err(),
                "authentication is not a ready shell"
            );
            {
                let mut state = state.lock().unwrap();
                let mut sniffer = OscSniffer::new();
                apply_signals(&mut state, sniffer.feed(b"\x1b]133;C\x07\x1b]133;D;0\x07"));
                write_ready_ssh_resume(&mut state, &writer);
                assert!(
                    commands.try_recv().is_err(),
                    "command completion is not a prompt"
                );
                assert_eq!(
                    state
                        .agent_session
                        .as_ref()
                        .and_then(|s| s.session_id.as_deref()),
                    Some(id),
                    "startup command cycles must preserve the queued conversation"
                );
            }
            if cancelled {
                pane.write_input(b"echo manual\r");
                assert!(
                    matches!(commands.try_recv(), Ok(ChannelCmd::Data(bytes)) if bytes == b"echo manual\r")
                );
            }
            let reader = DaemonPane::spawn_reader(
                state,
                pane.shutting_down.clone(),
                pane.gate.clone(),
                Box::new(bridge.reader),
                writer,
                StartupQuery::new(false),
                |_| false,
                ForegroundProbes {
                    remote: Box::new(|| None),
                    agent: Box::new(|| None),
                    app: Box::new(|| None),
                    cwd: Box::new(|| None),
                },
                Arc::new(DeathReporter::new(|| {})),
            );
            *pane.reader.get_mut().unwrap() = Some(reader);
            bridge
                .data_tx
                .blocking_send(b"\x1b]133;A\x07$ \x1b]133;B\x07".to_vec())
                .unwrap();
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_time()
                .build()
                .unwrap();
            let next = runtime.block_on(async {
                tokio::time::timeout(
                    std::time::Duration::from_millis(if cancelled { 50 } else { 2000 }),
                    commands.recv(),
                )
                .await
            });
            if cancelled {
                assert!(next.is_err(), "user input cancels the queued restore");
            } else {
                assert!(
                    matches!(next, Ok(Some(ChannelCmd::Data(bytes))) if bytes == format!("{command}\r").as_bytes())
                );
            }

            assert!(commands.try_recv().is_err(), "resume is dispatched once");
            drop(bridge.data_tx);
        }
    }

    #[test]
    fn a_window_reattaching_to_an_ssh_pane_learns_it_is_connected() {
        use crate::daemon::protocol::SshPhase;
        let mut st = test_state(true);
        st.ssh_phase = Some(SshPhase::Connected);
        let (tx, rx) = std::sync::mpsc::channel();
        replay_state(&st, &tx);
        drop(tx);
        assert!(
            rx.iter().any(|m| matches!(
                m,
                DaemonMsg::SshStatus {
                    phase: SshPhase::Connected
                }
            )),
            "the replay must carry the connection phase"
        );
    }

    #[test]
    fn a_title_is_kept_until_it_changes_and_a_reset_clears_it() {
        let mut st = test_state(true);
        apply_signals(
            &mut st,
            SniffSignals {
                title: Some("✳ fixing the switcher".into()),
                ..SniffSignals::default()
            },
        );
        assert_eq!(st.osc_title.as_deref(), Some("✳ fixing the switcher"));

        // A read with no title in it leaves the stored one alone.
        apply_signals(&mut st, SniffSignals::default());
        assert_eq!(st.osc_title.as_deref(), Some("✳ fixing the switcher"));

        apply_signals(
            &mut st,
            SniffSignals {
                title: Some(String::new()),
                ..SniffSignals::default()
            },
        );
        assert_eq!(st.osc_title, None, "an empty title clears, not blanks");
    }

    #[test]
    fn sniff_osc133_prompt() {
        let mut s = OscSniffer::new();
        let b = s.feed(b"\x1b]133;B\x07");
        assert!(b.shell.last().unwrap().active);
        assert!(b.shell.last().unwrap().at_prompt);

        let c = s.feed(b"\x1b]133;C\x07");
        assert!(!c.shell.last().unwrap().at_prompt);

        let d = s.feed(b"\x1b]133;D;130\x07");
        assert!(d.shell.last().unwrap().at_prompt);
        assert_eq!(d.shell.last().unwrap().last_exit_code, Some(130));
    }

    #[test]
    fn a_full_command_cycle_in_one_chunk_still_reports_leaving_the_prompt() {
        let mut s = OscSniffer::new();
        s.feed(b"\x1b]133;A\x07\x1b]133;B\x07");

        let sig =
            s.feed(b"\x1b]133;C;echo%20hi\x07hi\r\n\x1b]133;D;0\x07\x1b]133;A\x07\x1b]133;B\x07");
        let states: Vec<bool> = sig.shell.iter().map(|s| s.at_prompt).collect();
        assert_eq!(
            states,
            vec![false, true],
            "the chunk must report leaving the prompt and coming back, not just the end state"
        );
        assert_eq!(sig.shell.last().unwrap().last_exit_code, Some(0));
        assert_eq!(sig.shell.last().unwrap().command, None);
    }

    #[test]
    fn marks_on_the_same_side_of_the_prompt_boundary_fold_into_one_state() {
        let mut s = OscSniffer::new();
        let sig = s.feed(b"\x1b]133;D;3\x07\x1b]133;A\x07\x1b]133;B\x07");
        assert_eq!(sig.shell.len(), 1, "D/A/B is one at-prompt state");
        assert!(sig.shell[0].at_prompt);
        assert_eq!(sig.shell[0].last_exit_code, Some(3));
    }

    #[test]
    fn sniff_osc133_command_capture_drives_agent_detection() {
        let custom = std::collections::HashMap::new();
        let mut s = OscSniffer::new();

        let c = s.feed(b"\x1b]133;C;claude%20--help\x07");
        let shell = c.shell.last().unwrap();
        assert!(!shell.at_prompt);
        assert_eq!(shell.command.as_deref(), Some("claude --help"));
        assert_eq!(
            agent_from_shell_mark(shell, &custom),
            Some((
                crate::core::cli_agent::CLIAgent::Claude,
                vec!["claude".to_string(), "--help".to_string()],
            ))
        );

        let d = s.feed(b"\x1b]133;D;0\x07");
        let shell = d.shell.last().unwrap();
        assert_eq!(shell.command, None);
        assert_eq!(agent_from_shell_mark(shell, &custom), None);

        let c = s.feed(b"\x1b]133;C;git%20status\x07");
        let shell = c.shell.last().unwrap();
        assert_eq!(shell.command.as_deref(), Some("git status"));
        assert_eq!(agent_from_shell_mark(shell, &custom), None);

        let c = s.feed(b"\x1b]133;C\x07");
        assert_eq!(c.shell.last().unwrap().command, None);

        let _ = s.feed(b"\x1b]133;C;codex\x07");
        let a = s.feed(b"\x1b]133;A\x1b]133;B\x07");
        assert_eq!(a.shell.last().unwrap().command.as_deref(), Some("codex"));
        let d = s.feed(b"\x1b]133;D;0\x07");
        assert_eq!(d.shell.last().unwrap().command, None);

        let c = s.feed(b"\x1b]133;C;echo%20a%0Aecho%20b\x07");
        assert_eq!(
            c.shell.last().unwrap().command.as_deref(),
            Some("echo a\necho b")
        );

        let c = s.feed(b"\x1b]133;C;%20%20\x07");
        assert_eq!(c.shell.last().unwrap().command, None);
    }

    #[test]
    fn shell_mark_agent_detection_keeps_launch_argv_for_resume() {
        let custom = std::collections::HashMap::new();
        let mut s = OscSniffer::new();

        let c = s.feed(b"\x1b]133;C;claude%20--dangerously-skip-permissions\x07");
        let (agent, argv) = agent_from_shell_mark(c.shell.last().unwrap(), &custom).unwrap();
        assert_eq!(agent, crate::core::cli_agent::CLIAgent::Claude);
        assert_eq!(
            agent.resume_command("abc-123", Some(&argv)).as_deref(),
            Some("claude --dangerously-skip-permissions --resume abc-123")
        );

        // Case must survive capture: a lowercased path or model name would
        // replay the wrong flags.
        let c = s.feed(b"\x1b]133;C;claude%20--model%20Opus\x07");
        let (agent, argv) = agent_from_shell_mark(c.shell.last().unwrap(), &custom).unwrap();
        assert_eq!(argv, ["claude", "--model", "Opus"]);
        assert_eq!(
            agent.resume_command("abc", Some(&argv)).as_deref(),
            Some("claude --model Opus --resume abc")
        );

        // PowerShell call-operator launches keep working end to end.
        let c = s.feed(b"\x1b]133;C;%26%20%22C%3A%5Ctools%5Cclaude.exe%22%20--continue\x07");
        let (agent, argv) = agent_from_shell_mark(c.shell.last().unwrap(), &custom).unwrap();
        assert_eq!(agent, crate::core::cli_agent::CLIAgent::Claude);
        assert_eq!(argv, [r"C:\tools\claude.exe", "--continue"]);
        assert_eq!(
            agent.resume_command("abc", Some(&argv)).as_deref(),
            Some("claude --resume abc"),
            "stale session flags are dropped, not replayed"
        );
    }

    #[test]
    fn sniff_osc133_stray_marks_do_not_reapply_mark_detection() {
        let mut s = OscSniffer::new();

        let mut prev = ShellState::default();
        let c = s.feed(b"\x1b]133;C;.%5Cdev.ps1\x07").shell.pop().unwrap();
        assert!(shell_mark_capture_changed(&prev, &c));
        assert_eq!(
            agent_from_shell_mark(&c, &std::collections::HashMap::new()),
            None
        );
        prev = c;

        let ab = s.feed(b"\x1b]133;A\x1b]133;B\x07").shell.pop().unwrap();
        assert!(!shell_mark_capture_changed(&prev, &ab));
        prev = ab;

        let d = s.feed(b"\x1b]133;D;0\x07").shell.pop().unwrap();
        assert!(shell_mark_capture_changed(&prev, &d));
    }

    #[test]
    fn sniff_osc133_edit_mode_does_not_emit_prompt_state() {
        let mut s = OscSniffer::new();
        let sig = s.feed(b"\x1b]133;V;1\x07");
        assert!(
            sig.shell.is_empty(),
            "edit-mode metadata must not bump prompt state or prompt sequence"
        );

        let b = s.feed(b"\x1b]133;B\x07");
        assert!(b.shell.last().unwrap().active);
        assert!(b.shell.last().unwrap().at_prompt);
    }

    #[test]
    fn foreground_command_distinguishes_the_shell_from_a_command() {
        assert!(!is_foreground_command(Some(1000), Some(1000)));
        assert!(is_foreground_command(Some(2000), Some(1000)));
        assert!(!is_foreground_command(None, Some(1000)));
        assert!(!is_foreground_command(Some(2000), None));
        assert!(!is_foreground_command(Some(0), Some(1000)));
    }

    #[test]
    fn foreground_program_prompt_marks_do_not_claim_the_prompt() {
        let mut s = OscSniffer::new();
        let mut signals = s.feed(b"\x1b]133;A\x1b]133;B\x07");
        assert!(
            signals.shell.last().unwrap().at_prompt,
            "the raw marks read as at-prompt"
        );

        let ssh_running = is_foreground_command(Some(2000), Some(1000));
        if signals.shell.iter().any(|st| st.at_prompt) && ssh_running {
            for st in signals.shell.iter_mut() {
                st.at_prompt = false;
            }
        }
        assert!(
            !signals.shell.last().unwrap().at_prompt,
            "a foreground program's prompt marks must not engage the local editor"
        );

        let mut local = s.feed(b"\x1b]133;A\x1b]133;B\x07");
        let shell_idle = is_foreground_command(Some(1000), Some(1000));
        if local.shell.iter().any(|st| st.at_prompt) && shell_idle {
            for st in local.shell.iter_mut() {
                st.at_prompt = false;
            }
        }
        assert!(local.shell.last().unwrap().at_prompt);
    }

    #[cfg(windows)]
    fn assert_cmd_prompt_report_survives_its_prompt_helper_child(command_start: bool) {
        struct Chunks {
            chunks: std::vec::IntoIter<Vec<u8>>,
            state: Arc<Mutex<PaneState>>,
            read_count: usize,
        }

        impl Read for Chunks {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                // Start a command after the first prompt is fully reported.
                // Its foreign OSC marks must not rearm the cmd editor.
                if self.read_count == 3 {
                    assert!(
                        !self.state.lock().unwrap().shell.at_prompt,
                        "the batch wrapper must wait while Clink is starting"
                    );
                }
                if self.read_count == 4 {
                    note_agent_input(&mut self.state.lock().unwrap(), b"child\r");
                }
                let Some(chunk) = self.chunks.next() else {
                    return Ok(0);
                };
                self.read_count += 1;
                buf[..chunk.len()].copy_from_slice(&chunk);
                Ok(chunk.len())
            }
        }

        let state = Arc::new(Mutex::new(test_state(true)));
        let (tx, rx) = mpsc::channel();
        state.lock().unwrap().subscriber = Some(tx);
        let mut chunks = vec![
            b"\x1b]133;A\x1b\\".to_vec(),
            b"\x1b]9;9;hitty-cmd;C:\\work\x1b\\".to_vec(),
            b"\x1b]133;B\x1b\\".to_vec(),
            b"\x1b]9;9;hitty-cmd;C:\\work\x1b\\".to_vec(),
            b"\x1b]133;A\x1b]133;B\x07".to_vec(),
            b"\x1b]133;A\x1b]133;B\x07".to_vec(),
            b"\x1b]9;9;hitty-cmd;C:\\next\x1b\\".to_vec(),
        ];
        if command_start {
            chunks.insert(4, b"\x1b]133;C;child\x07".to_vec());
        }
        DaemonPane::spawn_reader(
            state.clone(),
            Arc::new(AtomicBool::new(false)),
            Arc::new(OutputGate::new()),
            Box::new(Chunks {
                chunks: chunks.into_iter(),
                state: state.clone(),
                read_count: 0,
            }),
            null_writer(),
            StartupQuery::new(false),
            // Windows only probes cmd's children until OSC 133 C arrives.
            |reports_command_start| !reports_command_start,
            ForegroundProbes {
                remote: Box::new(|| None),
                agent: Box::new(|| None),
                app: Box::new(|| None),
                cwd: Box::new(|| None),
            },
            Arc::new(DeathReporter::new(|| {})),
        )
        .join()
        .unwrap();

        assert!(
            state.lock().unwrap().shell.at_prompt,
            "a cmd prompt must stay editable while its own helper exits"
        );
        let mut first_prompt = false;
        let mut child_busy = false;
        let mut cmd_resumed = false;
        for msg in rx.try_iter() {
            match msg {
                DaemonMsg::Prompt {
                    active: true,
                    at_prompt: true,
                    ..
                } if child_busy && !cmd_resumed => {
                    panic!("a foreground command must not claim cmd's prompt");
                }
                DaemonMsg::Prompt {
                    active: true,
                    at_prompt: true,
                    ..
                } => first_prompt = true,
                DaemonMsg::Prompt {
                    active: true,
                    at_prompt: false,
                    ..
                } if first_prompt => child_busy = true,
                DaemonMsg::Cwd(path) if path == PathBuf::from(r"C:\next") => {
                    cmd_resumed = true;
                }
                _ => {}
            }
        }
        assert!(first_prompt && child_busy && cmd_resumed);
    }

    #[cfg(windows)]
    #[test]
    fn a_cmd_prompt_report_survives_its_prompt_helper_child() {
        assert_cmd_prompt_report_survives_its_prompt_helper_child(false);
    }

    #[cfg(windows)]
    #[test]
    fn a_clink_command_start_keeps_nested_prompt_marks_disarmed() {
        assert_cmd_prompt_report_survives_its_prompt_helper_child(true);
    }

    #[cfg(windows)]
    #[test]
    fn a_queued_clink_command_keeps_nested_prompt_marks_disarmed() {
        struct Chunks {
            chunks: std::vec::IntoIter<(Vec<u8>, bool)>,
            state: Arc<Mutex<PaneState>>,
            expected_prompt: Option<bool>,
            submitted: bool,
        }

        impl Read for Chunks {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                let mut state = self.state.lock().unwrap();
                if let Some(expected) = self.expected_prompt {
                    assert_eq!(
                        state.shell.at_prompt, expected,
                        "queued command output must not acquire the inline editor"
                    );
                    if !self.submitted {
                        note_agent_input(&mut state, b"first\rsecond\r");
                        self.submitted = true;
                    }
                }
                let Some((chunk, at_prompt)) = self.chunks.next() else {
                    return Ok(0);
                };
                self.expected_prompt = Some(at_prompt);
                buf[..chunk.len()].copy_from_slice(&chunk);
                Ok(chunk.len())
            }
        }

        for (command_start, coalesced) in
            [(true, false), (true, true), (false, false), (false, true)]
        {
            let prompt = b"\x1b]9;9;hitty-cmd;C:\\work\x1b\\";
            let nested_prompt = b"\x1b]133;A\x07\x1b]133;B\x07";
            let start = if command_start {
                b"\x1b]133;C;second\x07".as_slice()
            } else {
                nested_prompt.as_slice()
            };
            let mut chunks = vec![(prompt.to_vec(), true), (start.to_vec(), false)];
            if coalesced {
                chunks.push(([prompt.as_slice(), start].concat(), false));
            } else {
                chunks.push((prompt.to_vec(), true));
                chunks.push((start.to_vec(), false));
            }
            chunks.extend([
                (nested_prompt.to_vec(), false),
                (
                    [b"\x1b]133;D;0\x07".as_slice(), prompt.as_slice()].concat(),
                    true,
                ),
            ]);
            let state = Arc::new(Mutex::new(test_state(true)));
            DaemonPane::spawn_reader(
                state.clone(),
                Arc::new(AtomicBool::new(false)),
                Arc::new(OutputGate::new()),
                Box::new(Chunks {
                    chunks: chunks.into_iter(),
                    state,
                    expected_prompt: None,
                    submitted: false,
                }),
                null_writer(),
                StartupQuery::new(false),
                |reports_command_start| !reports_command_start,
                ForegroundProbes {
                    remote: Box::new(|| None),
                    agent: Box::new(|| None),
                    app: Box::new(|| None),
                    cwd: Box::new(|| None),
                },
                Arc::new(DeathReporter::new(|| {})),
            )
            .join()
            .unwrap();
        }
    }

    #[test]
    fn sniff_resyncs_on_new_osc_after_an_unterminated_one() {
        let mut s = OscSniffer::new();
        let sig = s.feed(b"\x1b]133;A\x1b]133;B\x07");
        assert!(
            sig.shell.last().is_some_and(|sh| sh.at_prompt),
            "OSC 133;B after an unterminated 133;A was dropped (no resync on `]`)"
        );

        let mut s = OscSniffer::new();
        let sig = s.feed(b"\x1b]7;file://host/dropped\x1b]7;file://host/kept\x07");
        assert_eq!(sig.cwd, Some(PathBuf::from("/kept")));
    }

    #[test]
    fn at_prompt_covers_prompt_draw_gap_across_chunks() {
        let mut s = OscSniffer::new();

        assert!(!s.feed(b"\x1b]133;C\x07").shell.last().unwrap().at_prompt);

        let d = s.feed(b"\x1b]133;D;0\x07");
        assert!(
            d.shell.last().unwrap().at_prompt,
            "D should mark us back at the prompt before the prompt text is drawn"
        );

        let chunk = s.feed(
            b"\x1b]133;A\x07\x1b]7;file://host/repo/hitty\x07\r\nhitty git:(main) \xe2\x9e\x9c ",
        );
        assert!(
            chunk.shell.last().unwrap().at_prompt,
            "prompt visible but at_prompt=false — the mis-routing window is still open"
        );

        assert!(s.feed(b"\x1b]133;B\x07").shell.last().unwrap().at_prompt);
    }

    #[test]
    fn pty_size_clamps_and_computes_pixels() {
        let ps = pty_size(WinSize {
            cols: 80,
            rows: 24,
            cell_w: 8,
            cell_h: 17,
        });
        assert_eq!(ps.rows, 24);
        assert_eq!(ps.cols, 80);
        assert_eq!(ps.pixel_width, 80 * 8);
        assert_eq!(ps.pixel_height, 24 * 17);

        let z = pty_size(WinSize {
            cols: 0,
            rows: 0,
            cell_w: 0,
            cell_h: 0,
        });
        assert_eq!(z.rows, 1);
        assert_eq!(z.cols, 1);
        assert_eq!(z.pixel_width, 0);
        assert_eq!(z.pixel_height, 0);

        let big = pty_size(WinSize {
            cols: u16::MAX,
            rows: u16::MAX,
            cell_w: u16::MAX,
            cell_h: u16::MAX,
        });
        assert_eq!(big.pixel_width, u16::MAX);
        assert_eq!(big.pixel_height, u16::MAX);
    }

    #[test]
    fn parse_osc7_forms_and_rejections() {
        assert_eq!(
            parse_osc7(b"7;file://host/Users/me/dev"),
            Some(PathBuf::from("/Users/me/dev"))
        );
        assert_eq!(parse_osc7(b"7;file:///etc"), Some(PathBuf::from("/etc")));
        assert_eq!(parse_osc7(b"7;/var/log"), Some(PathBuf::from("/var/log")));
        assert_eq!(
            parse_osc7(b"7;file://host/a%20b"),
            Some(PathBuf::from("/a b"))
        );
        assert_eq!(
            parse_osc7(b"7;file://host/%E4%B8%AD%E6%96%87"),
            Some(PathBuf::from("/中文"))
        );
        assert_eq!(
            parse_osc7(b"7;file://host/tmp/a%2520b"),
            Some(PathBuf::from("/tmp/a%20b"))
        );
        assert!(parse_osc7(b"8;file://host/x").is_none());
        assert!(parse_osc7(b"7;file://host").is_none());
        assert!(parse_osc7(b"7;relative/path").is_none());
        assert!(parse_osc7(b"7;file://host").is_none());
    }

    #[test]
    fn parse_osc9_cwd_takes_the_windows_path_literally() {
        assert_eq!(
            parse_osc9_cwd(br"9;9;C:\Users\me\dev"),
            Some(PathBuf::from(r"C:\Users\me\dev"))
        );
        assert_eq!(
            parse_osc9_cwd(br"9;9;\\server\share"),
            Some(PathBuf::from(r"\\server\share"))
        );
        assert_eq!(
            parse_osc9_cwd(br#"9;9;"C:\Program Files\repo""#),
            Some(PathBuf::from(r"C:\Program Files\repo")),
            "ConEmu and Windows' examples quote the reported path"
        );
        assert!(parse_osc9_cwd(b"9;9;").is_none());
        assert!(parse_osc9_cwd(b"9;4;not-cwd").is_none());
        assert!(parse_osc9_cwd(b"7;file://host/x").is_none());
    }

    #[test]
    fn sniff_osc9_cwd_from_cmd_prompt() {
        let mut s = OscSniffer::new();
        let st = s.feed(b"\x1b]133;A\x1b\\\x1b]9;9;hitty-cmd;C:\\work\x1b\\\x1b]133;B\x1b\\");
        assert_eq!(st.cwd, Some(PathBuf::from(r"C:\work")));
        assert!(st.shell.last().unwrap().at_prompt);
        assert!(st.shell.last().unwrap().active);
    }

    #[test]
    fn generic_osc9_cwd_does_not_arm_a_prompt_or_reset_a_tui() {
        let mut s = OscSniffer::new();
        let st = s.feed(b"\x1b]9;9;C:\\work\x1b\\");
        assert_eq!(st.cwd, Some(PathBuf::from(r"C:\work")));
        assert!(
            st.shell.is_empty(),
            "a generic cwd report from a foreground TUI must not emit Prompt"
        );
    }

    #[test]
    fn marked_osc9_cwd_alone_arms_a_clink_prompt() {
        let mut s = OscSniffer::new();
        let st = s.feed(b"\x1b]9;9;hitty-cmd;C:\\work\x1b\\");
        assert_eq!(st.cwd, Some(PathBuf::from(r"C:\work")));
        assert_eq!(st.shell.len(), 1);
        assert!(st.shell[0].active);
        assert!(st.shell[0].at_prompt);
    }

    /// A bare cmd pane reports no C at all, so the Windows fallback is what
    /// keeps its editor off a running program's input line. Driven against a
    /// real cmd rather than this test process, whose own children come and go
    /// as the rest of the suite runs.
    #[cfg(windows)]
    #[test]
    fn windows_falls_back_to_the_process_tree_when_the_shell_reports_no_c() {
        use std::io::Write;

        let comspec =
            std::env::var("ComSpec").unwrap_or_else(|_| r"C:\Windows\System32\cmd.exe".into());
        let mut shell = std::process::Command::new(&comspec)
            .args(["/D", "/K"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("spawn a cmd to stand in for the pane's shell");
        let pid = shell.id();
        let master = Mutex::new(None);

        assert!(
            !foreground_command_running(&master, Some(pid), false),
            "a cmd sitting at its prompt is not running a command"
        );

        let mut stdin = shell.stdin.take().expect("piped stdin");
        // A command with a child of its own that outlives the assertion.
        writeln!(stdin, "ping -n 30 127.0.0.1 > nul").expect("submit");
        stdin.flush().expect("flush");

        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while !foreground_command_running(&master, Some(pid), false)
            && std::time::Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(
            foreground_command_running(&master, Some(pid), false),
            "a cmd running a command must read as busy, or hitty's editor \
             draws over whatever took the line"
        );
        // A shell that reports C is trusted instead: the same live child must
        // not read as a running command, because a prompt's own helpers
        // (Cmder shells out to `git`) would otherwise disarm the editor.
        assert!(!foreground_command_running(&master, Some(pid), true));

        for descendant in
            crate::daemon::winproc::descendants(&crate::daemon::winproc::snapshot(), pid)
        {
            crate::daemon::winproc::terminate(descendant);
        }
        let _ = shell.kill();
        let _ = shell.wait();
    }

    /// prompt" for the whole run, because cmd reports no C and the batch hook
    /// says so out loud. Clink can report one, and the prompt's own OSC 9;9 is
    /// what ends the cycle — cmd has no D either.
    #[test]
    fn clink_command_start_leaves_the_prompt_until_the_next_report() {
        let mut s = OscSniffer::new();
        assert!(!s.reports_command_start());

        s.feed(b"\x1b]9;9;hitty-cmd;C:\\work\x1b\\");
        assert!(s.shell.at_prompt, "the prompt arms the editor");

        let submitted = s.feed(b"\x1b]133;C;codex --yolo\x1b\\");
        assert!(
            !submitted.shell.last().unwrap().at_prompt,
            "a full-screen agent must own its own input line"
        );
        assert_eq!(
            submitted.shell.last().unwrap().command.as_deref(),
            Some("codex --yolo")
        );
        assert!(
            s.reports_command_start(),
            "a shell that reports C needs no process-tree fallback"
        );

        // Whatever the agent writes while it runs must not re-arm the editor.
        let running = s.feed(b"\x1b]9;9;C:\\work\x1b\\some output\r\n");
        assert!(running.shell.is_empty());
        assert!(!s.shell.at_prompt);

        let back = s.feed(b"\x1b]9;9;hitty-cmd;C:\\work\x1b\\");
        assert!(back.shell.last().unwrap().at_prompt);
        assert_eq!(
            back.shell.last().unwrap().command,
            None,
            "the prompt ends the cycle, so the pane stops running that agent"
        );
    }

    #[test]
    fn strip_uri_drive_slash_only_unwraps_drive_paths() {
        assert_eq!(strip_uri_drive_slash("/C:/Users/foo"), "C:/Users/foo");
        assert_eq!(strip_uri_drive_slash("/d:/x"), "d:/x");
        assert_eq!(strip_uri_drive_slash("/home/me/dev"), "/home/me/dev");
        assert_eq!(strip_uri_drive_slash("//host/share"), "//host/share");
        assert_eq!(strip_uri_drive_slash("C:/already"), "C:/already");
        assert_eq!(strip_uri_drive_slash("/"), "/");
    }

    #[test]
    fn percent_decode_handles_escapes_and_garbage() {
        assert_eq!(percent_decode(b"a%20b"), b"a b");
        assert_eq!(percent_decode(b"%2F"), b"/");
        assert_eq!(percent_decode(b"%2f"), b"/");
        assert_eq!(percent_decode(b"%GG"), b"%GG");
        assert_eq!(percent_decode(b"x%2"), b"x%2");
        assert_eq!(percent_decode(b"plain"), b"plain");
    }

    #[test]
    fn osc133_exit_code_parsing() {
        let mut s = OscSniffer::new();
        let d = s.feed(b"\x1b]133;D\x07");
        assert!(d.shell.last().unwrap().at_prompt);
        assert_eq!(d.shell.last().unwrap().last_exit_code, None);

        let d = s.feed(b"\x1b]133;D;oops\x07");
        assert_eq!(d.shell.last().unwrap().last_exit_code, None);

        let d = s.feed(b"\x1b]133;D;-1\x07");
        assert_eq!(d.shell.last().unwrap().last_exit_code, Some(-1));
    }

    /// A discard writer for `spawn_reader` tests that don't inspect the PTY
    /// write-back path (graphics query replies).
    fn null_writer() -> Arc<Mutex<Box<dyn Write + Send>>> {
        Arc::new(Mutex::new(Box::new(std::io::sink())))
    }

    fn test_state(alive: bool) -> PaneState {
        PaneState {
            id: 0,
            ring: ReplayRing::new(ws(80, 24)),
            subscriber: None,
            subscriber_epoch: 0,
            observers: Vec::new(),
            observer_seq: 0,
            shell_spec: None,
            cwd: None,
            pre_ssh_cwd: None,
            osc_title: None,
            shell: ShellState::default(),
            ssh_phase: None,
            managed_ssh: None,
            pending_ssh_resume: None,
            remote: None,
            agent: None,
            foreground_app: None,
            core_report: None,
            agent_input_suspended: false,
            agent_session: None,
            last_agent_activity: None,
            last_terminal_activity_ms: None,
            agent_reply: None,
            agent_turns: 0,
            requests: Default::default(),
            agent_argv: None,
            ended_agent: None,
            command_input: CommandInput::default(),
            alive,
            exit_code: None,
        }
    }

    fn before_registration() -> (
        tempfile::TempDir,
        Arc<crate::core::machine::MachineStore>,
        crate::core::machine::Workspace,
        PaneState,
    ) {
        use crate::core::machine::{MACHINE_FILE, MachineStore};

        let dir = tempfile::tempdir().unwrap();
        let store = MachineStore::open(dir.path().join(MACHINE_FILE));
        let ws = store.workspace_create(None, None, None).unwrap();
        let mut state = test_state(true);
        state.id = 7;
        (dir, store, ws, state)
    }

    #[test]
    fn a_hook_before_registration_survives_a_blank_shell_seed() {
        use crate::core::cli_agent::{AgentSessionState, CLIAgent};
        use crate::core::machine::{MachineStore, PaneSeed};

        let (_dir, store, ws, mut state) = before_registration();
        state.agent = Some(CLIAgent::QoderCLI);
        state.agent_session = Some(AgentSessionState {
            session_id: Some("early".into()),
            ..Default::default()
        });
        catch_up_agent(&state, &store);
        store
            .tab_create(ws.id, None, PaneSeed::bare(state.id), None, None)
            .unwrap();
        catch_up_agent(&state, &store);
        state.agent_session.as_mut().unwrap().session_id = Some("other".into());
        catch_up_agent(&state, &store);
        let saved = MachineStore::open(store.path())
            .pane(state.id)
            .unwrap()
            .agent
            .unwrap();
        assert_eq!(saved.session_id.as_deref(), Some("early"));
    }

    #[test]
    fn early_probes_recognize_plain_and_kitty_enter() {
        for bytes in [b"\r".as_slice(), b"prompt\n", b"\x1b[13u", b"text\x1b[13u"] {
            assert!(contains_enter(bytes));
        }
        for bytes in [b"hello".as_slice(), b"\x1b[13;2u", b"\x1b[13~", b"\x1b[27u"] {
            assert!(!contains_enter(bytes));
        }
    }

    #[test]
    fn a_submit_during_the_last_probe_rearms_the_same_worker() {
        let probes = SubmissionProbes::default();
        assert!(probes.request());
        for _ in 0..5 {
            assert!(probes.wait_for_probe());
        }
        assert!(!probes.request(), "the current worker still owns the pane");
        for _ in 0..5 {
            assert!(probes.wait_for_probe());
        }
        assert!(!probes.wait_for_probe());
        assert!(probes.request(), "a later submit can start a new worker");
    }

    #[test]
    fn early_probes_include_history_switches_but_exclude_ineligible_panes() {
        use crate::core::cli_agent::{AgentSessionState, CLIAgent};
        for agent in CLIAgent::ALL {
            let mut state = test_state(true);
            state.agent = Some(agent);
            let supported = matches!(
                agent,
                CLIAgent::Codex | CLIAgent::QoderCLI | CLIAgent::QoderCLICn
            );
            assert_eq!(state.probe_eligible_agent(), supported.then_some(agent));
            state.agent_session = Some(AgentSessionState {
                session_id: Some("known".into()),
                ..Default::default()
            });
            assert_eq!(state.probe_eligible_agent(), supported.then_some(agent));
            state.remote = Some(RemoteContext {
                kind: RemoteKind::Ssh,
                argv: vec![],
                target: "example".into(),
            });
            assert!(state.probe_eligible_agent().is_none());
            state.remote = None;
            state.shell.active = true;
            state.shell.at_prompt = true;
            assert!(state.probe_eligible_agent().is_none());
        }
    }

    #[test]
    fn a_first_turn_before_registration_consumes_the_matching_untouched_launch() {
        use crate::core::cli_agent::{AgentSessionState, CLIAgent, command_argv};
        use crate::core::machine::{MachineStore, PaneSeed};

        let (_dir, store, ws, mut state) = before_registration();
        state.agent = Some(CLIAgent::Claude);
        state.agent_session = Some(AgentSessionState {
            session_id: Some("same".into()),
            unstarted: true,
            ..Default::default()
        });
        let mut seed = PaneSeed::bare(state.id);
        seed.agent = observed_facts(&state).agent;
        let argv = command_argv("claude --model opus");
        seed.agent.as_mut().unwrap().launch_argv = Some(argv.clone());
        let mut sniffer = OscSniffer::new();
        apply_signals(&mut state, sniffer.feed(
            b"\x1b]777;notify;hitty://cli-agent;{\"agent\":\"claude\",\"event\":\"prompt-submit\",\"session_id\":\"same\"}\x07"
        ));
        assert!(!state.agent_session.as_ref().unwrap().unstarted);
        store.tab_create(ws.id, None, seed, None, None).unwrap();
        catch_up_agent(&state, &store);
        state.agent_session.as_mut().unwrap().unstarted = true;
        catch_up_agent(&state, &store);
        let saved = MachineStore::open(store.path())
            .pane(state.id)
            .unwrap()
            .agent
            .unwrap();
        assert!(!saved.unstarted);
        assert_eq!(saved.session_id.as_deref(), Some("same"));
        assert_eq!(saved.launch_argv, Some(argv));
    }

    #[test]
    fn unstarted_agent_survives_replies_but_not_user_input() {
        use crate::core::cli_agent::{CLIAgent, command_argv};
        for agent in CLIAgent::ALL {
            let program = match agent {
                CLIAgent::Cursor => "cursor-agent",
                CLIAgent::Antigravity => "agy",
                _ => agent.slug(),
            };
            for input in [
                b"hello".as_slice(),
                b"/resume\r",
                b"\x1b[B\r",
                b"\x1b[<0;4;5M",
            ] {
                let mut state = test_state(true);
                let mut sniffer = OscSniffer::new();
                apply_signals(&mut state, sniffer.feed(b"\x1b]133;A\x07"));
                note_agent_input(&mut state, format!("{program}\r").as_bytes());
                apply_signals(
                    &mut state,
                    sniffer.feed(format!("\x1b]133;C;{program}\x07").as_bytes()),
                );
                apply_agent(&mut state, Some((agent, command_argv(program))));
                assert!(observed_facts(&state).agent.unwrap().unstarted, "{agent:?}");
                for reply in [
                    b"\x1b[?62;c".as_slice(),
                    b"\x1b[24;1R",
                    b"\x1b[?0u",
                    b"\x1b]11;rgb:0000/0000/0000\x1b\\",
                    b"\x1b[I\x1b[O",
                ] {
                    note_agent_input(&mut state, reply);
                    assert!(
                        observed_facts(&state).agent.unwrap().unstarted,
                        "{agent:?}: {reply:?}"
                    );
                }
                note_agent_input(&mut state, input);
                apply_agent(&mut state, Some((agent, command_argv(program))));
                assert!(
                    !observed_facts(&state).agent.unwrap().unstarted,
                    "a repeated process probe must not rearm {agent:?}"
                );
            }
        }
    }

    #[test]
    fn session_start_keeps_an_untouched_launch_until_conversation_activity() {
        use crate::core::cli_agent::{AgentEvent, AgentEventKind, CLIAgent, command_argv};
        for agent in CLIAgent::ALL {
            let program = match agent {
                CLIAgent::Cursor => "cursor-agent",
                CLIAgent::Antigravity => "agy",
                _ => agent.slug(),
            };
            let mut state = test_state(true);
            let mut sniffer = OscSniffer::new();
            apply_signals(&mut state, sniffer.feed(b"\x1b]133;A\x07"));
            apply_signals(
                &mut state,
                sniffer.feed(format!("\x1b]133;C;{program}\x07").as_bytes()),
            );
            apply_agent(&mut state, Some((agent, command_argv(program))));
            assert!(observed_facts(&state).agent.unwrap().unstarted);
            apply_agent_signals(
                &mut state,
                vec![AgentEvent {
                    agent: Some(agent),
                    kind: AgentEventKind::SessionStart,
                    session_id: Some("reported-session".into()),
                    cwd: None,
                    message: None,
                    prompt: None,
                    source: None,
                    reply: None,
                    turn_id: None,
                    reply_error: None,
                }],
                None,
            );
            apply_agent(&mut state, Some((agent, command_argv(program))));
            let saved = observed_facts(&state).agent.unwrap();
            assert!(
                saved.unstarted,
                "{agent:?}: assigning a SessionStart id does not create conversation history"
            );
            assert_eq!(saved.session_id.as_deref(), Some("reported-session"));
            apply_agent_signals(
                &mut state,
                vec![AgentEvent {
                    agent: Some(agent),
                    kind: AgentEventKind::PromptSubmit,
                    session_id: Some("reported-session".into()),
                    cwd: None,
                    message: None,
                    prompt: Some("hello".into()),
                    source: None,
                    reply: None,
                    turn_id: None,
                    reply_error: None,
                }],
                None,
            );
            let saved = observed_facts(&state).agent.unwrap();
            assert!(
                !saved.unstarted,
                "{agent:?}: a submitted message starts the conversation"
            );
            assert_eq!(saved.session_id.as_deref(), Some("reported-session"));
        }
    }

    #[test]
    fn buffered_input_and_old_records_are_not_assumed_empty() {
        use crate::core::cli_agent::{CLIAgent, command_argv};
        for queued in [b"codex\rhello\r".as_slice(), b"codex\r"] {
            let mut state = test_state(true);
            let mut sniffer = OscSniffer::new();
            apply_signals(&mut state, sniffer.feed(b"\x1b]133;A\x07"));
            note_agent_input(&mut state, queued);
            if queued == b"codex\r" {
                note_agent_input(&mut state, b"hello\r");
            }
            apply_signals(&mut state, sniffer.feed(b"\x1b]133;C;codex\x07"));
            apply_agent(&mut state, Some((CLIAgent::Codex, command_argv("codex"))));
            assert!(!observed_facts(&state).agent.unwrap().unstarted);
        }
        let old: crate::core::machine::AgentFacts = serde_json::from_str(
            r#"{"agent":"Codex","session_id":null,"launch_argv":["codex","--yolo"]}"#,
        )
        .unwrap();
        assert!(
            !old.unstarted,
            "absence of an id does not prove an empty conversation"
        );
    }

    #[test]
    fn observed_facts_prefer_the_sessions_argv_and_carry_its_status() {
        use crate::core::cli_agent::{AgentSessionState, AgentStatus, CLIAgent};

        let mut st = test_state(true);
        assert_eq!(
            observed_facts(&st),
            ObservedFacts {
                cwd: None,
                osc_title: None,
                agent: None,
                last_agent_activity: None,
                last_terminal_activity_ms: None,
                shell: None,
            }
        );

        st.cwd = Some(PathBuf::from("/work/api"));
        st.agent = Some(CLIAgent::Claude);
        st.agent_argv = Some(vec!["claude".into()]);
        st.agent_session = Some(AgentSessionState {
            status: AgentStatus::Working,
            session_id: Some("sess-1".into()),
            launch_argv: Some(vec!["claude".into(), "--model".into(), "opus".into()]),
            ..Default::default()
        });

        let facts = observed_facts(&st);
        assert_eq!(facts.cwd.as_deref(), Some("/work/api"));
        let agent = facts.agent.expect("an agent in the foreground is a fact");
        assert_eq!(agent.agent, CLIAgent::Claude);
        assert_eq!(agent.session_id.as_deref(), Some("sess-1"));
        assert_eq!(
            agent.launch_argv.as_deref(),
            Some(&["claude".to_string(), "--model".into(), "opus".into()][..]),
            "the session's own argv outranks the identity poll's capture"
        );
        assert_eq!(agent.status, Some(AgentStatus::Working));

        st.agent_session = None;
        let facts = observed_facts(&st);
        assert_eq!(
            facts.agent.unwrap().launch_argv.as_deref(),
            Some(&["claude".to_string()][..])
        );
    }

    #[test]
    fn shell_startup_does_not_erase_a_seeded_resume_identity() {
        use crate::core::cli_agent::CLIAgent;
        use crate::core::machine::{
            AgentFacts, MACHINE_FILE, MachineStore, OBSERVE_SLOT, PaneSeed, publish_observations,
            withdraw_observations,
        };

        let _slot = OBSERVE_SLOT.lock().unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::TempDir::new().unwrap();
        let store = MachineStore::open(dir.path().join(MACHINE_FILE));
        let workspace = store.workspace_create(None, None, None).unwrap();
        let expected = AgentFacts {
            agent: CLIAgent::Codex,
            session_id: Some("0199c3f2-1b0e-7c3a-9f21-6d4b8e2a5c17".into()),
            launch_argv: None,
            restore_pending: false,
            unstarted: false,
            status: None,
        };
        let mut seed = PaneSeed::bare(1);
        seed.agent = Some(expected.clone());
        store
            .tab_create(workspace.id, None, seed, None, None)
            .unwrap();
        for detected in [None, Some((CLIAgent::Codex, Vec::new()))] {
            publish_observations(&store);
            let mut state = test_state(true);
            state.id = 1;
            DaemonPane::spawn_reader(
                Arc::new(Mutex::new(state)),
                Arc::new(AtomicBool::new(false)),
                Arc::new(OutputGate::new()),
                Box::new(std::io::Cursor::new(
                    b"\x1b]0;shell starting\x07\x1b]133;A\x07".to_vec(),
                )),
                null_writer(),
                StartupQuery::new(false),
                |_| false,
                ForegroundProbes {
                    remote: Box::new(|| None),
                    agent: Box::new(move || Some(detected.clone())),
                    app: Box::new(|| None),
                    cwd: Box::new(|| None),
                },
                Arc::new(DeathReporter::new(|| {})),
            )
            .join()
            .unwrap();
            withdraw_observations();
            let saved = store.pane(1).unwrap();
            assert_eq!(saved.osc_title.as_deref(), Some("shell starting"));
            assert_eq!(
                saved.agent,
                Some(expected.clone()),
                "a title or identity-only report must not erase the queued resume"
            );
        }
    }

    #[test]
    fn an_inferred_resume_id_follows_the_observed_command() {
        use crate::core::cli_agent::{CLIAgent, command_argv};

        let id = "0199c3f2-1b0e-7c3a-9f21-6d4b8e2a5c17";
        for command in [
            format!("codex fork {id}"),
            "codex resume --last".into(),
            "codex".into(),
        ] {
            let mut state = test_state(true);
            apply_agent(
                &mut state,
                Some((CLIAgent::Codex, command_argv(&format!("codex resume {id}")))),
            );
            apply_agent(&mut state, Some((CLIAgent::Codex, Vec::new())));
            assert_eq!(
                state.agent_session.as_ref().unwrap().session_id.as_deref(),
                Some(id),
                "Windows identity-only probes must not erase the captured command"
            );
            apply_agent(&mut state, Some((CLIAgent::Codex, command_argv(&command))));
            assert!(
                state
                    .agent_session
                    .as_ref()
                    .and_then(|s| s.session_id.as_ref())
                    .is_none(),
                "the new command {command} has not reported its own id"
            );
        }
    }

    #[test]
    fn resumed_session_identity_yields_to_hooks_and_clears_on_exit() {
        use crate::core::cli_agent::{AgentStatus, CLIAgent, command_argv};

        let mut state = test_state(true);
        let resumed = "0199c3f2-1b0e-7c3a-9f21-6d4b8e2a5c17";
        apply_agent(
            &mut state,
            Some((
                CLIAgent::Codex,
                command_argv(&format!("codex resume {resumed} --yolo")),
            )),
        );
        let session = state.agent_session.as_ref().unwrap();
        assert_eq!(session.session_id.as_deref(), Some(resumed));
        assert_eq!(session.status, AgentStatus::Idle);
        assert!(
            !session.rich,
            "launch metadata does not claim that hooks are installed"
        );

        let mut sniffer = OscSniffer::new();
        apply_signals(
            &mut state,
            sniffer.feed(
                concat!(
                    "\x1b]777;notify;hitty://cli-agent;",
                    r#"{"agent":"codex","event":"session-start","session_id":"new-session","source":"clear"}"#,
                    "\x07",
                )
                .as_bytes(),
            ),
        );
        apply_agent(
            &mut state,
            Some((
                CLIAgent::Codex,
                command_argv(&format!(r"C:\Tools\codex.exe resume {resumed} --yolo")),
            )),
        );
        assert_eq!(
            state.agent_session.as_ref().unwrap().session_id.as_deref(),
            Some("new-session"),
            "a later process probe must not replace the hook's new id"
        );

        apply_agent(&mut state, None);
        assert!(observed_facts(&state).agent.is_none());
        assert!(state.agent_session.is_none());
        for command in [
            format!("codex fork {resumed}"),
            "codex resume --last".into(),
            "codex --yolo".into(),
        ] {
            apply_agent(&mut state, Some((CLIAgent::Codex, command_argv(&command))));
            assert!(
                state.agent_session.is_none(),
                "{command} must wait for its own hook id"
            );
            apply_agent(&mut state, None);
        }
    }

    #[test]
    fn resumed_agents_survive_two_replacements_without_another_hook() {
        use crate::core::cli_agent::{CLIAgent, command_argv};
        use crate::core::machine::{
            AgentFacts, MACHINE_FILE, MachineStore, OBSERVE_SLOT, PaneSeed, publish_observations,
            withdraw_observations,
        };

        let _slot = OBSERVE_SLOT.lock().unwrap_or_else(|e| e.into_inner());
        let session_id = "0199c3f2-1b0e-7c3a-9f21-6d4b8e2a5c17";
        for agent in CLIAgent::ALL {
            let launch = match agent {
                CLIAgent::Aider => continue,
                CLIAgent::Codex => "codex --yolo".to_string(),
                CLIAgent::Claude => "claude --dangerously-skip-permissions".to_string(),
                _ => agent.resume_command(session_id, None).unwrap(),
            };
            let dir = tempfile::TempDir::new().unwrap();
            let path = dir.path().join(MACHINE_FILE);
            let mut store = MachineStore::open(path.clone());
            let workspace = store.workspace_create(None, None, None).unwrap();
            let mut seed = PaneSeed::bare(1);
            seed.agent = Some(AgentFacts {
                agent,
                session_id: Some(session_id.into()),
                launch_argv: Some(command_argv(&launch)),
                restore_pending: false,
                unstarted: false,
                status: None,
            });
            store
                .tab_create(workspace.id, None, seed, None, None)
                .unwrap();
            let expected = agent
                .resume_command(session_id, Some(&command_argv(&launch)))
                .unwrap();

            for pane in 2..=3 {
                let saved = store.pane(pane - 1).unwrap().agent.unwrap();
                let command = saved
                    .agent
                    .resume_command(
                        saved
                            .session_id
                            .as_deref()
                            .expect("the previous restore kept its id"),
                        saved.launch_argv.as_deref(),
                    )
                    .unwrap();
                assert_eq!(command, expected);
                let mut seed = PaneSeed::bare(pane);
                if !matches!(agent, CLIAgent::Codex | CLIAgent::Claude) {
                    // All resumable agents must retain the id the window saved.
                    // Codex/Claude additionally recover it from argv alone.
                    seed.agent = Some(saved);
                }
                store
                    .pane_replace(workspace.id, pane - 1, seed, None)
                    .unwrap();
                publish_observations(&store);

                let mut state = test_state(true);
                state.id = pane;
                let argv = command_argv(&command);
                // Process detection sees the resumed command before any hook.
                // The reader must write its identity through to machine.json.
                DaemonPane::spawn_reader(
                    Arc::new(Mutex::new(state)),
                    Arc::new(AtomicBool::new(false)),
                    Arc::new(OutputGate::new()),
                    Box::new(std::io::Cursor::new(b"agent ready".to_vec())),
                    null_writer(),
                    StartupQuery::new(false),
                    |_| true,
                    ForegroundProbes {
                        remote: Box::new(|| None),
                        agent: Box::new(move || Some(Some((agent, argv.clone())))),
                        app: Box::new(|| None),
                        cwd: Box::new(|| None),
                    },
                    Arc::new(DeathReporter::new(|| {})),
                )
                .join()
                .unwrap();
                withdraw_observations();
                store.flush();
                store = MachineStore::open(path.clone());
                let restored = store.pane(pane).unwrap().agent.unwrap();
                assert_eq!(
                    restored.session_id.as_deref(),
                    Some(session_id),
                    "{agent:?} lost its id after replacement {pane}, before any new hook"
                );
            }
        }
    }

    #[test]
    fn a_pane_killed_with_its_agent_keeps_the_facts_a_resume_needs() {
        use crate::core::cli_agent::{AgentSessionState, CLIAgent};
        use crate::core::machine::{
            AgentFacts, MACHINE_FILE, MachineStore, OBSERVE_SLOT, PaneSeed, publish_observations,
            withdraw_observations,
        };

        const PANE: u64 = 77;
        let _slot = OBSERVE_SLOT.lock().unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::TempDir::new().unwrap();
        let store = MachineStore::open(dir.path().join(MACHINE_FILE));
        let ws = store.workspace_create(None, None, None).unwrap();
        store
            .tab_create(
                ws.id,
                None,
                PaneSeed {
                    pane: PANE,
                    cwd: Some("/work/api".to_string()),
                    ssh_spec: None,
                    agent: Some(AgentFacts {
                        agent: CLIAgent::Claude,
                        session_id: Some("sess-1".to_string()),
                        launch_argv: Some(vec!["claude".to_string()]),
                        restore_pending: false,
                        unstarted: false,
                        status: None,
                    }),
                    shell: None,
                },
                None,
                None,
            )
            .unwrap();
        publish_observations(&store);

        let run = |shutting_down: bool| {
            let mut state = test_state(true);
            state.id = PANE;
            state.agent = Some(CLIAgent::Claude);
            state.agent_session = Some(AgentSessionState {
                session_id: Some("sess-1".to_string()),
                ..Default::default()
            });
            DaemonPane::spawn_reader(
                Arc::new(Mutex::new(state)),
                Arc::new(AtomicBool::new(shutting_down)),
                Arc::new(OutputGate::new()),
                Box::new(std::io::Cursor::new(b"\x1b]133;D;0\x07".to_vec())),
                null_writer(),
                StartupQuery::new(false),
                |_| false,
                ForegroundProbes {
                    remote: Box::new(|| None),
                    agent: Box::new(|| Some(None)),
                    app: Box::new(|| None),
                    cwd: Box::new(|| None),
                },
                Arc::new(DeathReporter::new(|| {})),
            )
            .join()
            .unwrap();
        };

        run(true);
        let kept = store
            .pane(PANE)
            .expect("the record outlives the pane")
            .agent
            .expect("a teardown must not report the agent away");
        assert_eq!(kept.session_id.as_deref(), Some("sess-1"));

        run(false);
        assert!(
            store.pane(PANE).unwrap().agent.is_none(),
            "an agent that left a pane still in use is a fact, and clears"
        );

        withdraw_observations();
    }

    /// The whole path a title takes into the tree: sniffed out of the pane's
    /// own output, kept on its state, and written to the record every other
    /// viewer reads. Nothing else can name the tabs of a workspace this process
    /// does not own — without this the switcher fell back to the agent, and
    /// every tab of a workspace running one read "Claude Code".
    #[test]
    fn a_pane_title_reaches_the_machine_tree() {
        use crate::core::machine::{
            MACHINE_FILE, MachineStore, OBSERVE_SLOT, PaneSeed, publish_observations,
            withdraw_observations,
        };

        const PANE: u64 = 78;
        let _slot = OBSERVE_SLOT.lock().unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::TempDir::new().unwrap();
        let store = MachineStore::open(dir.path().join(MACHINE_FILE));
        let ws = store.workspace_create(None, None, None).unwrap();
        store
            .tab_create(ws.id, None, PaneSeed::bare(PANE), None, None)
            .unwrap();
        publish_observations(&store);

        let run = |had: Option<&str>, output: &[u8]| {
            let mut state = test_state(true);
            state.id = PANE;
            state.osc_title = had.map(str::to_string);
            DaemonPane::spawn_reader(
                Arc::new(Mutex::new(state)),
                Arc::new(AtomicBool::new(false)),
                Arc::new(OutputGate::new()),
                Box::new(std::io::Cursor::new(output.to_vec())),
                null_writer(),
                StartupQuery::new(false),
                |_| false,
                ForegroundProbes {
                    remote: Box::new(|| None),
                    agent: Box::new(|| Some(None)),
                    app: Box::new(|| None),
                    cwd: Box::new(|| None),
                },
                Arc::new(DeathReporter::new(|| {})),
            )
            .join()
            .unwrap();
            store.pane(PANE).expect("the record was seeded").osc_title
        };

        assert_eq!(
            run(None, b"\x1b]0;\xe2\x9c\xb3 fixing the switcher\x07").as_deref(),
            Some("✳ fixing the switcher")
        );
        assert_eq!(
            run(Some("✳ fixing the switcher"), b"\x1b]2;\x07"),
            None,
            "a pane that resets its title clears the one on record"
        );

        withdraw_observations();
    }

    #[test]
    fn cursor_compatible_hooks_keep_identity_and_session_through_process_probes() {
        use crate::core::agent_hooks::build_hook_sequence;
        use crate::core::cli_agent::{AgentStatus, CLIAgent};

        let mut state = test_state(true);
        let (tx, rx) = mpsc::channel();
        state.subscriber = Some(tx);
        let mut sniffer = OscSniffer::new();
        // Cursor maps the Claude config's commands onto its own hook events,
        // then sends this native payload unchanged to the imported command.
        for (native_event, hook_event, status) in [
            ("sessionStart", "session-start", AgentStatus::Idle),
            ("beforeSubmitPrompt", "prompt-submit", AgentStatus::Working),
            ("postToolUse", "tool-complete", AgentStatus::Working),
            ("stop", "stop", AgentStatus::Done),
        ] {
            let input = serde_json::json!({
                "session_id": "cursor-session",
                "conversation_id": "cursor-conversation",
                "hook_event_name": native_event,
                "cursor_version": "2026.10.01-e373342",
                "workspace_roots": ["/w"],
                "prompt": "fix the bug",
            });
            let sequence = build_hook_sequence("claude", hook_event, &input.to_string());
            apply_signals(&mut state, sniffer.feed(&sequence));
            assert_eq!(state.agent, Some(CLIAgent::Cursor), "{native_event}");
            for probe in [Vec::new(), vec!["cursor-agent".into()]] {
                apply_agent(&mut state, Some((CLIAgent::Cursor, probe)));
                let session = state.agent_session.as_ref().expect("hook-owned session");
                assert_eq!(session.session_id.as_deref(), Some("cursor-session"));
                assert_eq!(session.status, status, "{native_event}");
            }
        }
        let end = build_hook_sequence(
            "claude",
            "session-end",
            r#"{"session_id":"cursor-session","cursor_version":"2026.10.01-e373342","hook_event_name":"sessionEnd"}"#,
        );
        apply_signals(&mut state, sniffer.feed(&end));
        apply_agent(&mut state, Some((CLIAgent::Cursor, Vec::new())));
        assert!(state.agent.is_none());
        assert!(state.agent_session.is_none());
        assert!(
            rx.try_iter()
                .all(|message| { !matches!(message, DaemonMsg::Agent(Some(CLIAgent::Claude))) }),
            "subscribers must never receive a Claude identity"
        );
    }

    #[test]
    fn cursor_powershell_hook_payload_keeps_identity_through_process_probes() {
        use crate::core::agent_hooks::build_hook_sequence;
        use crate::core::cli_agent::{AgentStatus, CLIAgent};

        let mut state = test_state(true);
        let (tx, rx) = mpsc::channel();
        state.subscriber = Some(tx);
        let mut sniffer = OscSniffer::new();
        apply_agent(&mut state, Some((CLIAgent::Cursor, Vec::new())));
        for (native_event, hook_event, status) in [
            ("sessionStart", "session-start", AgentStatus::Idle),
            ("beforeSubmitPrompt", "prompt-submit", AgentStatus::Working),
            ("postToolUse", "tool-complete", AgentStatus::Working),
            ("stop", "stop", AgentStatus::Done),
        ] {
            // Windows PowerShell's UTF8 output encoding prefixes native stdin
            // with a BOM when Cursor pipes its JSON to an imported Claude hook.
            let input = format!(
                "\u{feff}{}\r\n",
                serde_json::json!({
                    "session_id": "cursor-session",
                    "cursor_version": "2026.10.01-e373342",
                    "hook_event_name": native_event,
                })
            );
            let sequence = build_hook_sequence("claude", hook_event, &input);
            apply_signals(&mut state, sniffer.feed(&sequence));
            assert_eq!(state.agent, Some(CLIAgent::Cursor), "{native_event}");
            let session = state.agent_session.clone().expect("hook-owned session");
            assert_eq!(session.session_id.as_deref(), Some("cursor-session"));
            assert_eq!(session.status, status, "{native_event}");
            apply_agent(&mut state, Some((CLIAgent::Cursor, Vec::new())));
            assert_eq!(state.agent_session, Some(session));
        }
        let end = build_hook_sequence(
            "claude",
            "session-end",
            "\u{feff}{\"session_id\":\"cursor-session\",\"cursor_version\":\"2026.10.01-e373342\",\"hook_event_name\":\"sessionEnd\"}\r\n",
        );
        apply_signals(&mut state, sniffer.feed(&end));
        apply_agent(&mut state, Some((CLIAgent::Cursor, Vec::new())));
        assert!(state.agent.is_none());
        assert!(state.agent_session.is_none());
        assert!(
            rx.try_iter()
                .all(|message| !matches!(message, DaemonMsg::Agent(Some(CLIAgent::Claude)))),
            "subscribers must never receive a Claude identity"
        );
    }

    #[test]
    fn terminal_activity_keeps_the_latest_event_inside_the_same_second() {
        let mut state = test_state(true);
        assert_eq!(note_terminal_activity_at(&mut state, 1001), Some(1001));
        assert_eq!(note_terminal_activity_at(&mut state, 1900), Some(1900));
        assert_eq!(note_terminal_activity_at(&mut state, 1800), None);
        assert_eq!(state.last_terminal_activity_ms, Some(1900));
    }

    #[test]
    fn accepted_agent_hooks_record_only_conversation_activity() {
        let mut state = test_state(true);
        let gate = OutputGate::new();
        for (event, expected) in [
            ("session-start", None),
            ("prompt-submit", Some(AgentActivityKind::PromptSubmitted)),
            ("tool-complete", Some(AgentActivityKind::PromptSubmitted)),
            ("permission-request", Some(AgentActivityKind::InputNeeded)),
            ("stop", Some(AgentActivityKind::TurnFinished)),
            ("session-end", Some(AgentActivityKind::TurnFinished)),
        ] {
            let body = format!(r#"{{"agent":"codex","event":"{event}","session_id":"test"}}"#);
            let previous = state.last_terminal_activity_ms;
            apply_socket_agent_event(&mut state, &body, &gate, AgentEventOrigin::Process).unwrap();
            assert_eq!(
                state.last_agent_activity.map(|a| a.kind),
                expected,
                "{event}"
            );
            assert_eq!(
                state.last_terminal_activity_ms != previous,
                event == "tool-complete",
                "{event}"
            );
        }
    }

    #[test]
    fn cursor_foreign_status_hooks_cannot_flicker_identity_or_reset_the_session() {
        use crate::core::agent_hooks::build_hook_sequence;
        use crate::core::cli_agent::{AgentStatus, CLIAgent};

        let mut state = test_state(true);
        let mut sniffer = OscSniffer::new();
        apply_agent(&mut state, Some((CLIAgent::Cursor, Vec::new())));
        let input = r#"{"session_id":"cursor-session","cursor_version":"2026.10.01-e373342"}"#;
        apply_signals(
            &mut state,
            sniffer.feed(&build_hook_sequence("claude", "prompt-submit", input)),
        );
        let session = state.agent_session.clone().unwrap();
        assert_eq!(session.status, AgentStatus::Working);
        let (tx, rx) = mpsc::channel();
        state.subscriber = Some(tx);

        // Captured from the live Cursor pane: the older PATH-resolved hook
        // runner emits Claude with no session id when its input is rejected.
        // Exercise hooks between process probes, where the UI sees the change.
        for event in [
            "session-start",
            "tool-complete",
            "prompt-submit",
            "stop",
            "notification",
        ] {
            let sequence = format!(
                "\x1b]777;notify;hitty://cli-agent;{{\"v\":1,\"agent\":\"claude\",\"event\":\"{event}\"}}\x07"
            );
            apply_signals(&mut state, sniffer.feed(sequence.as_bytes()));
            assert_eq!(state.agent, Some(CLIAgent::Cursor), "foreign {event}");
            assert_eq!(
                state.agent_session,
                Some(session.clone()),
                "foreign {event}"
            );
            apply_agent(&mut state, Some((CLIAgent::Cursor, Vec::new())));
            assert_eq!(state.agent_session, Some(session.clone()), "process probe");
        }
        assert!(
            rx.try_recv().is_err(),
            "foreign hooks must not notify the UI"
        );
    }

    #[test]
    fn cursor_payload_detection_preserves_other_hook_callers() {
        use crate::core::agent_hooks::build_hook_sequence;
        use crate::core::cli_agent::{AgentStatus, CLIAgent};

        // The runner may inherit CURSOR_VERSION / CURSOR_PROJECT_DIR from
        // Cursor. Only the native JSON identifies the caller of this event.
        for (agent, input, expected) in [
            (
                "claude",
                r#"{"session_id":"native-session","hook_event_name":"UserPromptSubmit"}"#,
                CLIAgent::Claude,
            ),
            (
                "claude",
                r#"{"session_id":"native-session","cursor_version":""}"#,
                CLIAgent::Claude,
            ),
            (
                "claude",
                r#"{"session_id":"native-session","cursor_version":"   "}"#,
                CLIAgent::Claude,
            ),
            (
                "claude",
                r#"{"session_id":"native-session","cursor_version":true}"#,
                CLIAgent::Claude,
            ),
            (
                "codex",
                r#"{"session_id":"native-session","cursor_version":"2026.10.01"}"#,
                CLIAgent::Codex,
            ),
            (
                "grok",
                r#"{"sessionId":"native-session","cursor_version":"2026.10.01"}"#,
                CLIAgent::Grok,
            ),
            (
                "cursor",
                r#"{"session_id":"native-session"}"#,
                CLIAgent::Cursor,
            ),
        ] {
            for input in [input.to_string(), format!("\u{feff}{input}\r\n")] {
                let mut state = test_state(true);
                let mut sniffer = OscSniffer::new();
                let sequence = build_hook_sequence(agent, "prompt-submit", &input);
                apply_signals(&mut state, sniffer.feed(&sequence));
                assert_eq!(state.agent, Some(expected), "{agent}: {input}");
                let session = state.agent_session.as_ref().unwrap();
                assert_eq!(session.session_id.as_deref(), Some("native-session"));
                assert_eq!(session.status, AgentStatus::Working);
            }
        }
    }

    #[test]
    fn cursor_late_hooks_cannot_replace_a_new_session() {
        use crate::core::agent_hooks::build_hook_sequence;
        use crate::core::cli_agent::{AgentStatus, CLIAgent};

        for (agent, input, expected) in [
            (
                "claude",
                r#"{"session_id":"replacement"}"#,
                CLIAgent::Claude,
            ),
            (
                "claude",
                r#"{"session_id":"replacement","cursor_version":"2026.10.01"}"#,
                CLIAgent::Cursor,
            ),
        ] {
            let mut state = test_state(true);
            let mut sniffer = OscSniffer::new();
            let old = r#"{"session_id":"old-cursor","cursor_version":"2026.10.01"}"#;
            apply_signals(
                &mut state,
                sniffer.feed(&build_hook_sequence("claude", "session-start", old)),
            );
            apply_signals(
                &mut state,
                sniffer.feed(&build_hook_sequence(agent, "session-start", input)),
            );
            let (tx, rx) = mpsc::channel();
            state.subscriber = Some(tx);
            for event in ["stop", "tool-complete", "prompt-submit", "session-end"] {
                apply_signals(
                    &mut state,
                    sniffer.feed(&build_hook_sequence("claude", event, old)),
                );
                assert_eq!(state.agent, Some(expected), "late {event}");
                let session = state.agent_session.as_ref().unwrap();
                assert_eq!(
                    session.session_id.as_deref(),
                    Some("replacement"),
                    "late {event}"
                );
                assert_eq!(session.status, AgentStatus::Idle, "late {event}");
                assert!(
                    rx.try_recv().is_err(),
                    "late {event} must not notify clients"
                );
            }
        }
    }

    #[test]
    fn sentinel_events_drive_agent_session_state() {
        use crate::core::cli_agent::{AgentStatus, CLIAgent};

        let mut st = test_state(true);
        let (tx, rx) = mpsc::channel();
        st.subscriber = Some(tx);

        let mut sniffer = OscSniffer::new();
        let stream = concat!(
            "\x1b]777;notify;hitty://cli-agent;",
            r#"{"v":1,"agent":"claude","event":"session-start","session_id":"sid-9"}"#,
            "\x07",
            "\x1b]777;notify;hitty://cli-agent;",
            r#"{"v":1,"agent":"claude","event":"prompt-submit"}"#,
            "\x07",
        );
        apply_signals(&mut st, sniffer.feed(stream.as_bytes()));

        assert_eq!(st.agent, Some(CLIAgent::Claude));
        let sess = st.agent_session.clone().expect("session state exists");
        assert_eq!(sess.status, AgentStatus::Working);
        assert_eq!(sess.session_id.as_deref(), Some("sid-9"));
        assert!(sess.rich);

        assert!(matches!(
            rx.try_recv(),
            Ok(DaemonMsg::Agent(Some(CLIAgent::Claude)))
        ));
        assert!(matches!(
            rx.try_recv(),
            Ok(DaemonMsg::AgentStatus(Some(s))) if s.status == AgentStatus::Working
        ));

        let waiting = concat!(
            "\x1b]777;notify;hitty://cli-agent;",
            r#"{"event":"notification","message":"Claude needs your permission to use Bash"}"#,
            "\x07",
        );
        apply_signals(&mut st, sniffer.feed(waiting.as_bytes()));
        assert_eq!(
            st.agent_session.as_ref().unwrap().status,
            AgentStatus::Waiting
        );
        assert!(matches!(
            rx.try_recv(),
            Ok(DaemonMsg::AgentStatus(Some(s))) if s.message.as_deref().unwrap().contains("permission")
        ));

        apply_agent(&mut st, None);
        assert!(st.agent_session.is_none());
        assert!(matches!(rx.try_recv(), Ok(DaemonMsg::AgentStatus(None))));
        assert!(matches!(rx.try_recv(), Ok(DaemonMsg::Agent(None))));
    }

    #[test]
    fn session_end_removes_the_agent_identity_from_the_pane() {
        use crate::core::cli_agent::CLIAgent;

        let mut st = test_state(true);
        st.agent_argv = Some(vec!["claude".into()]);
        let mut sniffer = OscSniffer::new();
        let start = concat!(
            "\x1b]777;notify;hitty://cli-agent;",
            r#"{"agent":"claude","event":"session-start","session_id":"old"}"#,
            "\x07",
        );
        apply_signals(&mut st, sniffer.feed(start.as_bytes()));
        assert_eq!(st.agent, Some(CLIAgent::Claude));

        let end = concat!(
            "\x1b]777;notify;hitty://cli-agent;",
            r#"{"agent":"claude","event":"session-end","session_id":"old"}"#,
            "\x07",
        );
        apply_signals(&mut st, sniffer.feed(end.as_bytes()));

        assert_eq!(st.agent, None);
        assert!(st.agent_session.is_none());
        assert!(st.agent_argv.is_none());
    }

    #[test]
    fn session_end_survives_stale_process_observations() {
        use crate::core::cli_agent::{AgentEvent, AgentEventKind, CLIAgent, command_argv};

        let id = "0199c3f2-1b0e-7c3a-9f21-6d4b8e2a5c17";
        let detected = Some((
            CLIAgent::Claude,
            command_argv(&format!("claude --resume {id}")),
        ));
        let mut st = test_state(true);
        apply_agent(&mut st, detected.clone());
        apply_agent_signals(
            &mut st,
            vec![AgentEvent {
                agent: Some(CLIAgent::Claude),
                kind: AgentEventKind::SessionEnd,
                session_id: Some(id.into()),
                message: None,
                cwd: None,
                prompt: None,
                source: None,
                reply: None,
                turn_id: None,
                reply_error: None,
            }],
            None,
        );

        // The read carrying SessionEnd may have probed the still-live process,
        // and later output may reach another probe before the process exits.
        for observation in [
            detected.clone(),
            Some((CLIAgent::Claude, Vec::new())),
            detected.clone(),
        ] {
            apply_agent(&mut st, observation);
            assert!(
                observed_facts(&st).agent.is_none(),
                "an ended session cannot be inferred again"
            );
            assert!(st.agent_session.is_none());
        }

        // A confirmed process exit separates an intentional new invocation,
        // even if the user resumes the very same conversation again.
        apply_agent(&mut st, None);
        apply_agent(&mut st, detected);
        assert_eq!(
            st.agent_session.as_ref().unwrap().session_id.as_deref(),
            Some(id)
        );
    }

    #[test]
    fn an_ended_invocation_does_not_block_a_new_session() {
        use crate::core::cli_agent::{AgentEvent, AgentEventKind, CLIAgent, command_argv};

        let old = "0199c3f2-1b0e-7c3a-9f21-6d4b8e2a5c17";
        let new = "0199c3f2-1b0e-7c3a-9f21-6d4b8e2a5c18";
        let event = |kind, id: &str| AgentEvent {
            agent: Some(CLIAgent::Claude),
            kind,
            session_id: Some(id.into()),
            message: None,
            cwd: None,
            prompt: None,
            source: None,
            reply: None,
            turn_id: None,
            reply_error: None,
        };
        let detect = |id| {
            Some((
                CLIAgent::Claude,
                command_argv(&format!("claude --resume {id}")),
            ))
        };
        let mut st = test_state(true);
        apply_agent(&mut st, detect(old));
        apply_agent_signals(&mut st, vec![event(AgentEventKind::SessionEnd, old)], None);
        apply_agent_signals(&mut st, vec![event(AgentEventKind::Stop, old)], None);
        assert!(
            st.agent_session.is_none(),
            "a late status cannot reopen the session"
        );

        apply_agent(&mut st, detect(new));
        assert_eq!(
            st.agent_session.as_ref().unwrap().session_id.as_deref(),
            Some(new)
        );
        apply_agent_signals(&mut st, vec![event(AgentEventKind::SessionEnd, old)], None);
        assert_eq!(
            st.agent_session.as_ref().unwrap().session_id.as_deref(),
            Some(new)
        );

        apply_agent_signals(&mut st, vec![event(AgentEventKind::SessionEnd, new)], None);
        apply_agent_signals(
            &mut st,
            vec![event(AgentEventKind::SessionStart, old)],
            None,
        );
        assert_eq!(
            st.agent_session.as_ref().unwrap().session_id.as_deref(),
            Some(old),
            "an explicit start takes priority over the ended invocation"
        );

        apply_agent_signals(&mut st, vec![event(AgentEventKind::SessionEnd, old)], None);
        let mut sniffer = OscSniffer::new();
        apply_signals(&mut st, sniffer.feed(b"\x1b]133;A\x07\x1b]133;C\x07"));
        apply_agent(&mut st, detect(old));
        assert_eq!(
            st.agent_session.as_ref().unwrap().session_id.as_deref(),
            Some(old),
            "a new shell command may intentionally resume the same id"
        );
    }

    #[test]
    fn antigravity_subagent_session_start_does_not_hijack_active_turn() {
        use crate::core::cli_agent::{AgentEvent, AgentEventKind, AgentStatus, CLIAgent};

        let event = |kind, id: &str| AgentEvent {
            agent: Some(CLIAgent::Antigravity),
            kind,
            session_id: Some(id.into()),
            message: None,
            cwd: None,
            prompt: None,
            source: None,
            reply: None,
            turn_id: None,
            reply_error: None,
        };
        let mut st = test_state(true);
        apply_agent_signals(
            &mut st,
            vec![
                event(AgentEventKind::SessionStart, "conv-main"),
                event(AgentEventKind::PromptSubmit, "conv-main"),
            ],
            None,
        );
        assert_eq!(
            st.agent_session.as_ref().unwrap().session_id.as_deref(),
            Some("conv-main")
        );
        assert_eq!(
            st.agent_session.as_ref().unwrap().status,
            AgentStatus::Working
        );

        for kind in [AgentEventKind::PromptSubmit, AgentEventKind::ToolComplete] {
            assert!(redundant_agy_event(&st, &event(kind, "conv-main")));
        }
        assert!(!redundant_agy_event(
            &st,
            &event(AgentEventKind::Stop, "conv-main")
        ));

        let rejected = apply_agent_signals(
            &mut st,
            vec![
                event(AgentEventKind::SessionStart, "conv-sub"),
                event(AgentEventKind::PromptSubmit, "conv-sub"),
                event(AgentEventKind::Stop, "conv-sub"),
            ],
            None,
        );
        assert_eq!(rejected.rejected, vec![0, 1, 2]);
        assert_eq!(
            st.agent_session.as_ref().unwrap().session_id.as_deref(),
            Some("conv-main")
        );
        assert_eq!(
            st.agent_session.as_ref().unwrap().status,
            AgentStatus::Working
        );

        apply_agent_signals(
            &mut st,
            vec![event(AgentEventKind::Stop, "conv-main")],
            None,
        );
        assert_eq!(st.agent_session.as_ref().unwrap().status, AgentStatus::Done);

        apply_agent_signals(
            &mut st,
            vec![event(AgentEventKind::SessionStart, "conv-next")],
            None,
        );
        assert_eq!(
            st.agent_session.as_ref().unwrap().session_id.as_deref(),
            Some("conv-next")
        );
        assert_eq!(st.agent_session.as_ref().unwrap().status, AgentStatus::Idle);
    }

    #[test]
    fn a_same_read_session_end_clears_the_seeded_machine_identity() {
        use crate::core::cli_agent::{CLIAgent, command_argv};
        use crate::core::machine::{
            AgentFacts, MACHINE_FILE, MachineStore, OBSERVE_SLOT, PaneSeed, publish_observations,
            withdraw_observations,
        };

        let _slot = OBSERVE_SLOT.lock().unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::TempDir::new().unwrap();
        let store = MachineStore::open(dir.path().join(MACHINE_FILE));
        let workspace = store.workspace_create(None, None, None).unwrap();
        let id = "0199c3f2-1b0e-7c3a-9f21-6d4b8e2a5c17";
        let argv = command_argv(&format!("claude --resume {id}"));
        let mut seed = PaneSeed::bare(1);
        seed.agent = Some(AgentFacts {
            agent: CLIAgent::Claude,
            session_id: Some(id.into()),
            launch_argv: Some(argv.clone()),
            restore_pending: false,
            unstarted: false,
            status: None,
        });
        store
            .tab_create(workspace.id, None, seed, None, None)
            .unwrap();
        publish_observations(&store);
        let mut state = test_state(true);
        state.id = 1;
        let state = Arc::new(Mutex::new(state));
        let output = format!(
            "\x1b]777;notify;hitty://cli-agent;{{\"agent\":\"claude\",\"event\":\"session-end\",\"session_id\":\"{id}\"}}\x07"
        );
        DaemonPane::spawn_reader(
            state.clone(),
            Arc::new(AtomicBool::new(false)),
            Arc::new(OutputGate::new()),
            Box::new(std::io::Cursor::new(output.into_bytes())),
            null_writer(),
            StartupQuery::new(false),
            |_| true,
            ForegroundProbes {
                remote: Box::new(|| None),
                agent: Box::new(move || Some(Some((CLIAgent::Claude, argv.clone())))),
                app: Box::new(|| None),
                cwd: Box::new(|| None),
            },
            Arc::new(DeathReporter::new(|| {})),
        )
        .join()
        .unwrap();
        withdraw_observations();
        assert!(state.lock().unwrap().agent_session.is_none());
        assert!(
            store.pane(1).unwrap().agent.is_none(),
            "a same-read hook must clear the saved seed even when before/after both have no agent"
        );
    }

    #[test]
    fn a_pending_agent_choice_survives_startup_and_clears_after_a_user_command() {
        use crate::core::cli_agent::CLIAgent;
        use crate::core::machine::{
            AgentFacts, MACHINE_FILE, MachineStore, OBSERVE_SLOT, PaneSeed, publish_observations,
            withdraw_observations,
        };
        let _slot = OBSERVE_SLOT.lock().unwrap_or_else(|e| e.into_inner());
        for agent in CLIAgent::ALL {
            let dir = tempfile::TempDir::new().unwrap();
            let store = MachineStore::open(dir.path().join(MACHINE_FILE));
            let workspace = store.workspace_create(None, None, None).unwrap();
            let expected = AgentFacts {
                agent,
                session_id: None,
                launch_argv: None,
                status: None,
                restore_pending: true,
                unstarted: false,
            };
            let mut seed = PaneSeed::bare(1);
            seed.agent = Some(expected.clone());
            store
                .tab_create(workspace.id, None, seed, None, None)
                .unwrap();
            publish_observations(&store);
            let run = |output: &[u8]| {
                let mut state = test_state(true);
                state.id = 1;
                DaemonPane::spawn_reader(
                    Arc::new(Mutex::new(state)),
                    Arc::new(AtomicBool::new(false)),
                    Arc::new(OutputGate::new()),
                    Box::new(std::io::Cursor::new(output.to_vec())),
                    null_writer(),
                    StartupQuery::new(false),
                    |_| false,
                    ForegroundProbes {
                        remote: Box::new(|| None),
                        agent: Box::new(|| Some(None)),
                        app: Box::new(|| None),
                        cwd: Box::new(|| None),
                    },
                    Arc::new(DeathReporter::new(|| {})),
                )
                .join()
                .unwrap();
            };
            run(b"\x1b]0;shell\x07\x1b]133;A\x07");
            assert_eq!(
                store.pane(1).unwrap().agent,
                Some(expected),
                "{agent:?}: the initial prompt must keep the choice"
            );
            run(b"\x1b]133;A\x07\x1b]133;C\x07user command still running\r\n");
            assert!(
                store.pane(1).unwrap().agent.is_none(),
                "{agent:?}: using the shell must dismiss the old choice before the command ends"
            );
            withdraw_observations();
        }
    }

    #[test]
    fn a_selected_resume_is_saved_in_an_existing_pane_before_any_hook() {
        use crate::core::cli_agent::{CLIAgent, command_argv};
        use crate::core::machine::{
            AgentFacts, MACHINE_FILE, MachineStore, OBSERVE_SLOT, PaneSeed, publish_observations,
            withdraw_observations,
        };
        use crate::daemon::protocol::AgentResume;

        let _slot = OBSERVE_SLOT.lock().unwrap_or_else(|e| e.into_inner());
        for agent in CLIAgent::ALL {
            let dir = tempfile::TempDir::new().unwrap();
            let path = dir.path().join(MACHINE_FILE);
            let store = MachineStore::open(path.clone());
            let workspace = store.workspace_create(None, None, None).unwrap();
            let mut seed = PaneSeed::bare(1);
            seed.agent = Some(AgentFacts {
                agent,
                session_id: None,
                launch_argv: None,
                status: None,
                restore_pending: true,
                unstarted: false,
            });
            store
                .tab_create(workspace.id, None, seed, None, None)
                .unwrap();
            publish_observations(&store);
            let id = if agent == CLIAgent::Aider {
                "/work/original chat.md"
            } else {
                "0199c3f2-1b0e-7c3a-9f21-6d4b8e2a5c17"
            };
            let command = agent.resume_command(id, None).unwrap();
            let request = AgentResume {
                agent,
                session_id: id.into(),
                launch_argv: command_argv(&command),
                command,
            };
            let mut state = test_state(true);
            state.id = 1;
            remember_agent_resume(&mut state, &request).unwrap();
            // Windows may only report a process name before the next hook.
            apply_agent(&mut state, Some((agent, Vec::new())));
            assert_eq!(
                state.agent_session.as_ref().unwrap().session_id.as_deref(),
                Some(id)
            );
            store.flush();
            withdraw_observations();
            let saved = MachineStore::open(path).pane(1).unwrap().agent.unwrap();
            assert_eq!(saved.session_id.as_deref(), Some(id), "{agent:?}");
            assert_eq!(saved.launch_argv, Some(request.launch_argv));
            assert!(!saved.restore_pending);
        }
    }

    #[test]
    fn submitting_input_without_shell_integration_dismisses_only_a_pending_choice() {
        use crate::core::cli_agent::CLIAgent;
        use crate::core::machine::{
            AgentFacts, MACHINE_FILE, MachineStore, OBSERVE_SLOT, PaneSeed, publish_observations,
            withdraw_observations,
        };
        let _slot = OBSERVE_SLOT.lock().unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::TempDir::new().unwrap();
        let store = MachineStore::open(dir.path().join(MACHINE_FILE));
        let ws = store.workspace_create(None, None, None).unwrap();
        let mut seed = PaneSeed::bare(1);
        seed.agent = Some(AgentFacts {
            agent: CLIAgent::Codex,
            session_id: None,
            launch_argv: None,
            status: None,
            restore_pending: true,
            unstarted: false,
        });
        store.tab_create(ws.id, None, seed, None, None).unwrap();
        publish_observations(&store);
        dismiss_pending_restore_on_submit(1, b"ls");
        assert!(
            store.pane(1).unwrap().agent.is_some(),
            "editing a line keeps the choice"
        );
        dismiss_pending_restore_on_submit(1, b"\r");
        assert!(store.pane(1).unwrap().agent.is_none());
        let saved = AgentFacts {
            agent: CLIAgent::Codex,
            session_id: Some("original-id".into()),
            launch_argv: None,
            status: None,
            restore_pending: false,
            unstarted: false,
        };
        crate::core::machine::observe_pane(1, |pane| pane.agent = Some(saved.clone()));
        dismiss_pending_restore_on_submit(1, b"codex resume original-id\r");
        assert_eq!(
            store.pane(1).unwrap().agent,
            Some(saved),
            "submitting a known resume keeps its identity"
        );
        withdraw_observations();
    }

    #[test]
    fn a_resume_command_cannot_record_a_different_target() {
        use crate::core::cli_agent::{CLIAgent, command_argv};
        use crate::daemon::protocol::AgentResume;
        let mut state = test_state(true);
        for command in ["codex resume different-id", "codex fork parent-id"] {
            let request = AgentResume {
                agent: CLIAgent::Codex,
                session_id: "selected-id".into(),
                launch_argv: command_argv(command),
                command: command.into(),
            };
            assert!(remember_agent_resume(&mut state, &request).is_err());
            assert!(state.agent_session.is_none());
        }
    }

    #[test]
    fn a_failed_resume_clears_machine_identity_after_the_command_finishes() {
        use crate::core::cli_agent::{CLIAgent, command_argv};
        use crate::core::machine::{
            AgentFacts, MACHINE_FILE, MachineStore, OBSERVE_SLOT, PaneSeed, publish_observations,
            withdraw_observations,
        };

        let _slot = OBSERVE_SLOT.lock().unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::TempDir::new().unwrap();
        let store = MachineStore::open(dir.path().join(MACHINE_FILE));
        let workspace = store.workspace_create(None, None, None).unwrap();
        let mut seed = PaneSeed::bare(1);
        seed.agent = Some(AgentFacts {
            agent: CLIAgent::Codex,
            session_id: Some("0199c3f2-1b0e-7c3a-9f21-6d4b8e2a5c17".into()),
            launch_argv: Some(command_argv(
                "codex resume 0199c3f2-1b0e-7c3a-9f21-6d4b8e2a5c17",
            )),
            restore_pending: false,
            unstarted: false,
            status: None,
        });
        store
            .tab_create(workspace.id, None, seed, None, None)
            .unwrap();
        store.save_agent_recovery_index().unwrap();
        publish_observations(&store);
        let mut state = test_state(true);
        state.id = 1;
        // No agent process was ever found. The initial prompt precedes the
        // queued command, then the shell reports its failed execution.
        DaemonPane::spawn_reader(
            Arc::new(Mutex::new(state)),
            Arc::new(AtomicBool::new(false)),
            Arc::new(OutputGate::new()),
            Box::new(std::io::Cursor::new(b"\x1b]133;A\x07\x1b]133;C\x07codex: command not found\r\n\x1b]133;D;127\x07\x1b]133;A\x07".to_vec())),
            null_writer(),
            StartupQuery::new(false),
            |_| false,
            ForegroundProbes {
                remote: Box::new(|| None),
                agent: Box::new(|| Some(None)),
                app: Box::new(|| None),
                cwd: Box::new(|| None),
            },
            Arc::new(DeathReporter::new(|| {})),
        ).join().unwrap();
        let hints = || -> Vec<serde_json::Value> {
            serde_json::from_slice(&std::fs::read(dir.path().join("agent-recovery.json")).unwrap())
                .unwrap()
        };
        store.save_agent_recovery_index().unwrap();
        let after_failure = hints();

        // Neither a different session's hook nor an unidentified exit owns the hint.
        let mut other = test_state(true);
        other.id = 1;
        let mut sniffer = OscSniffer::new();
        apply_signals(&mut other, sniffer.feed(
            b"\x1b]777;notify;hitty://cli-agent;{\"agent\":\"claude\",\"event\":\"session-start\",\"session_id\":\"other\"}\x07"
        ));
        apply_signals(&mut other, sniffer.feed(
            b"\x1b]777;notify;hitty://cli-agent;{\"agent\":\"claude\",\"event\":\"session-end\",\"session_id\":\"other\"}\x07"
        ));
        assert!(other.agent.is_none());
        assert_eq!(hints(), after_failure);
        other.agent = Some(CLIAgent::Codex);
        other.shell.active = true;
        other.shell.at_prompt = false;
        apply_signals(&mut other, sniffer.feed(b"\x1b]133;D;0\x07"));
        assert_eq!(hints(), after_failure);

        // A successful manual retry and clean exit retire the fallback.
        let mut retry = test_state(true);
        retry.id = 1;
        retry.agent = Some(CLIAgent::Codex);
        retry.agent_argv = Some(command_argv(
            "codex resume 0199c3f2-1b0e-7c3a-9f21-6d4b8e2a5c17",
        ));
        retry.shell.active = true;
        retry.shell.at_prompt = false;
        apply_signals(&mut retry, OscSniffer::new().feed(b"\x1b]133;D;0\x07"));
        withdraw_observations();
        assert!(
            store.pane(1).unwrap().agent.is_none(),
            "the next restart must not retry a failed resume"
        );
        assert_eq!(after_failure.len(), 1);
        assert_eq!(
            after_failure[0]["session_id"],
            "0199c3f2-1b0e-7c3a-9f21-6d4b8e2a5c17"
        );
        assert!(hints().is_empty());
    }

    #[test]
    fn a_new_agent_event_replaces_stale_identity_and_ignores_the_old_session_end() {
        use crate::core::cli_agent::CLIAgent;

        let mut st = test_state(true);
        let mut sniffer = OscSniffer::new();
        let old = concat!(
            "\x1b]777;notify;hitty://cli-agent;",
            r#"{"agent":"claude","event":"session-start","session_id":"old"}"#,
            "\x07",
        );
        apply_signals(&mut st, sniffer.feed(old.as_bytes()));

        let replacement = concat!(
            "\x1b]777;notify;hitty://cli-agent;",
            r#"{"agent":"cursor","event":"session-start","session_id":"new"}"#,
            "\x07",
        );
        apply_signals(&mut st, sniffer.feed(replacement.as_bytes()));
        assert_eq!(st.agent, Some(CLIAgent::Cursor));
        assert_eq!(
            st.agent_session
                .as_ref()
                .and_then(|s| s.session_id.as_deref()),
            Some("new")
        );

        let late_end = concat!(
            "\x1b]777;notify;hitty://cli-agent;",
            r#"{"agent":"claude","event":"session-end","session_id":"old"}"#,
            "\x07",
        );
        apply_signals(&mut st, sniffer.feed(late_end.as_bytes()));
        assert_eq!(st.agent, Some(CLIAgent::Cursor));
        assert_eq!(
            st.agent_session
                .as_ref()
                .and_then(|s| s.session_id.as_deref()),
            Some("new")
        );
    }

    #[test]
    fn a_process_detected_replacement_drops_the_previous_session() {
        use crate::core::cli_agent::{AgentSessionState, AgentStatus, CLIAgent};

        let mut st = test_state(true);
        st.agent = Some(CLIAgent::Claude);
        st.agent_argv = Some(vec!["claude".into()]);
        st.agent_session = Some(AgentSessionState {
            status: AgentStatus::Working,
            session_id: Some("old".into()),
            launch_argv: Some(vec!["claude".into()]),
            ..Default::default()
        });
        let (tx, rx) = mpsc::channel();
        st.subscriber = Some(tx);

        apply_agent(&mut st, Some((CLIAgent::Cursor, Vec::new())));

        assert_eq!(st.agent, Some(CLIAgent::Cursor));
        assert!(
            st.agent_session.is_none(),
            "Claude's Working must not ride along"
        );
        assert!(st.agent_argv.is_none(), "the probe reports identity only");
        assert!(matches!(rx.try_recv(), Ok(DaemonMsg::AgentStatus(None))));
        assert!(matches!(
            rx.try_recv(),
            Ok(DaemonMsg::Agent(Some(CLIAgent::Cursor)))
        ));
    }

    #[test]
    fn a_qoder_hook_after_clear_keeps_the_original_launch_options() {
        use crate::core::cli_agent::{
            AgentSessionState, CLIAgent, command_argv, parse_agent_event_body,
        };

        let mut st = test_state(true);
        st.agent = Some(CLIAgent::QoderCLI);
        st.agent_argv = Some(command_argv("qodercli --model efficient --resume old"));
        st.agent_session = Some(AgentSessionState {
            launch_argv: Some(Vec::new()),
            ..Default::default()
        });
        let event = parse_agent_event_body(
            br#"{"agent":"qodercli","event":"session-start","session_id":"new"}"#,
        )
        .unwrap();

        apply_agent_signals(&mut st, vec![event], None);

        let facts = observed_facts(&st).agent.unwrap();
        assert_eq!(facts.session_id.as_deref(), Some("new"));
        assert_eq!(
            facts
                .agent
                .resume_command("new", facts.launch_argv.as_deref())
                .as_deref(),
            Some("qodercli --model efficient --resume new")
        );
    }

    #[cfg(windows)]
    #[test]
    fn an_empty_windows_process_probe_only_clears_an_agent_it_previously_found() {
        use crate::core::cli_agent::CLIAgent;

        let mut process_agent = None;
        assert_eq!(
            windows_agent_probe_signal(&mut process_agent, None, Some(CLIAgent::Claude)),
            None,
            "an inconclusive process scan must not erase hook-owned state"
        );

        let codex = Some((CLIAgent::Codex, vec!["codex.exe".into()]));
        assert_eq!(
            windows_agent_probe_signal(&mut process_agent, codex.clone(), None),
            Some(codex)
        );
        assert_eq!(process_agent, Some(CLIAgent::Codex));
        assert_eq!(
            windows_agent_probe_signal(&mut process_agent, None, Some(CLIAgent::Cursor)),
            None,
            "a replacement hook owner must survive the old process exiting"
        );
        assert_eq!(process_agent, None);

        let codex = Some((CLIAgent::Codex, vec!["codex.exe".into()]));
        assert_eq!(
            windows_agent_probe_signal(&mut process_agent, codex.clone(), None),
            Some(codex)
        );
        assert_eq!(
            windows_agent_probe_signal(&mut process_agent, None, Some(CLIAgent::Codex)),
            Some(None),
            "the first empty scan after a process-owned agent exits clears it"
        );
        assert_eq!(process_agent, None);
        assert_eq!(
            windows_agent_probe_signal(&mut process_agent, None, Some(CLIAgent::Codex)),
            None,
            "later empty scans are inconclusive again"
        );
    }

    #[test]
    fn opaque_notifications_only_fall_back_when_no_rich_state() {
        use crate::core::cli_agent::{AgentSessionState, AgentStatus, CLIAgent};

        let mut st = test_state(true);
        let mut sniffer = OscSniffer::new();
        apply_signals(&mut st, sniffer.feed(b"\x1b]9;Build finished\x07"));
        assert!(st.agent_session.is_none());

        st.agent = Some(CLIAgent::Codex);
        apply_signals(
            &mut st,
            sniffer.feed(b"\x1b]9;Codex wants to run tests\x07"),
        );
        let sess = st.agent_session.clone().unwrap();
        assert_eq!(sess.status, AgentStatus::Waiting);
        assert!(!sess.rich);

        st.agent_session = Some(AgentSessionState {
            core: None,
            status: AgentStatus::Working,
            message: None,
            session_id: Some("sid".into()),
            launch_argv: None,
            unstarted: false,
            rich: true,
            cwd: None,
            activity: 0,
        });
        apply_signals(&mut st, sniffer.feed(b"\x1b]9;noise\x07"));
        assert_eq!(
            st.agent_session.as_ref().unwrap().status,
            AgentStatus::Working
        );
    }

    #[test]
    fn probed_cwd_corrects_a_pane_whose_shell_never_reports_osc7() {
        let mut st = test_state(true);
        st.cwd = Some(PathBuf::from("/Users/alice"));
        let (tx, rx) = mpsc::channel();
        st.subscriber = Some(tx);

        apply_probed_cwd(&mut st, Some(PathBuf::from("/Users/alice/dev/hitty")));

        assert_eq!(st.cwd.as_deref(), Some(Path::new("/Users/alice/dev/hitty")));
        assert!(
            matches!(rx.try_recv(), Ok(DaemonMsg::Cwd(p)) if p == PathBuf::from("/Users/alice/dev/hitty"))
        );
    }

    #[cfg(unix)]
    #[test]
    fn probed_cwd_keeps_the_shells_spelling_for_a_symlinked_path() {
        let tmp = std::env::temp_dir().join(format!("hitty-cwd-{}", std::process::id()));
        let real = tmp.join("real");
        let link = tmp.join("link");
        std::fs::create_dir_all(&real).unwrap();
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink(&real, &link).unwrap();

        let mut st = test_state(true);
        st.cwd = Some(link.clone());
        let (tx, rx) = mpsc::channel();
        st.subscriber = Some(tx);

        apply_probed_cwd(&mut st, Some(real.canonicalize().unwrap()));

        assert_eq!(st.cwd.as_deref(), Some(link.as_path()));
        assert!(rx.try_recv().is_err(), "same directory → nothing to tell");

        std::fs::remove_dir_all(&tmp).ok();
    }

    #[test]
    fn probed_cwd_matching_the_reported_one_says_nothing() {
        let mut st = test_state(true);
        st.cwd = Some(PathBuf::from("/Users/alice/dev/hitty"));
        let (tx, rx) = mpsc::channel();
        st.subscriber = Some(tx);

        apply_probed_cwd(&mut st, Some(PathBuf::from("/Users/alice/dev/hitty")));

        assert_eq!(st.cwd.as_deref(), Some(Path::new("/Users/alice/dev/hitty")));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn probed_cwd_declines_to_speak_for_a_remote_pane() {
        let mut st = test_state(true);
        st.remote = Some(RemoteContext {
            kind: RemoteKind::Ssh,
            argv: vec!["ssh".into(), "build-box".into()],
            target: "build-box".into(),
        });
        st.cwd = None;
        let (tx, rx) = mpsc::channel();
        st.subscriber = Some(tx);

        apply_probed_cwd(&mut st, Some(PathBuf::from("/Users/alice/dev/hitty")));

        assert_eq!(st.cwd, None);
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn ssh_exit_restores_local_cwd_without_another_prompt() {
        let mut st = test_state(true);
        let local = PathBuf::from("/work/repo");
        st.cwd = Some(local.clone());
        let (tx, rx) = mpsc::channel();
        st.subscriber = Some(tx);
        apply_remote_context(
            &mut st,
            Some(RemoteContext {
                kind: RemoteKind::Ssh,
                argv: vec!["ssh".into(), "dev".into()],
                target: "dev".into(),
            }),
        );
        assert!(matches!(
            rx.try_recv(),
            Ok(DaemonMsg::RemoteContext(Some(_)))
        ));
        assert_eq!(st.cwd, None);
        st.cwd = Some(PathBuf::from("/remote"));
        apply_remote_context(&mut st, None);
        assert!(matches!(rx.try_recv(), Ok(DaemonMsg::RemoteContext(None))));
        assert_eq!(st.cwd, Some(local.clone()));
        assert!(matches!(rx.try_recv(), Ok(DaemonMsg::Cwd(path)) if path == local));
    }

    #[test]
    fn probed_cwd_absent_leaves_the_reported_cwd_alone() {
        let mut st = test_state(true);
        st.cwd = Some(PathBuf::from("/work"));
        let (tx, rx) = mpsc::channel();
        st.subscriber = Some(tx);

        apply_probed_cwd(&mut st, None);

        assert_eq!(st.cwd.as_deref(), Some(Path::new("/work")));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn attach_replays_state_in_order_and_installs_subscriber() {
        let mut st = test_state(true);
        st.ring.append(b"screen");
        st.cwd = Some(PathBuf::from("/work"));

        let (tx, rx) = mpsc::channel();
        let epoch = attach_subscriber(&mut st, tx);
        assert_eq!(epoch, 1);
        assert!(st.subscriber.is_some());
        assert!(matches!(rx.try_recv(), Ok(DaemonMsg::Size(_))));
        assert!(matches!(rx.try_recv(), Ok(DaemonMsg::Snapshot(b)) if b == b"screen"));
        assert!(
            matches!(rx.try_recv(), Ok(DaemonMsg::Cwd(p)) if p.as_path() == std::path::Path::new("/work"))
        );
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn foreground_app_reports_changes_and_replays_on_attach() {
        use crate::core::foreground_app::ForegroundApp;

        let mut st = test_state(true);
        let (tx, rx) = mpsc::channel();
        attach_subscriber(&mut st, tx);
        rx.try_iter().for_each(drop);

        apply_foreground_app(&mut st, Some(ForegroundApp::Herdr));
        assert!(matches!(
            rx.try_recv(),
            Ok(DaemonMsg::ForegroundApp(Some(ForegroundApp::Herdr)))
        ));
        apply_foreground_app(&mut st, Some(ForegroundApp::Herdr));
        assert!(rx.try_recv().is_err());

        let (reconnect, replay) = mpsc::channel();
        attach_subscriber(&mut st, reconnect);
        assert!(
            replay
                .try_iter()
                .any(|message| message == DaemonMsg::ForegroundApp(Some(ForegroundApp::Herdr)))
        );

        apply_foreground_app(&mut st, None);
        assert!(matches!(
            rx.try_recv(),
            Err(mpsc::TryRecvError::Disconnected)
        ));
        assert!(matches!(
            replay.try_recv(),
            Ok(DaemonMsg::ForegroundApp(None))
        ));
    }

    #[test]
    fn a_plain_prompt_requires_an_agent_that_owns_input_even_without_hooks() {
        use crate::core::cli_agent::{AgentSessionState, AgentStatus, CLIAgent};
        let mut st = test_state(true);
        assert!(check_prompt_target(&st, false).is_err());
        st.agent = Some(CLIAgent::Codex);
        assert!(check_prompt_target(&st, false).is_ok());
        apply_agent_input_suspended(&mut st, true);
        assert!(check_prompt_target(&st, false).is_err());
        assert!(check_prompt_target(&st, true).is_err());
        apply_agent_input_suspended(&mut st, false);
        assert!(check_prompt_target(&st, false).is_ok());
        st.agent_session = Some(AgentSessionState {
            status: AgentStatus::Waiting,
            ..Default::default()
        });
        let err = check_prompt_target(&st, true).unwrap_err().to_string();
        assert!(err.contains("text was pasted"), "{err}");
        assert!(!err.contains("nothing was sent"), "{err}");
    }

    #[test]
    fn agent_input_suspension_replays_without_clearing_session() {
        use crate::core::cli_agent::CLIAgent;
        let mut st = test_state(true);
        st.agent = Some(CLIAgent::Codex);
        let (tx, rx) = std::sync::mpsc::channel();
        st.subscriber = Some(tx);
        apply_agent_input_suspended(&mut st, true);
        assert_eq!(rx.try_recv().unwrap(), DaemonMsg::AgentInputSuspended(true));
        apply_agent_input_suspended(&mut st, true);
        assert!(rx.try_recv().is_err());
        assert_eq!(st.agent, Some(CLIAgent::Codex));
        let (tx, rx) = std::sync::mpsc::channel();
        replay_state(&st, &tx);
        assert!(
            rx.try_iter()
                .any(|m| m == DaemonMsg::AgentInputSuspended(true))
        );
        apply_agent_input_suspended(&mut st, false);
        assert_eq!(st.agent, Some(CLIAgent::Codex));
    }

    #[test]
    fn attach_replays_initial_cwd_even_before_shell_reports_osc7() {
        let mut st = test_state(true);
        st.cwd = Some(PathBuf::from("/Users/alice/clone/hitty"));

        let (tx, rx) = mpsc::channel();
        attach_subscriber(&mut st, tx);

        assert!(matches!(rx.try_recv(), Ok(DaemonMsg::Size(_))));
        assert!(matches!(rx.try_recv(), Ok(DaemonMsg::Snapshot(_))));
        assert!(
            matches!(rx.try_recv(), Ok(DaemonMsg::Cwd(p)) if p == PathBuf::from("/Users/alice/clone/hitty"))
        );
    }

    #[test]
    fn attach_to_a_dead_pane_replays_exited() {
        let mut st = test_state(false);
        st.ring.append(b"final screen");

        let (tx, rx) = mpsc::channel();
        attach_subscriber(&mut st, tx);
        assert!(matches!(rx.try_recv(), Ok(DaemonMsg::Size(_))));
        assert!(matches!(rx.try_recv(), Ok(DaemonMsg::Snapshot(_))));
        assert!(matches!(
            rx.try_recv(),
            Ok(DaemonMsg::Exited { code: None })
        ));
    }

    fn drain(rx: &mpsc::Receiver<DaemonMsg>) -> Vec<DaemonMsg> {
        let mut got = Vec::new();
        while let Ok(msg) = rx.try_recv() {
            got.push(msg);
        }
        got
    }

    #[test]
    fn observe_replays_state_without_displacing_the_controller() {
        let mut st = test_state(true);
        st.ring.append(b"screen");
        st.cwd = Some(PathBuf::from("/work"));

        let (controller_tx, controller_rx) = mpsc::channel();
        let epoch = attach_subscriber(&mut st, controller_tx);
        drain(&controller_rx);

        let (observer_tx, observer_rx) = mpsc::channel();
        let id = observe_subscriber(&mut st, observer_tx, Arc::new(OutputGate::new()));
        assert_eq!(
            st.subscriber_epoch, epoch,
            "observing must not bump the controller epoch"
        );
        assert!(st.subscriber.is_some(), "the controller keeps its seat");

        assert!(matches!(observer_rx.try_recv(), Ok(DaemonMsg::Size(_))));
        assert!(matches!(observer_rx.try_recv(), Ok(DaemonMsg::Snapshot(b)) if b == b"screen"));
        assert!(
            matches!(observer_rx.try_recv(), Ok(DaemonMsg::Cwd(p)) if p == PathBuf::from("/work"))
        );
        assert!(
            controller_rx.try_recv().is_err(),
            "an observer joining must be invisible to the controller"
        );

        notify(&mut st, DaemonMsg::Output(b"tick".to_vec()));
        assert!(matches!(controller_rx.try_recv(), Ok(DaemonMsg::Output(b)) if b == b"tick"));
        assert!(matches!(observer_rx.try_recv(), Ok(DaemonMsg::Output(b)) if b == b"tick"));

        st.observers.retain(|obs| obs.id != id);
        notify(&mut st, DaemonMsg::Output(b"tock".to_vec()));
        assert!(matches!(controller_rx.try_recv(), Ok(DaemonMsg::Output(_))));
        assert!(
            observer_rx.try_recv().is_err(),
            "a departed observer hears nothing"
        );
    }

    #[test]
    fn a_new_controller_preempts_the_old_while_observers_survive() {
        let mut st = test_state(true);

        let (first_tx, first_rx) = mpsc::channel();
        let first_epoch = attach_subscriber(&mut st, first_tx);
        drain(&first_rx);

        let (observer_tx, observer_rx) = mpsc::channel();
        observe_subscriber(&mut st, observer_tx, Arc::new(OutputGate::new()));
        drain(&observer_rx);

        let (second_tx, second_rx) = mpsc::channel();
        let second_epoch = attach_subscriber(&mut st, second_tx);
        assert!(second_epoch > first_epoch);
        drain(&second_rx);

        notify(&mut st, DaemonMsg::Output(b"live".to_vec()));
        assert!(
            matches!(first_rx.try_recv(), Err(mpsc::TryRecvError::Disconnected)),
            "the preempted controller's channel must be gone, exactly as before"
        );
        assert!(matches!(second_rx.try_recv(), Ok(DaemonMsg::Output(b)) if b == b"live"));
        assert!(
            matches!(observer_rx.try_recv(), Ok(DaemonMsg::Output(b)) if b == b"live"),
            "a controller handover must not evict read-only observers"
        );

        if st.subscriber_epoch == first_epoch {
            st.subscriber = None;
        }
        assert!(
            st.subscriber.is_some(),
            "a stale epoch's detach must not unseat the new controller"
        );
    }

    #[test]
    fn a_gone_observer_is_pruned_on_the_next_broadcast() {
        let mut st = test_state(true);
        let (observer_tx, observer_rx) = mpsc::channel();
        observe_subscriber(&mut st, observer_tx, Arc::new(OutputGate::new()));
        drop(observer_rx);

        notify(&mut st, DaemonMsg::Output(b"x".to_vec()));
        assert!(
            st.observers.is_empty(),
            "a dead observer must not accumulate"
        );
    }

    #[test]
    fn a_stalled_observer_is_dropped_at_its_budget_while_the_controller_streams_on() {
        let mut st = test_state(true);
        let (controller_tx, controller_rx) = mpsc::channel();
        attach_subscriber(&mut st, controller_tx);
        drain(&controller_rx);

        let (observer_tx, observer_rx) = mpsc::channel();
        observe_subscriber(&mut st, observer_tx, Arc::new(OutputGate::new()));
        drain(&observer_rx);

        let pane_gate = OutputGate::new();
        let chunk = vec![b'x'; 1024 * 1024];
        let sends = (OBSERVER_BUDGET / chunk.len() as i64) as usize + 2;
        for _ in 0..sends {
            fan_out_output(&mut st, &chunk, Vec::new(), &pane_gate);
            pane_gate.sub(chunk.len());
        }

        assert!(
            st.observers.is_empty(),
            "an observer past its budget must be pruned"
        );
        let mut controller_bytes = 0usize;
        while let Ok(DaemonMsg::Output(b)) = controller_rx.try_recv() {
            controller_bytes += b.len();
        }
        assert_eq!(
            controller_bytes,
            sends * chunk.len(),
            "the controller stream must stay complete"
        );
        let mut observer_bytes = 0i64;
        while let Ok(DaemonMsg::Output(b)) = observer_rx.try_recv() {
            observer_bytes += b.len() as i64;
        }
        assert!(
            observer_bytes <= OBSERVER_BUDGET,
            "a stalled observer must never hold more than its budget, held {observer_bytes}"
        );
    }

    #[test]
    fn a_draining_observer_under_the_cap_stays_subscribed() {
        let mut st = test_state(true);
        let (observer_tx, observer_rx) = mpsc::channel();
        let observer_gate = Arc::new(OutputGate::new());
        observe_subscriber(&mut st, observer_tx, observer_gate.clone());
        drain(&observer_rx);

        let pane_gate = OutputGate::new();
        let chunk = vec![b'y'; 1024 * 1024];
        let sends = (OBSERVER_BUDGET / chunk.len() as i64) as usize * 3;
        let mut got = 0usize;
        for _ in 0..sends {
            fan_out_output(&mut st, &chunk, Vec::new(), &pane_gate);
            pane_gate.sub(chunk.len());
            while let Ok(DaemonMsg::Output(b)) = observer_rx.try_recv() {
                observer_gate.sub(b.len());
                got += b.len();
            }
        }
        assert_eq!(
            st.observers.len(),
            1,
            "an observer that keeps draining must stay subscribed"
        );
        assert_eq!(got, sends * chunk.len(), "and must miss no bytes");
    }

    #[test]
    fn resize_echoes_size_to_the_controller_between_old_and_new_output() {
        let mut st = test_state(true);
        let (controller_tx, controller_rx) = mpsc::channel();
        attach_subscriber(&mut st, controller_tx);
        drain(&controller_rx);

        let pane_gate = OutputGate::new();
        fan_out_output(&mut st, b"old-width bytes", Vec::new(), &pane_gate);
        resize_state(&mut st, ws(120, 30));
        fan_out_output(&mut st, b"new-width bytes", Vec::new(), &pane_gate);

        match controller_rx.try_recv().unwrap() {
            DaemonMsg::Output(b) => assert_eq!(b, b"old-width bytes"),
            other => panic!("expected the pre-resize Output first, got {other:?}"),
        }
        match controller_rx.try_recv().unwrap() {
            DaemonMsg::Size(size) => assert_eq!((size.cols, size.rows), (120, 30)),
            other => panic!("expected the Size echo in stream order, got {other:?}"),
        }
        match controller_rx.try_recv().unwrap() {
            DaemonMsg::Output(b) => assert_eq!(b, b"new-width bytes"),
            other => panic!("expected the post-resize Output last, got {other:?}"),
        }
    }

    #[test]
    fn death_notifies_observers_but_only_controllers_defer_the_reap() {
        let with_observer_only = Arc::new(Mutex::new(test_state(true)));
        let (observer_tx, observer_rx) = mpsc::channel();
        observe_subscriber(
            &mut with_observer_only.lock().unwrap(),
            observer_tx,
            Arc::new(OutputGate::new()),
        );
        drain(&observer_rx);
        let (dead_tx, dead_rx) = mpsc::channel();
        DeathReporter::new(move || dead_tx.send(()).unwrap())
            .report(&with_observer_only, &AtomicBool::new(false));
        assert!(matches!(
            observer_rx.try_recv(),
            Ok(DaemonMsg::Exited { code: None })
        ));
        assert!(
            dead_rx.try_recv().is_ok(),
            "read-only observers must not keep a dead pane in the registry"
        );

        let with_both = Arc::new(Mutex::new(test_state(true)));
        let (controller_tx, controller_rx) = mpsc::channel();
        let (observer_tx, observer_rx) = mpsc::channel();
        {
            let mut st = with_both.lock().unwrap();
            attach_subscriber(&mut st, controller_tx);
            observe_subscriber(&mut st, observer_tx, Arc::new(OutputGate::new()));
        }
        drain(&controller_rx);
        drain(&observer_rx);
        let (dead_tx, dead_rx) = mpsc::channel();
        DeathReporter::new(move || dead_tx.send(()).unwrap())
            .report(&with_both, &AtomicBool::new(false));
        assert!(matches!(
            controller_rx.try_recv(),
            Ok(DaemonMsg::Exited { code: None })
        ));
        assert!(matches!(
            observer_rx.try_recv(),
            Ok(DaemonMsg::Exited { code: None })
        ));
        assert!(
            dead_rx.try_recv().is_err(),
            "an attached death is still the detach path's to reclaim"
        );
    }

    #[test]
    fn runtime_status_is_scoped_to_the_agent_and_keeps_hook_history_separate() {
        use crate::core::cli_agent::{AgentStatus, CLIAgent, CoreAgentReport};
        let mut st = test_state(true);
        st.core_report = Some(CoreAgentReport {
            state: "working".into(),
            app: Some("claude".into()),
            turn: Some(7),
            ..Default::default()
        });
        assert!(agent_state_snapshot(&st).is_none());
        st.agent = Some(CLIAgent::Codex);
        assert!(agent_state_snapshot(&st).is_none());
        st.agent = Some(CLIAgent::Claude);
        let snap = agent_state_snapshot(&st).unwrap();
        assert_eq!(
            snap.state.core.unwrap().status(),
            Some(AgentStatus::Working)
        );
        assert!(!snap.state.rich);
        assert_eq!(snap.turns, 0);
        assert!(st.agent_session.is_none());
        apply_agent(&mut st, None);
        assert!(st.core_report.is_none());
    }

    #[test]
    fn agent_state_snapshot_reports_only_panes_with_a_session() {
        use crate::core::cli_agent::{AgentSessionState, AgentStatus, CLIAgent};

        let mut st = test_state(true);
        st.id = 42;
        assert_eq!(agent_state_snapshot(&st), None);

        st.agent = Some(CLIAgent::Claude);
        assert_eq!(
            agent_state_snapshot(&st),
            None,
            "a detected agent without session state is not yet a fact worth listing"
        );

        st.agent_session = Some(AgentSessionState {
            status: AgentStatus::Waiting,
            session_id: Some("sess-1".into()),
            ..Default::default()
        });
        let snap = agent_state_snapshot(&st).expect("a session state is the fact");
        assert_eq!(snap.pane_id, 42);
        assert_eq!(snap.agent, Some(CLIAgent::Claude));
        assert_eq!(snap.state.status, AgentStatus::Waiting);
        assert_eq!(snap.state.session_id.as_deref(), Some("sess-1"));
    }

    #[test]
    fn reader_eof_with_subscriber_sends_exited_not_on_dead() {
        let state = Arc::new(Mutex::new(test_state(true)));
        let (sub_tx, sub_rx) = mpsc::channel();
        state.lock().unwrap().subscriber = Some(sub_tx);
        let dead = Arc::new(AtomicBool::new(false));
        let dead_flag = dead.clone();

        let handle = DaemonPane::spawn_reader(
            state.clone(),
            Arc::new(AtomicBool::new(false)),
            Arc::new(OutputGate::new()),
            Box::new(std::io::Cursor::new(b"tail".to_vec())),
            null_writer(),
            StartupQuery::new(false),
            |_| false,
            ForegroundProbes {
                remote: Box::new(|| None),
                agent: Box::new(|| None),
                app: Box::new(|| None),
                cwd: Box::new(|| None),
            },
            Arc::new(DeathReporter::new(move || {
                dead_flag.store(true, Ordering::SeqCst)
            })),
        );
        handle.join().unwrap();

        assert!(!state.lock().unwrap().alive);
        assert_eq!(state.lock().unwrap().ring.flatten(), b"tail");
        assert!(matches!(sub_rx.try_recv(), Ok(DaemonMsg::Output(b)) if b == b"tail"));
        assert!(matches!(
            sub_rx.try_recv(),
            Ok(DaemonMsg::Exited { code: None })
        ));
        assert!(
            !dead.load(Ordering::SeqCst),
            "an attached death is the detach path's to reclaim, not on_dead's"
        );
    }

    #[cfg(windows)]
    #[test]
    fn closing_conpty_waits_for_delayed_reader_output_before_exit() {
        /// A master whose destruction opens the simulated ConPTY output pipe.
        /// The production `ConPtyMasterPty` performs the equivalent transition
        /// by calling `ClosePseudoConsole` from its destructor.
        struct SignallingMaster {
            released: Arc<(Mutex<bool>, Condvar)>,
        }

        impl Drop for SignallingMaster {
            fn drop(&mut self) {
                let (lock, ready) = &*self.released;
                *lock.lock().unwrap() = true;
                ready.notify_all();
            }
        }

        impl MasterPty for SignallingMaster {
            fn resize(&self, _size: PtySize) -> anyhow::Result<()> {
                Ok(())
            }

            fn get_size(&self) -> anyhow::Result<PtySize> {
                Ok(PtySize::default())
            }

            fn try_clone_reader(&self) -> anyhow::Result<Box<dyn Read + Send>> {
                Ok(Box::new(std::io::empty()))
            }

            fn take_writer(&self) -> anyhow::Result<Box<dyn Write + Send>> {
                Ok(Box::new(std::io::sink()))
            }
        }

        /// Models a reader that stays delayed well past any plausible grace
        /// period, then receives a final output chunk followed by EOF.
        struct DelayedTailReader {
            released: Arc<(Mutex<bool>, Condvar)>,
            tail: std::io::Cursor<Vec<u8>>,
            delayed: bool,
        }

        impl Read for DelayedTailReader {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                if !self.delayed {
                    let (lock, ready) = &*self.released;
                    let mut released = lock.lock().unwrap();
                    while !*released {
                        released = ready.wait(released).unwrap();
                    }
                    drop(released);
                    std::thread::sleep(Duration::from_millis(800));
                    self.delayed = true;
                }
                self.tail.read(buf)
            }
        }

        let released = Arc::new((Mutex::new(false), Condvar::new()));
        let master: Mutex<Option<Box<dyn MasterPty + Send>>> =
            Mutex::new(Some(Box::new(SignallingMaster {
                released: released.clone(),
            })));
        let state = Arc::new(Mutex::new(test_state(true)));
        let (sub_tx, sub_rx) = mpsc::channel();
        state.lock().unwrap().subscriber = Some(sub_tx);

        let reader = DaemonPane::spawn_reader(
            state,
            Arc::new(AtomicBool::new(false)),
            Arc::new(OutputGate::new()),
            Box::new(DelayedTailReader {
                released,
                tail: std::io::Cursor::new(b"final output".to_vec()),
                delayed: false,
            }),
            null_writer(),
            StartupQuery::new(false),
            |_| false,
            ForegroundProbes {
                remote: Box::new(|| None),
                agent: Box::new(|| None),
                app: Box::new(|| None),
                cwd: Box::new(|| None),
            },
            Arc::new(DeathReporter::new(|| {})),
        );

        close_pty_master(&master);
        assert!(
            sub_rx.recv_timeout(Duration::from_millis(600)).is_err(),
            "closing the master must not publish Exited while the reader is still delayed"
        );
        assert!(matches!(
            sub_rx.recv_timeout(Duration::from_secs(1)),
            Ok(DaemonMsg::Output(bytes)) if bytes == b"final output"
        ));
        assert!(matches!(
            sub_rx.recv_timeout(Duration::from_secs(1)),
            Ok(DaemonMsg::Exited { code: None })
        ));
        assert!(sub_rx.try_recv().is_err(), "no output may follow Exited");
        reader.join().unwrap();
    }

    /// An inert stand-in for the ConPTY master: releasing it is instant, which
    /// is what `ClosePseudoConsole` does once the pipe has no pending bytes.
    #[cfg(windows)]
    struct InertMaster;

    #[cfg(windows)]
    impl MasterPty for InertMaster {
        fn resize(&self, _size: PtySize) -> anyhow::Result<()> {
            Ok(())
        }

        fn get_size(&self) -> anyhow::Result<PtySize> {
            Ok(PtySize::default())
        }

        fn try_clone_reader(&self) -> anyhow::Result<Box<dyn Read + Send>> {
            Ok(Box::new(std::io::empty()))
        }

        fn take_writer(&self) -> anyhow::Result<Box<dyn Write + Send>> {
            Ok(Box::new(std::io::sink()))
        }
    }

    #[cfg(windows)]
    fn exit_drain_fixture() -> (
        Arc<Mutex<Option<Box<dyn MasterPty + Send>>>>,
        Arc<Mutex<PaneState>>,
        Arc<AtomicBool>,
        Arc<DeathReporter>,
        mpsc::Receiver<DaemonMsg>,
    ) {
        let state = Arc::new(Mutex::new(test_state(true)));
        let (sub_tx, sub_rx) = mpsc::channel();
        state.lock().unwrap().subscriber = Some(sub_tx);
        (
            Arc::new(Mutex::new(Some(
                Box::new(InertMaster) as Box<dyn MasterPty + Send>
            ))),
            state,
            Arc::new(AtomicBool::new(false)),
            Arc::new(DeathReporter::new(|| {})),
            sub_rx,
        )
    }

    /// A grandchild that inherited the ConPTY output pipe keeps it open after
    /// the shell is gone, so the reader never sees EOF and can never publish
    /// the exit. The monitor's drain window is the only thing that stops such
    /// a pane from reading as alive forever.
    #[cfg(windows)]
    #[test]
    fn a_pty_that_never_reaches_eof_still_reports_the_exit() {
        struct NeverEofReader;

        impl Read for NeverEofReader {
            fn read(&mut self, _buf: &mut [u8]) -> std::io::Result<usize> {
                // Long enough to outlast the window below, bounded so the
                // thread cannot outlive the test binary.
                std::thread::sleep(Duration::from_secs(5));
                Ok(0)
            }
        }

        let (master, state, shutting_down, death, sub_rx) = exit_drain_fixture();
        let _reader = DaemonPane::spawn_reader(
            state.clone(),
            shutting_down.clone(),
            Arc::new(OutputGate::new()),
            Box::new(NeverEofReader),
            null_writer(),
            StartupQuery::new(false),
            |_| false,
            ForegroundProbes {
                remote: Box::new(|| None),
                agent: Box::new(|| None),
                app: Box::new(|| None),
                cwd: Box::new(|| None),
            },
            death.clone(),
        );

        drain_then_report(
            master,
            state,
            shutting_down,
            death,
            Duration::from_millis(50),
        );
        assert!(
            matches!(
                sub_rx.recv_timeout(Duration::from_secs(1)),
                Ok(DaemonMsg::Exited { code: None })
            ),
            "the monitor must report the exit once its drain window elapses"
        );
    }

    /// The ordinary case: EOF arrives, the reader reports, and the monitor
    /// neither waits out its window nor publishes a second `Exited`.
    #[cfg(windows)]
    #[test]
    fn the_exit_monitor_defers_to_the_reader_that_saw_eof() {
        let (master, state, shutting_down, death, sub_rx) = exit_drain_fixture();
        let reader = DaemonPane::spawn_reader(
            state.clone(),
            shutting_down.clone(),
            Arc::new(OutputGate::new()),
            Box::new(std::io::empty()),
            null_writer(),
            StartupQuery::new(false),
            |_| false,
            ForegroundProbes {
                remote: Box::new(|| None),
                agent: Box::new(|| None),
                app: Box::new(|| None),
                cwd: Box::new(|| None),
            },
            death.clone(),
        );

        let started = std::time::Instant::now();
        drain_then_report(master, state, shutting_down, death, Duration::from_secs(30));
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "the monitor must stop waiting as soon as the reader has reported"
        );
        assert!(matches!(
            sub_rx.recv_timeout(Duration::from_secs(1)),
            Ok(DaemonMsg::Exited { code: None })
        ));
        assert!(
            sub_rx.try_recv().is_err(),
            "the idempotent reporter must not publish a second Exited"
        );
        reader.join().unwrap();
    }

    /// Issue #213 end-to-end at the reader: a chunk carrying text plus a
    /// kitty graphics query and a transmit-and-display must (1) keep only the
    /// text in the replay ring and the `Output` frame, (2) write the `a=q` reply
    /// back to the PTY writer, and (3) forward the image out-of-band as an
    /// `Image` frame the client can decode.
    #[test]
    fn reader_strips_graphics_and_forwards_them_out_of_band() {
        use crate::core::kitty_graphics::Image;
        use base64::Engine as _;

        let state = Arc::new(Mutex::new(test_state(true)));
        let (sub_tx, sub_rx) = mpsc::channel();
        state.lock().unwrap().subscriber = Some(sub_tx);

        // A writer we can read back, to prove the query reply reached the PTY.
        #[derive(Clone)]
        struct SharedBuf(Arc<Mutex<Vec<u8>>>);
        impl Write for SharedBuf {
            fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(b);
                Ok(b.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let sink = Arc::new(Mutex::new(Vec::new()));
        let writer: Arc<Mutex<Box<dyn Write + Send>>> =
            Arc::new(Mutex::new(Box::new(SharedBuf(sink.clone()))));

        // One 1x1 opaque-red RGBA pixel, transmitted-and-displayed inline.
        let pixel = [0xffu8, 0x00, 0x00, 0xff];
        let b64 = base64::engine::general_purpose::STANDARD.encode(pixel);
        let stream = format!(
            "before\x1b_Gi=1,a=q,t=d,f=32,s=1,v=1;AAAA\x1b\\\
             mid\x1b_Ga=T,f=32,t=d,s=1,v=1,i=1;{b64}\x1b\\after"
        );

        let handle = DaemonPane::spawn_reader(
            state.clone(),
            Arc::new(AtomicBool::new(false)),
            Arc::new(OutputGate::new()),
            Box::new(std::io::Cursor::new(stream.into_bytes())),
            writer,
            StartupQuery::new(false),
            |_| false,
            ForegroundProbes {
                remote: Box::new(|| None),
                agent: Box::new(|| None),
                app: Box::new(|| None),
                cwd: Box::new(|| None),
            },
            Arc::new(DeathReporter::new(|| {})),
        );
        handle.join().unwrap();

        // (1) The ring holds the text, none of the graphics bytes.
        assert_eq!(state.lock().unwrap().ring.flatten(), b"beforemidafter");
        // (2) The query reply went to the PTY writer.
        assert_eq!(sink.lock().unwrap().as_slice(), b"\x1b_Gi=1;OK\x1b\\");
        // (3) The subscriber sees the passthrough and the image *in stream order*:
        // the text before the image, then the image at its cursor cell, then the
        // text after it. The `a=q` reply splits "before" from "mid" into two
        // Output frames; the image sits between "mid" and "after".
        assert!(matches!(sub_rx.try_recv(), Ok(DaemonMsg::Output(b)) if b == b"before"));
        assert!(matches!(sub_rx.try_recv(), Ok(DaemonMsg::Output(b)) if b == b"mid"));
        match sub_rx.try_recv() {
            Ok(DaemonMsg::Image(frame)) => {
                let img = Image::decode_frame(&frame).expect("decodable image frame");
                assert_eq!(img.id, 1);
                assert_eq!((img.width, img.height), (1, 1));
                assert_eq!(img.to_rgba8().unwrap(), pixel);
            }
            other => panic!("expected Image frame, got {other:?}"),
        }
        assert!(matches!(sub_rx.try_recv(), Ok(DaemonMsg::Output(b)) if b == b"after"));
    }

    /// A kitty delete (`a=d`) is lifted out and forwarded as a `DeleteImage`
    /// selector, leaving the surrounding text intact in the ring.
    #[test]
    fn reader_forwards_graphics_deletes() {
        let state = Arc::new(Mutex::new(test_state(true)));
        let (sub_tx, sub_rx) = mpsc::channel();
        state.lock().unwrap().subscriber = Some(sub_tx);

        let handle = DaemonPane::spawn_reader(
            state.clone(),
            Arc::new(AtomicBool::new(false)),
            Arc::new(OutputGate::new()),
            Box::new(std::io::Cursor::new(b"x\x1b_Ga=d,d=A\x1b\\y".to_vec())),
            null_writer(),
            StartupQuery::new(false),
            |_| false,
            ForegroundProbes {
                remote: Box::new(|| None),
                agent: Box::new(|| None),
                app: Box::new(|| None),
                cwd: Box::new(|| None),
            },
            Arc::new(DeathReporter::new(|| {})),
        );
        handle.join().unwrap();

        assert_eq!(state.lock().unwrap().ring.flatten(), b"xy");
        // In stream order: text before the delete, the delete, then text after.
        assert!(matches!(sub_rx.try_recv(), Ok(DaemonMsg::Output(b)) if b == b"x"));
        match sub_rx.try_recv() {
            Ok(DaemonMsg::DeleteImage(sel)) => {
                let d = ImageDelete::decode(&sel).unwrap();
                assert_eq!(d.target, b'A');
            }
            other => panic!("expected DeleteImage, got {other:?}"),
        }
        assert!(matches!(sub_rx.try_recv(), Ok(DaemonMsg::Output(b)) if b == b"y"));
    }

    #[test]
    fn push_image_frame_drops_over_max_frame() {
        let mut frames = Vec::new();
        // At the limit: queued.
        push_image_frame(&mut frames, vec![0u8; MAX_FRAME]);
        // Over the limit: dropped, so the writer's fatal `write_frame` error
        // (which would disconnect the client) is never reached.
        push_image_frame(&mut frames, vec![0u8; MAX_FRAME + 1]);
        assert_eq!(frames.len(), 1, "only the in-budget frame is queued");
        assert!(matches!(&frames[0], GraphicsFrame::Image(f) if f.len() == MAX_FRAME));
    }

    #[test]
    fn ssh_exit_and_a_new_local_cwd_in_one_read_keep_the_new_directory() {
        let state = Arc::new(Mutex::new(test_state(true)));
        state.lock().unwrap().cwd = Some(PathBuf::from("/local"));
        let reads = std::io::Cursor::new(b"\x1b]7;file://host/remote\x07")
            .chain(std::io::Cursor::new(b"\x1b]7;file://host/next\x07"));
        let first = AtomicBool::new(true);
        DaemonPane::spawn_reader(
            state.clone(),
            Arc::new(AtomicBool::new(false)),
            Arc::new(OutputGate::new()),
            Box::new(reads),
            null_writer(),
            StartupQuery::new(false),
            |_| false,
            ForegroundProbes {
                remote: Box::new(move || {
                    first.swap(false, Ordering::SeqCst).then(|| RemoteContext {
                        kind: RemoteKind::Ssh,
                        argv: vec!["ssh".into(), "dev".into()],
                        target: "dev".into(),
                    })
                }),
                agent: Box::new(|| None),
                app: Box::new(|| None),
                cwd: Box::new(|| None),
            },
            Arc::new(DeathReporter::new(|| {})),
        )
        .join()
        .unwrap();

        let st = state.lock().unwrap();
        assert!(st.remote.is_none());
        assert_eq!(st.cwd.as_deref(), Some(Path::new("/next")));
    }

    #[test]
    fn reader_poll_applies_the_probed_cwd() {
        let state = Arc::new(Mutex::new(test_state(true)));
        let (sub_tx, sub_rx) = mpsc::channel();
        {
            let mut st = state.lock().unwrap();
            st.cwd = Some(PathBuf::from("/Users/alice"));
            st.subscriber = Some(sub_tx);
        }

        let handle = DaemonPane::spawn_reader(
            state.clone(),
            Arc::new(AtomicBool::new(false)),
            Arc::new(OutputGate::new()),
            Box::new(std::io::Cursor::new(b"alice@host ~ % ".to_vec())),
            null_writer(),
            StartupQuery::new(false),
            |_| false,
            ForegroundProbes {
                remote: Box::new(|| None),
                agent: Box::new(|| None),
                app: Box::new(|| None),
                cwd: Box::new(|| Some(PathBuf::from("/Users/alice/dev/hitty"))),
            },
            Arc::new(DeathReporter::new(|| {})),
        );
        handle.join().unwrap();

        assert_eq!(
            state.lock().unwrap().cwd.as_deref(),
            Some(Path::new("/Users/alice/dev/hitty"))
        );
        assert!(matches!(sub_rx.try_recv(), Ok(DaemonMsg::Output(_))));
        assert!(
            matches!(sub_rx.try_recv(), Ok(DaemonMsg::Cwd(p)) if p == PathBuf::from("/Users/alice/dev/hitty"))
        );
    }

    #[test]
    fn reader_eof_without_subscriber_fires_on_dead() {
        let state = Arc::new(Mutex::new(test_state(true)));
        let (dead_tx, dead_rx) = mpsc::channel();

        let handle = DaemonPane::spawn_reader(
            state.clone(),
            Arc::new(AtomicBool::new(false)),
            Arc::new(OutputGate::new()),
            Box::new(std::io::Cursor::new(Vec::new())),
            null_writer(),
            StartupQuery::new(false),
            |_| false,
            ForegroundProbes {
                remote: Box::new(|| None),
                agent: Box::new(|| None),
                app: Box::new(|| None),
                cwd: Box::new(|| None),
            },
            Arc::new(DeathReporter::new(move || dead_tx.send(()).unwrap())),
        );
        handle.join().unwrap();

        assert!(!state.lock().unwrap().alive);
        assert!(dead_rx.try_recv().is_ok(), "unattached death → on_dead");
    }

    #[test]
    fn reader_eof_during_shutdown_is_silent() {
        let state = Arc::new(Mutex::new(test_state(true)));
        let dead = Arc::new(AtomicBool::new(false));
        let dead_flag = dead.clone();

        let handle = DaemonPane::spawn_reader(
            state.clone(),
            Arc::new(AtomicBool::new(true)),
            Arc::new(OutputGate::new()),
            Box::new(std::io::Cursor::new(Vec::new())),
            null_writer(),
            StartupQuery::new(false),
            |_| false,
            ForegroundProbes {
                remote: Box::new(|| None),
                agent: Box::new(|| None),
                app: Box::new(|| None),
                cwd: Box::new(|| None),
            },
            Arc::new(DeathReporter::new(move || {
                dead_flag.store(true, Ordering::SeqCst)
            })),
        );
        handle.join().unwrap();

        assert!(!state.lock().unwrap().alive);
        assert!(!dead.load(Ordering::SeqCst));
    }

    #[test]
    fn death_reporter_notifies_once_across_racing_callers() {
        let state = Arc::new(Mutex::new(test_state(true)));
        let (sub_tx, sub_rx) = mpsc::channel();
        state.lock().unwrap().subscriber = Some(sub_tx);
        let shutting_down = AtomicBool::new(false);
        let calls = Arc::new(AtomicBool::new(false));
        let calls_flag = calls.clone();
        let death = DeathReporter::new(move || calls_flag.store(true, Ordering::SeqCst));

        death.report(&state, &shutting_down);
        death.report(&state, &shutting_down);

        assert!(!state.lock().unwrap().alive);
        assert!(matches!(
            sub_rx.try_recv(),
            Ok(DaemonMsg::Exited { code: None })
        ));
        assert!(
            sub_rx.try_recv().is_err(),
            "a second report must not re-notify"
        );
    }

    #[test]
    fn death_reporter_fires_on_dead_at_most_once() {
        let state = Arc::new(Mutex::new(test_state(true)));
        let shutting_down = AtomicBool::new(false);
        let (dead_tx, dead_rx) = mpsc::channel();
        let death = DeathReporter::new(move || dead_tx.send(()).unwrap());

        death.report(&state, &shutting_down);
        death.report(&state, &shutting_down);

        assert!(dead_rx.try_recv().is_ok(), "unattached death → on_dead");
        assert!(dead_rx.try_recv().is_err(), "on_dead must fire only once");
    }

    #[test]
    fn pane_environment_advertises_the_terminal_under_the_standard_names() {
        let env: std::collections::HashMap<_, _> = pane_environment(
            &std::collections::HashMap::new(),
            false,
            7,
            Some("ws-main"),
            "/bin/zsh",
        )
        .into_iter()
        .collect();
        let version = env!("CARGO_PKG_VERSION");

        assert_eq!(env.get("TERM_PROGRAM").map(String::as_str), Some("hitty"));
        assert_eq!(
            env.get("TERM_PROGRAM_VERSION").map(String::as_str),
            Some(version)
        );
        assert_eq!(
            env.get(crate::core::agent_hooks::HITTY_ENV_MARKER)
                .map(String::as_str),
            Some(version)
        );
        assert_eq!(
            env.get("TERM").map(String::as_str),
            Some("xterm-256color"),
            "terminfo name is what the pane's decoder actually implements"
        );
    }

    #[test]
    fn pane_environment_hands_the_shell_its_own_address() {
        let env: std::collections::HashMap<_, _> = pane_environment(
            &std::collections::HashMap::new(),
            false,
            42,
            Some("ws-main"),
            "/bin/zsh",
        )
        .into_iter()
        .collect();

        assert_eq!(
            env.get(HITTY_PANE_ENV).map(String::as_str),
            Some("42"),
            "a CLI inside the pane needs its own pane id for address-free verbs"
        );
        assert_eq!(
            env.get(HITTY_WS_ENV).map(String::as_str),
            Some("ws-main"),
            "the workspace the spawn was filed under rides into the shell"
        );
        match config_dir_env() {
            Some(dir) => assert_eq!(
                env.get(HITTY_CONFIG_DIR_ENV),
                Some(&dir),
                "the shell is told which config dir this server runs on, so a CLI \
                 there resolves both endpoints the same way the server opened them"
            ),
            None => assert!(
                !env.contains_key(HITTY_CONFIG_DIR_ENV),
                "no resolvable config dir must not inject an empty HITTY_CONFIG_DIR"
            ),
        }

        let unfiled: std::collections::HashMap<_, _> = pane_environment(
            &std::collections::HashMap::new(),
            false,
            42,
            None,
            "/bin/zsh",
        )
        .into_iter()
        .collect();
        assert!(
            !unfiled.contains_key(HITTY_WS_ENV),
            "a pane outside any workspace must not claim one"
        );
    }

    #[cfg(unix)]
    #[test]
    fn pane_environment_names_the_shell_the_pane_actually_runs() {
        // The reported bug: a pane running fish still advertised the passwd
        // login shell, so tmux, `sudo -s` and agents inside it all picked zsh.
        let env: std::collections::HashMap<_, _> = pane_environment(
            &std::collections::HashMap::new(),
            false,
            1,
            None,
            "/opt/homebrew/bin/fish",
        )
        .into_iter()
        .collect();

        assert_eq!(
            env.get(SHELL_ENV).map(String::as_str),
            Some("/opt/homebrew/bin/fish"),
            "$SHELL must name the shell the pane is actually running"
        );
    }

    #[cfg(unix)]
    #[test]
    fn an_unconfigured_pane_still_announces_the_shell_it_runs() {
        // No configured shell means the pane runs the login shell, and naming
        // it is both harmless and correct: it is what the pane is running.
        let cmd = build_shell_command(
            None,
            &Some(PathBuf::from("/tmp")),
            1,
            None,
            &crate::core::config::Config::default(),
        )
        .expect("build default shell command")
        .0;
        let shell = cmd
            .get_env(SHELL_ENV)
            .and_then(|v| v.to_str())
            .map(str::to_string)
            .expect("the default shell resolves to an absolute path");

        assert!(
            shell.starts_with('/'),
            "$SHELL must be an absolute path, got {shell}"
        );
        assert_eq!(
            shell,
            default_shell_name(&CommandBuilder::new_default_prog()),
            "an unconfigured pane announces the very shell it was about to run"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_configured_shell_variable_outranks_the_shell_hitty_launched() {
        // Same precedence contract as TERM_PROGRAM: hitty describes the pane,
        // the user's own `env` block gets the last word.
        let configured = [("SHELL".to_string(), "/bin/ksh".to_string())]
            .into_iter()
            .collect();

        let applied: std::collections::HashMap<_, _> =
            pane_environment(&configured, false, 1, None, "/opt/homebrew/bin/fish")
                .into_iter()
                .collect();

        assert_eq!(applied.get(SHELL_ENV).map(String::as_str), Some("/bin/ksh"));
    }

    #[cfg(windows)]
    #[test]
    fn windows_panes_are_left_without_a_shell_variable() {
        let applied = pane_environment(
            &std::collections::HashMap::new(),
            false,
            1,
            None,
            r"C:\Program Files\PowerShell\7\pwsh.exe",
        );

        assert!(
            !applied
                .iter()
                .any(|(key, _)| key.eq_ignore_ascii_case(SHELL_ENV)),
            "$SHELL is a POSIX contract: the MSYS, Cygwin and WSL tools that \
             read it on Windows want a POSIX path, and a Windows one would \
             point them at a shell they cannot exec"
        );
    }

    #[test]
    fn shell_env_path_only_ever_answers_an_absolute_path() {
        let never = |_: &str| false;
        let path = || Some("/usr/local/bin:/usr/bin:relative/bin".to_string());

        assert_eq!(
            shell_env_path("/opt/homebrew/bin/fish", path, never).as_deref(),
            Some("/opt/homebrew/bin/fish"),
            "an absolute program is already the answer, PATH untouched"
        );
        assert_eq!(
            shell_env_path("fish", path, |c| c == "/usr/local/bin/fish").as_deref(),
            Some("/usr/local/bin/fish"),
            "a bare command must be resolved the way exec would resolve it"
        );
        assert_eq!(
            shell_env_path("fish", path, never),
            None,
            "an unresolvable bare command must leave $SHELL alone rather than \
             hand a consumer a name it may resolve differently"
        );
        assert_eq!(
            shell_env_path("./fish", path, |_| true),
            None,
            "a cwd-relative program is meaningless to a process with another cwd"
        );
        assert_eq!(shell_env_path("  ", path, |_| true), None);
        assert_eq!(
            shell_env_path("fish", || None, |_| true),
            None,
            "no PATH to search means nothing to promise"
        );
    }

    #[test]
    fn the_shell_we_announce_is_the_argv_we_are_about_to_exec() {
        let mut configured = CommandBuilder::new("/opt/homebrew/bin/fish");
        configured.args(["-l"]);
        assert_eq!(
            launched_shell_program(&configured, "/bin/zsh"),
            "/opt/homebrew/bin/fish",
            "a builder with an argv has already overruled whatever hitty resolved"
        );

        assert_eq!(
            launched_shell_program(&CommandBuilder::new_default_prog(), "/bin/zsh"),
            "/bin/zsh",
            "an untouched default prog is exactly what resolved_program describes"
        );
    }

    #[test]
    fn shell_env_path_ignores_relative_path_entries() {
        // A relative PATH entry resolves against the *pane's* cwd, which is not
        // ours, so it can never yield the absolute path $SHELL must hold.
        assert_eq!(
            shell_env_path("fish", || Some("bin:.".to_string()), |_| true),
            None
        );
    }

    #[test]
    fn pane_environment_lets_configured_env_override_identity_but_not_capability() {
        let configured = [
            ("TERM_PROGRAM", "iTerm.app"),
            ("TERM_PROGRAM_VERSION", "3.5.0"),
            ("TERM", "dumb"),
            ("COLORTERM", ""),
            ("EDITOR", "hx"),
        ]
        .iter()
        .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
        .collect();

        let applied: std::collections::HashMap<_, _> =
            pane_environment(&configured, false, 1, None, "/bin/zsh")
                .into_iter()
                .collect();

        assert_eq!(
            applied.get("TERM_PROGRAM").map(String::as_str),
            Some("iTerm.app")
        );
        assert_eq!(
            applied.get("TERM_PROGRAM_VERSION").map(String::as_str),
            Some("3.5.0")
        );
        assert_eq!(applied.get("EDITOR").map(String::as_str), Some("hx"));
        assert_eq!(
            applied.get("TERM").map(String::as_str),
            Some("xterm-256color")
        );
        assert_eq!(
            applied.get("COLORTERM").map(String::as_str),
            Some("truecolor")
        );
    }

    #[cfg(windows)]
    #[test]
    fn pane_environment_advertises_light_and_dark_backgrounds() {
        let empty = std::collections::HashMap::new();
        let light: std::collections::HashMap<_, _> =
            pane_environment(&empty, false, 1, None, "pwsh.exe")
                .into_iter()
                .collect();
        let dark: std::collections::HashMap<_, _> =
            pane_environment(&empty, true, 1, None, "pwsh.exe")
                .into_iter()
                .collect();

        assert_eq!(light.get("COLORFGBG").map(String::as_str), Some("0;15"));
        assert_eq!(dark.get("COLORFGBG").map(String::as_str), Some("15;0"));
    }

    #[cfg(windows)]
    #[test]
    fn configured_colorfgbg_wins_case_insensitively() {
        let configured = [("ColorFgBg".to_string(), "3;4".to_string())]
            .into_iter()
            .collect();
        let applied = pane_environment(&configured, false, 1, None, "pwsh.exe");

        assert!(!applied.iter().any(|(key, _)| key == "COLORFGBG"));
        assert!(
            applied
                .iter()
                .any(|(key, value)| key == "ColorFgBg" && value == "3;4")
        );
    }

    #[cfg(windows)]
    #[test]
    fn pane_environment_capability_keys_cannot_be_overridden_by_recasing() {
        let configured = [("Term", "dumb"), ("ColorTerm", ""), ("term_program", "x")]
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect();

        let applied = pane_environment(&configured, false, 1, None, "pwsh.exe");

        assert!(
            !applied.iter().any(|(k, _)| k == "Term" || k == "ColorTerm"),
            "a recased capability key must be filtered out, or it would land \
             in the same case-folded slot and win by coming later"
        );
        let get = |key: &str| {
            applied
                .iter()
                .find(|(k, _)| k == key)
                .map(|(_, v)| v.as_str())
        };
        assert_eq!(get("TERM"), Some("xterm-256color"));
        assert_eq!(get("COLORTERM"), Some("truecolor"));
        assert_eq!(get("term_program"), Some("x"));
    }

    #[test]
    fn locale_fallback_respects_inherited_and_configured_environments() {
        let environment = |pairs: &[(&str, &str)]| {
            pairs
                .iter()
                .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                .collect::<std::collections::HashMap<_, _>>()
        };
        let fallback_is_needed = |extra: &[(&str, &str)], parent: &[(&str, &str)]| {
            let extra = environment(extra);
            let parent = environment(parent);
            locale_fallback_is_needed(&extra, |key| parent.get(key).cloned())
        };

        assert!(fallback_is_needed(&[], &[]));
        assert!(fallback_is_needed(&[], &[("LANG", "")]));
        assert!(!fallback_is_needed(&[], &[("LANG", "en_US.UTF-8")]));
        assert!(!fallback_is_needed(&[], &[("LC_ALL", "C")]));
        assert!(!fallback_is_needed(&[("LC_CTYPE", "UTF-8")], &[]));
        assert!(!fallback_is_needed(&[("LC_CTYPE", "")], &[]));
        assert!(!fallback_is_needed(
            &[("LANG", "")],
            &[("LANG", "en_US.UTF-8")]
        ));
    }

    #[test]
    fn locale_fallback_sets_a_variable_that_backs_every_category() {
        let injected =
            std::iter::once((LOCALE_FALLBACK_KEY.to_string(), "en_US.UTF-8".to_string()))
                .collect::<std::collections::HashMap<_, _>>();

        // Whatever we inject has to satisfy the check that gated it, or every
        // pane would keep re-deriving a fallback that is already in place.
        assert!(!locale_fallback_is_needed(&injected, |_| None));

        // And it has to back every category, not just character handling — see
        // LOCALE_FALLBACK_KEY. LC_CTYPE here would leave a shell warning about
        // LC_COLLATE and friends on every launch.
        assert_eq!(LOCALE_FALLBACK_KEY, "LANG");
    }

    #[test]
    fn posix_locale_stem_drops_script_and_keyword_subtags() {
        let stem = |id: &str| posix_locale_stem(id);

        assert_eq!(stem("en_US").as_deref(), Some("en_US"));
        assert_eq!(stem("en-US").as_deref(), Some("en_US"));
        assert_eq!(stem("zh_Hans_CN").as_deref(), Some("zh_CN"));
        assert_eq!(
            stem("zh_Hans_CN@calendar=gregorian").as_deref(),
            Some("zh_CN")
        );
        assert_eq!(stem("es_419").as_deref(), Some("es_419"));
        assert_eq!(stem("EN_us").as_deref(), Some("en_US"));

        assert_eq!(stem("zh"), None);
        assert_eq!(stem("zh_Hans"), None);
        assert_eq!(stem(""), None);
        assert_eq!(stem("@calendar=gregorian"), None);
    }

    #[test]
    fn character_locale_only_returns_installed_locales() {
        let installed = |names: &'static [&'static str]| move |n: &str| names.contains(&n);

        assert_eq!(
            character_locale(Some("zh_Hans_CN"), installed(&["zh_CN.UTF-8", "C.UTF-8"])),
            Some("zh_CN.UTF-8".to_string())
        );
        assert_eq!(
            character_locale(Some("en_CN"), installed(&["C.UTF-8", "en_US.UTF-8"])),
            Some("C.UTF-8".to_string())
        );
        assert_eq!(
            character_locale(Some("en_CN"), installed(&["en_US.UTF-8"])),
            Some("en_US.UTF-8".to_string())
        );
        assert_eq!(
            character_locale(None, installed(&["C.UTF-8", "en_US.UTF-8"])),
            Some("C.UTF-8".to_string())
        );
        assert_eq!(character_locale(Some("zh_Hans_CN"), installed(&[])), None);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn derived_character_locale_is_installed_on_this_machine() {
        let exists = |name: &str| {
            std::path::Path::new(LOCALE_DEFINITION_DIR)
                .join(name)
                .is_dir()
        };
        let locale = character_locale(system_locale_identifier().as_deref(), exists)
            .expect("macOS always ships en_US.UTF-8");
        assert!(exists(&locale), "derived {locale} is not installed");
        assert!(
            locale.ends_with(".UTF-8"),
            "derived {locale} is not a UTF-8 locale"
        );
    }

    #[test]
    fn spawned_shell_carries_the_hitty_marker() {
        let cmd = build_shell_command(
            None,
            &Some(PathBuf::from("/tmp")),
            42,
            Some("ws-main"),
            &crate::core::config::Config::default(),
        )
        .expect("build default shell command")
        .0;
        let hitty = cmd
            .get_env(crate::core::agent_hooks::HITTY_ENV_MARKER)
            .and_then(|v| v.to_str());
        assert_eq!(
            hitty,
            Some(env!("CARGO_PKG_VERSION")),
            "the daemon must inject HITTY into every spawned shell"
        );
        assert_eq!(
            cmd.get_env(HITTY_PANE_ENV).and_then(|v| v.to_str()),
            Some("42"),
            "the daemon must tell every spawned shell which pane it is"
        );
        assert_eq!(
            cmd.get_env(HITTY_WS_ENV).and_then(|v| v.to_str()),
            Some("ws-main"),
            "the daemon must tell every spawned shell which workspace filed it"
        );
        if let Some(dir) = config_dir_env() {
            assert_eq!(
                cmd.get_env(HITTY_CONFIG_DIR_ENV).and_then(|v| v.to_str()),
                Some(dir.as_str()),
                "the daemon must tell every spawned shell which config dir it serves"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn the_two_endpoints_are_siblings_derived_from_one_config_dir() {
        // The bug this pins: the control socket used to ignore the config dir
        // and sit in ~/.local/share/hitty as `daemon.sock`, the same basename the
        // pane socket uses. A `--config-dir` server therefore published someone
        // else's control endpoint, and anything deriving one path from the other
        // by filename got the wrong socket. Both must come from the config dir,
        // and they must not collide.
        let dir = std::path::Path::new("/tmp/hitty-endpoint-test");
        let pane = crate::daemon::transport::socket_path_for(dir);
        let control = crate::host::server::socket_path_in(dir, &[]).expect("short enough path");

        assert_eq!(pane.parent(), control.parent(), "one directory, two files");
        assert_ne!(
            pane.file_name(),
            control.file_name(),
            "same basename is what made them indistinguishable"
        );
        assert_eq!(pane, dir.join("daemon.sock"));
        assert_eq!(control, dir.join("control.sock"));
    }

    #[test]
    fn apply_signals_updates_state() {
        let mut st = test_state(true);

        apply_signals(
            &mut st,
            SniffSignals {
                cwd: Some(PathBuf::from("/tmp/x")),
                ..SniffSignals::default()
            },
        );
        assert_eq!(st.cwd, Some(PathBuf::from("/tmp/x")));

        apply_signals(
            &mut st,
            SniffSignals {
                shell: vec![ShellState {
                    active: true,
                    at_prompt: true,
                    prompt_ready: true,
                    last_exit_code: Some(0),
                    command: None,
                }],
                ..SniffSignals::default()
            },
        );
        assert!(st.shell.active && st.shell.at_prompt);
        assert_eq!(st.shell.last_exit_code, Some(0));

        apply_signals(&mut st, SniffSignals::default());
        assert_eq!(st.cwd, Some(PathBuf::from("/tmp/x")));
    }

    #[test]
    fn a_codex_report_finds_its_pane_by_session_then_directory() {
        let pane = |pane: u64, codex: bool, cwd: &str, session: Option<&str>| CodexCandidate {
            pane,
            runs_codex: codex,
            cwd: Some(PathBuf::from(cwd)),
            session: session.map(str::to_string),
        };
        let panes = [
            pane(1, true, "/work/a", Some("s-a")),
            pane(2, true, "/work/b", None),
            pane(3, false, "/work/b", None),
            pane(4, true, "/work/c", Some("s-c")),
            pane(5, true, "/work/c", None),
        ];
        let event = |session: Option<&str>, cwd: &str, cleared: bool| {
            crate::core::cli_agent::parse_agent_event_body(
                serde_json::json!({"agent":"codex", "event":"session-start",
                    "session_id":session, "cwd":cwd,
                    "source":if cleared { "clear" } else { "startup" }})
                .to_string()
                .as_bytes(),
            )
            .unwrap()
        };
        let target = |session: Option<&str>, cwd: &str| {
            codex_report_target(&panes, &event(session, cwd, false))
        };

        assert_eq!(target(Some("s-a"), "/work/a"), Some(1));
        assert_eq!(
            target(Some("s-c"), "/work/elsewhere"),
            Some(4),
            "a reported session stays with its pane"
        );
        assert_eq!(
            target(Some("s-new"), "/work/b"),
            Some(2),
            "a new session goes to the one Codex pane in its directory"
        );
        assert_eq!(
            target(Some("s-new"), "/work/c"),
            Some(5),
            "of two there, the one yet to report a session"
        );
        assert_eq!(
            target(Some("s-next"), "/work/a"),
            None,
            "startup in the same directory is not evidence of /new"
        );
        assert_eq!(
            codex_report_target(&panes, &event(Some("s-c2"), "/work/c", true)),
            Some(4),
            "but a session /new started goes to the one that had a session"
        );
        assert_eq!(
            target(Some("s-new"), "/work/none"),
            None,
            "a directory no pane runs Codex in leaves every fresh pane in the running"
        );
        let mut elsewhere = [
            pane(1, true, "/work/a", Some("s-a")),
            pane(2, true, "/home", None),
        ];
        let start = event(Some("s-b"), "/work/b", false);
        assert_eq!(
            codex_report_target(&elsewhere, &start),
            None,
            "an unrelated launch cannot claim the last unbound pane"
        );
        for args in ["-C /work/b", "--cd=/work/b", "--cd /work/b"] {
            let mut st = test_state(true);
            st.id = 2;
            st.cwd = Some("/home".into());
            apply_agent(
                &mut st,
                Some((
                    crate::core::cli_agent::CLIAgent::Codex,
                    crate::core::cli_agent::command_argv(&format!("codex {args}")),
                )),
            );
            elsewhere[1] = CodexCandidate::from_state(&st);
            assert_eq!(codex_report_target(&elsewhere, &start), Some(2), "{args}");
            assert_eq!(
                codex_report_target(&elsewhere, &event(Some("other"), "/home", false)),
                None
            );
        }

        let twins = [
            pane(6, true, "/work/d", None),
            pane(7, true, "/work/d", None),
        ];
        assert_eq!(
            codex_report_target(&twins, &event(Some("s"), "/work/d", false)),
            None,
            "an inherited pane cannot resolve a tie"
        );
    }

    #[test]
    fn an_unowned_codex_start_cannot_replace_a_running_session() {
        use crate::core::cli_agent::parse_agent_event_body;

        let owner = CodexCandidate {
            pane: 1,
            runs_codex: true,
            cwd: Some("/work/plain".into()),
            session: Some("plain".into()),
        };
        let panes = std::slice::from_ref(&owner);
        let mut event = parse_agent_event_body(
            br#"{"agent":"codex","event":"session-start","session_id":"nested","cwd":"/work/other","source":"startup"}"#,
        ).unwrap();
        for cwd in [Some("/work/other"), None, Some("/work/plain")] {
            event.cwd = cwd.map(PathBuf::from);
            for source in ["startup", "resume"] {
                event.source = Some(source.into());
                assert_eq!(codex_report_target(panes, &event), None, "{event:?}");
            }
            event.source = Some("clear".into());
            let expected = (event.cwd == owner.cwd).then_some(1);
            assert_eq!(codex_report_target(panes, &event), expected);
        }
        event.session_id = None;
        assert_eq!(codex_report_target(panes, &event), None);
    }

    #[test]
    fn a_terminal_codex_start_needs_switch_evidence_to_replace_a_session() {
        use crate::core::cli_agent::parse_agent_event_body;

        let mut state = test_state(true);
        let prompt = parse_agent_event_body(
            br#"{"agent":"codex","event":"prompt-submit","session_id":"plain","cwd":"/work/plain"}"#,
        ).unwrap();
        apply_agent_signals(&mut state, vec![prompt], None);
        let before = state.agent_session.clone();
        for kind in ["stop", "session-end", "notification", "prompt-submit"] {
            let body = serde_json::json!({"agent":"codex","event":kind,"cwd":"/work/other"});
            let event = parse_agent_event_body(body.to_string().as_bytes()).unwrap();
            apply_agent_signals(&mut state, vec![event], None);
            assert_eq!(state.agent_session, before, "unidentified {kind}");
        }
        let mut start = parse_agent_event_body(
            br#"{"agent":"codex","event":"session-start","session_id":"nested","cwd":"/work/other","source":"startup"}"#,
        ).unwrap();
        for reason in ["startup", "resume", "clear"] {
            start.source = Some(reason.into());
            apply_agent_signals(&mut state, vec![start.clone()], None);
            assert_eq!(state.agent_session, before, "{reason}");
        }
        let candidate = CodexCandidate::from_state(&state);
        let gate = OutputGate::new();
        let clear = r#"{"agent":"codex","event":"session-start","session_id":"nested","cwd":"/work/plain","source":"clear"}"#;
        apply_socket_agent_event(
            &mut state,
            clear,
            &gate,
            AgentEventOrigin::SharedCodex(&candidate),
        )
        .unwrap();
        assert_eq!(
            state.agent_session, before,
            "clear in another client during a turn"
        );
        assert!(state.ring.flatten().is_empty());
        apply_socket_agent_event(&mut state, clear, &gate, AgentEventOrigin::Process).unwrap();
        assert_eq!(
            state.agent_session.unwrap().session_id.as_deref(),
            Some("nested")
        );
    }

    #[test]
    fn rejected_codex_markers_never_reset_the_replayed_outline() {
        use crate::core::agent_hooks::hook_sequence;
        let owner =
            hook_sequence(r#"{"agent":"codex","event":"prompt-submit","session_id":"owner"}"#);
        let other = hook_sequence(
            r#"{"agent":"codex","event":"session-start","session_id":"foreign","source":"resume"}"#,
        );
        let stop = hook_sequence(r#"{"agent":"codex","event":"stop","session_id":"owner"}"#);
        for split in 0..=other.len() {
            let mut st = test_state(true);
            let mut sniffer = OscSniffer::new();
            let mut output = Vec::new();
            for mut chunk in [
                [owner.as_slice(), b"left", &other[..split]].concat(),
                [&other[split..], b"right", stop.as_slice()].concat(),
            ] {
                let (_, _, rejected) = apply_signals(&mut st, sniffer.feed(&chunk));
                suppress_markers(&mut chunk, 0, &rejected);
                output.extend(chunk);
            }
            let replay = OscSniffer::new().feed(&output);
            assert_eq!(replay.agent_events.len(), 2, "split at {split}");
            assert!(
                replay
                    .agent_events
                    .iter()
                    .all(|e| e.session_id.as_deref() == Some("owner"))
            );
            assert!(output.starts_with(&[owner.as_slice(), b"left"].concat()));
            assert!(output.ends_with(&[b"right".as_slice(), &stop].concat()));
        }
    }

    #[test]
    fn switching_codex_conversations_drops_the_previous_directory_and_activity() {
        let mut st = test_state(true);
        let gate = OutputGate::new();
        for body in [
            r#"{"agent":"codex","event":"tool-complete","session_id":"old","cwd":"/old"}"#,
            r#"{"agent":"codex","event":"session-start","session_id":"new","source":"resume"}"#,
        ] {
            apply_socket_agent_event(&mut st, body, &gate, AgentEventOrigin::Process).unwrap();
        }
        let session = st.agent_session.unwrap();
        assert_eq!(session.session_id.as_deref(), Some("new"));
        assert_eq!(session.cwd, None);
        assert_eq!(session.activity, 0);
    }

    #[test]
    fn nested_codex_sessions_keep_their_own_hooks_in_a_shared_directory() {
        use crate::core::cli_agent::{CLIAgent, parse_agent_event_body};
        use crate::core::foreground_app::ForegroundApp;

        let gate = OutputGate::new();
        let panes = [1, 2, 3].map(|id| {
            let mut st = test_state(true);
            st.id = id;
            st.cwd = Some("/work".into());
            st.agent = Some(CLIAgent::Codex);
            st.foreground_app = (id != 1).then_some(ForegroundApp::Herdr);
            let body = serde_json::json!({"agent":"codex", "event":"session-start",
                "session_id":format!("session-{id}"), "cwd":"/work"})
            .to_string();
            apply_socket_agent_event(&mut st, &body, &gate, AgentEventOrigin::Process).unwrap();
            assert_eq!(st.foreground_app.is_some(), id != 1);
            CodexCandidate::from_state(&st)
        });
        let mut event = parse_agent_event_body(
            br#"{"agent":"codex","event":"session-start","session_id":"unknown","cwd":"/work","source":"startup"}"#,
        ).unwrap();
        assert_eq!(codex_report_target(&panes, &event), None);
        event.kind = crate::core::cli_agent::AgentEventKind::Stop;
        event.cwd = Some("/other/worktree".into());
        for id in 1..=3 {
            event.session_id = Some(format!("session-{id}"));
            assert_eq!(codex_report_target(&panes, &event), Some(id));
        }
    }

    #[test]
    fn a_stale_shared_codex_start_cannot_change_state_or_replay() {
        use crate::core::cli_agent::CLIAgent;
        let mut st = test_state(true);
        st.agent = Some(CLIAgent::Codex);
        st.cwd = Some("/work".into());
        let fresh = CodexCandidate::from_state(&st);
        let gate = OutputGate::new();
        let prompt =
            r#"{"agent":"codex","event":"prompt-submit","session_id":"plain","cwd":"/work"}"#;
        apply_socket_agent_event(&mut st, prompt, &gate, AgentEventOrigin::Process).unwrap();
        let before = st.agent_session.clone();
        let replay = st.ring.flatten();
        let (tx, rx) = mpsc::channel();
        st.subscriber = Some(tx);
        let start = r#"{"agent":"codex","event":"session-start","session_id":"nested","cwd":"/work","source":"startup"}"#;
        apply_socket_agent_event(&mut st, start, &gate, AgentEventOrigin::SharedCodex(&fresh))
            .unwrap();
        assert_eq!(st.agent_session, before);
        assert_eq!(st.ring.flatten(), replay);
        assert!(rx.try_recv().is_err());

        // The very same report is authoritative from the pane's own process.
        apply_socket_agent_event(&mut st, start, &gate, AgentEventOrigin::Process).unwrap();
        assert_eq!(
            st.agent_session.as_ref().unwrap().session_id.as_deref(),
            Some("nested")
        );
        let replay = st.ring.flatten();
        apply_socket_agent_event(&mut st, prompt, &gate, AgentEventOrigin::Process).unwrap();
        assert_eq!(
            st.ring.flatten(),
            replay,
            "late prompt from the old session"
        );
    }

    #[test]
    fn ambiguous_codex_reports_do_not_use_the_inherited_pane() {
        let panes = [1, 2].map(|pane| CodexCandidate {
            pane,
            runs_codex: true,
            cwd: Some(PathBuf::from("/work/shared")),
            session: Some(format!("session-{pane}")),
        });
        for cleared in [false, true] {
            let event = crate::core::cli_agent::parse_agent_event_body(
                serde_json::json!({"agent":"codex", "event":"session-start",
                    "session_id":"new-session", "cwd":"/work/shared",
                    "source":if cleared { "clear" } else { "startup" }})
                .to_string()
                .as_bytes(),
            )
            .unwrap();
            assert_eq!(
                codex_report_target(&panes, &event),
                None,
                "shared app-server metadata cannot identify an ambiguous owner"
            );
        }
    }

    #[test]
    fn later_codex_hooks_require_a_unique_known_session() {
        let mut panes = [
            CodexCandidate {
                pane: 1,
                runs_codex: true,
                cwd: Some(PathBuf::from("/work/shared")),
                session: Some("known-session".into()),
            },
            CodexCandidate {
                pane: 2,
                runs_codex: true,
                cwd: Some(PathBuf::from("/work/shared")),
                session: None,
            },
        ];
        let mut event = crate::core::cli_agent::parse_agent_event_body(
            br#"{"agent":"codex","event":"prompt-submit","session_id":"new-session","cwd":"/work/shared"}"#,
        )
        .unwrap();
        assert_eq!(
            codex_report_target(&panes, &event),
            None,
            "an unresolved /new prompt must not be assigned to a fresh pane"
        );
        event.session_id = Some("known-session".into());
        assert_eq!(codex_report_target(&panes, &event), Some(1));
        panes[1].session = event.session_id.clone();
        assert_eq!(
            codex_report_target(&panes, &event),
            None,
            "a resumed session running in two panes has no unique owner"
        );
    }

    #[test]
    fn a_new_codex_session_does_not_move_the_first_pane_to_scratch() {
        use crate::core::cli_agent::CLIAgent;
        let first_dir = PathBuf::from("C:/work/hitty");
        let second_dir = PathBuf::from("C:/work/plain-folder");
        let mut first = test_state(true);
        first.cwd = Some(first_dir.clone());
        first.agent = Some(CLIAgent::Codex);
        let first_start = serde_json::json!({"agent":"codex", "event":"session-start",
            "session_id":"hitty-session", "cwd":first_dir})
        .to_string();
        let gate = OutputGate::new();
        apply_socket_agent_event(&mut first, &first_start, &gate, AgentEventOrigin::Process)
            .unwrap();
        let mut second = test_state(true);
        second.id = 2;
        second.cwd = Some(second_dir.clone());
        second.agent = Some(CLIAgent::Codex);
        let (tx, rx) = mpsc::channel();
        second.subscriber = Some(tx);
        let start = serde_json::json!({"agent":"codex", "event":"session-start",
            "session_id":"new-session", "cwd":second_dir})
        .to_string();
        let candidates = [
            CodexCandidate {
                pane: 1,
                runs_codex: true,
                cwd: first.cwd.clone(),
                session: Some("hitty-session".into()),
            },
            CodexCandidate {
                pane: 2,
                runs_codex: true,
                cwd: second.cwd.clone(),
                session: None,
            },
        ];
        // The shared app-server still names pane 1 before the first prompt.
        let event = crate::core::cli_agent::parse_agent_event_body(start.as_bytes()).unwrap();
        let target = codex_report_target(&candidates, &event);
        assert_eq!(target, Some(2));
        let owner = match target {
            Some(1) => &mut first,
            Some(2) => &mut second,
            _ => panic!("no owner"),
        };
        apply_socket_agent_event(
            owner,
            &start,
            &gate,
            AgentEventOrigin::SharedCodex(&candidates[1]),
        )
        .unwrap();
        let prompt = serde_json::json!({"agent":"codex", "event":"prompt-submit",
            "session_id":"new-session", "cwd":second_dir, "prompt":"first message"})
        .to_string();
        apply_socket_agent_event(&mut second, &prompt, &gate, AgentEventOrigin::Process).unwrap();
        assert_eq!(
            first.agent_session.as_ref().unwrap().cwd.as_ref(),
            Some(&first_dir)
        );
        assert_eq!(
            first.agent_session.as_ref().unwrap().session_id.as_deref(),
            Some("hitty-session")
        );
        assert_eq!(
            second.agent_session.as_ref().unwrap().cwd.as_ref(),
            Some(&second_dir)
        );
        assert_eq!(
            second.agent_session.as_ref().unwrap().status,
            crate::core::cli_agent::AgentStatus::Working
        );
        let ring = second.ring.flatten();
        assert!(
            ring.windows(b"first message".len())
                .any(|w| w == b"first message"),
            "reattach must keep the conversation marker"
        );
        let outputs: Vec<_> = rx
            .try_iter()
            .filter_map(|m| match m {
                DaemonMsg::Output(bytes) => Some(bytes),
                _ => None,
            })
            .collect();
        assert_eq!(outputs.len(), 2);
        assert_eq!(outputs.concat(), ring);
        assert_eq!(
            gate.queued_bytes(),
            ring.len() as i64,
            "socket markers use the existing output budget"
        );
    }

    #[test]
    fn socket_reports_reject_invalid_and_dead_panes_without_output() {
        let mut st = test_state(true);
        let gate = OutputGate::new();
        assert!(
            apply_socket_agent_event(&mut st, "{broken", &gate, AgentEventOrigin::Process).is_err()
        );
        st.alive = false;
        assert!(
            apply_socket_agent_event(
                &mut st,
                r#"{"agent":"codex","event":"session-start"}"#,
                &gate,
                AgentEventOrigin::Process,
            )
            .is_err()
        );
        assert!(st.ring.flatten().is_empty());
        assert!(st.agent_session.is_none());
    }

    #[test]
    fn a_reported_answer_is_kept_for_its_turn_and_stays_out_of_the_terminal() {
        use crate::core::cli_agent::AgentStatus;

        let mut st = test_state(true);
        let gate = OutputGate::new();
        let report = |st: &mut PaneState, event: serde_json::Value| {
            apply_socket_agent_event(st, &event.to_string(), &gate, AgentEventOrigin::Process)
                .unwrap();
        };
        let answer = "y".repeat(10_000);

        report(
            &mut st,
            serde_json::json!({"agent":"claude","event":"session-start","session_id":"s-1"}),
        );
        report(
            &mut st,
            serde_json::json!({"agent":"claude","event":"prompt-submit","session_id":"s-1"}),
        );
        report(
            &mut st,
            serde_json::json!({"agent":"claude","event":"stop","session_id":"s-1","reply":answer}),
        );
        let state = agent_state_snapshot(&st).expect("the agent reported");
        assert_eq!(state.state.status, AgentStatus::Done);
        assert_eq!(state.reply.as_deref(), Some(answer.as_str()));
        assert_eq!(state.turns, 1);
        assert_eq!(
            state.state.message, None,
            "the status label every window receives is not the answer"
        );

        // The outline marker is written for the stop, and nothing in the
        // stream is long enough for the OSC tokenizer to abandon.
        let ring = st.ring.flatten();
        assert!(
            ring.windows(br#""event":"stop""#.len())
                .any(|w| w == br#""event":"stop""#)
        );
        assert!(
            ring.len() < 1_000,
            "the answer must not be replayed into the pane ({} bytes)",
            ring.len()
        );

        report(
            &mut st,
            serde_json::json!({"agent":"claude","event":"stop","session_id":"s-1"}),
        );
        let duplicate = agent_state_snapshot(&st).unwrap();
        assert_eq!(duplicate.turns, 1, "a repeated Stop is not another turn");
        assert_eq!(duplicate.reply.as_deref(), Some(answer.as_str()));

        // The next turn has no answer until it ends, and one that ends without
        // reporting any does not inherit the last.
        report(
            &mut st,
            serde_json::json!({"agent":"claude","event":"prompt-submit","session_id":"s-1"}),
        );
        assert_eq!(agent_state_snapshot(&st).unwrap().reply, None);
        report(
            &mut st,
            serde_json::json!({"agent":"claude","event":"stop","session_id":"s-1","reply":"done"}),
        );
        report(
            &mut st,
            serde_json::json!({"agent":"claude","event":"stop","session_id":"s-1"}),
        );
        let state = agent_state_snapshot(&st).unwrap();
        assert_eq!(state.reply.as_deref(), Some("done"));
        assert_eq!(
            state.turns, 2,
            "the duplicate Stop must not finish the pending ask"
        );

        report(
            &mut st,
            serde_json::json!({"agent":"claude","event":"prompt-submit","session_id":"s-1"}),
        );
        report(
            &mut st,
            serde_json::json!({"agent":"claude","event":"stop","session_id":"s-1"}),
        );
        let state = agent_state_snapshot(&st).unwrap();
        assert_eq!(state.turns, 3, "a new unanswered turn still counts");
        assert_eq!(state.reply, None);
        report(
            &mut st,
            serde_json::json!({"agent":"claude","event":"stop","session_id":"s-1","reply":"late full reply"}),
        );
        let state = agent_state_snapshot(&st).unwrap();
        assert_eq!(state.turns, 3, "late answer text does not add a turn");
        assert_eq!(state.reply.as_deref(), Some("late full reply"));

        report(
            &mut st,
            serde_json::json!({"agent":"claude","event":"stop","session_id":"s-1","reply":"done"}),
        );
        end_agent(&mut st);
        assert_eq!(st.agent_reply, None, "an answer does not outlive its agent");
    }
}
