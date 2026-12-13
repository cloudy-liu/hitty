use std::collections::HashSet;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use crate::core::cli_agent::CLIAgent;
use crate::core::config::{Config, LauncherEntry, unique_launcher_id};

pub const TERMINAL_ICON_SLUG: &str = "terminal";

/// An installed CLI agent detected on the local `PATH`, paired with the safe
/// default command used when the user has not saved a custom override.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DetectedAgent {
    pub agent: CLIAgent,
    pub default_command: String,
}

const PRIORITY_AGENTS: [CLIAgent; 6] = [
    CLIAgent::Claude,
    CLIAgent::Codex,
    CLIAgent::Antigravity,
    CLIAgent::QoderCLI,
    CLIAgent::QoderCLICn,
    CLIAgent::CodeBuddy,
];

/// Canonical display order for agent launch menus and Settings rows: common
/// primary agents first, followed by remaining agents alphabetically.
pub fn ordered_cli_agents() -> Vec<CLIAgent> {
    let mut agents: Vec<CLIAgent> = CLIAgent::ALL.into_iter().collect();
    agents.sort_by_key(|agent| {
        (
            PRIORITY_AGENTS
                .iter()
                .position(|first| first == agent)
                .unwrap_or(usize::MAX),
            agent.display_name().to_ascii_lowercase(),
        )
    });
    agents
}

/// Interactive executable names checked on `PATH` for launching an agent.
///
/// Omits non-interactive protocol shims (`vibe-acp`) and short aliases that
/// collide with unrelated tools (`cbc` for COIN-OR) so PATH discovery does not
/// surface false positives in the `+` launch menu.
fn launch_aliases(agent: CLIAgent) -> &'static [&'static str] {
    match agent {
        CLIAgent::CodeBuddy => &["codebuddy", "codebuddy-code"],
        CLIAgent::Vibe => &["vibe"],
        other => other.aliases(),
    }
}

/// Safe bare command used to start `agent` interactively in a fresh shell when
/// no custom override is configured.
pub fn default_command_for(agent: CLIAgent, matched_alias: Option<&str>) -> String {
    match agent {
        CLIAgent::Goose => "goose session".to_string(),
        CLIAgent::Hermes => "hermes chat".to_string(),
        _ => matched_alias
            .unwrap_or_else(|| launch_aliases(agent)[0])
            .to_string(),
    }
}

/// Resolves the command executed when launching `agent` from a directory's `+`
/// menu: a trimmed non-empty entry in `config.agent_launch_commands` overrides
/// `default_command`, and an empty or missing entry falls back to the default.
pub fn effective_launch_command(agent: CLIAgent, default_command: &str, config: &Config) -> String {
    config
        .agent_launch_commands
        .get(agent.slug())
        .map(|cmd| cmd.trim())
        .filter(|cmd| !cmd.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| default_command.to_string())
}

/// Agents shown in `Settings -> Agents -> Quick launch commands`: every
/// locally detected agent, plus any agent with a saved custom override so the
/// user can still inspect or clear overrides for agents not currently on PATH.
pub fn settings_launch_agents(detected: &[DetectedAgent], config: &Config) -> Vec<DetectedAgent> {
    let mut out = detected.to_vec();
    let mut extras: Vec<CLIAgent> = config
        .agent_launch_commands
        .keys()
        .filter_map(|slug| CLIAgent::from_slug(slug))
        .filter(|agent| !out.iter().any(|entry| entry.agent == *agent))
        .collect();
    let order = ordered_cli_agents();
    extras.sort_by_key(|agent| {
        order
            .iter()
            .position(|candidate| candidate == agent)
            .unwrap_or(usize::MAX)
    });
    for agent in extras {
        out.push(DetectedAgent {
            agent,
            default_command: default_command_for(agent, None),
        });
    }
    out
}

fn first_executable_token(command: &str) -> Option<&str> {
    let trimmed = command.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix('"') {
        return rest.split('"').next().filter(|s| !s.is_empty());
    }
    if let Some(rest) = trimmed.strip_prefix('\'') {
        return rest.split('\'').next().filter(|s| !s.is_empty());
    }
    trimmed.split_whitespace().next()
}

/// Infers a built-in [`CLIAgent`] from the executable at the front of `command`.
pub fn infer_agent_from_command(command: &str) -> Option<CLIAgent> {
    let token = first_executable_token(command)?;
    let file = token.rsplit(['/', '\\']).next()?;
    let lower = file.to_ascii_lowercase();
    let stem = [".exe", ".cmd", ".bat", ".com"]
        .iter()
        .find_map(|ext| lower.strip_suffix(ext))
        .unwrap_or(&lower);
    CLIAgent::ALL
        .into_iter()
        .find(|agent| launch_aliases(*agent).contains(&stem))
}

/// Resolves the effective icon agent for a launcher row or entry.
///
/// An explicit `"terminal"` override forces the generic terminal icon (`None`),
/// an agent slug forces that agent, and `None` infers from `command`.
pub fn resolve_launcher_agent(agent: Option<&str>, command: &str) -> Option<CLIAgent> {
    if let Some(slug) = agent.map(str::trim).filter(|s| !s.is_empty()) {
        if slug.eq_ignore_ascii_case(TERMINAL_ICON_SLUG) {
            return None;
        }
        if let Some(found) = CLIAgent::from_slug(slug) {
            return Some(found);
        }
    }
    infer_agent_from_command(command)
}

fn detected_to_entry(entry: &DetectedAgent, config: &Config) -> LauncherEntry {
    LauncherEntry {
        id: entry.agent.slug().to_string(),
        name: entry.agent.display_name().to_string(),
        command: effective_launch_command(entry.agent, &entry.default_command, config),
        agent: Some(entry.agent.slug().to_string()),
    }
}

/// Entries rendered in the sidebar folder `+` menu.
///
/// Until the user edits launchers (`config.launchers == None`), this reflects
/// PATH discovery overlaid with legacy `agent_launch_commands`. Once materialized
/// (`Some(...)`), it returns the user's ordered list verbatim (including `[]`).
pub fn menu_launchers(detected: &[DetectedAgent], config: &Config) -> Vec<LauncherEntry> {
    match &config.launchers {
        Some(entries) => entries
            .iter()
            .filter(|e| !e.command.trim().is_empty())
            .cloned()
            .collect(),
        None => detected
            .iter()
            .map(|entry| detected_to_entry(entry, config))
            .collect(),
    }
}

/// Initial rows shown in `Settings -> Agents -> Quick launch`.
///
/// Before materialization (`None`), includes any undetected agents that have a
/// saved legacy override in `agent_launch_commands` so editing never drops them.
pub fn editable_launchers(detected: &[DetectedAgent], config: &Config) -> Vec<LauncherEntry> {
    match &config.launchers {
        Some(entries) => entries.clone(),
        None => settings_launch_agents(detected, config)
            .iter()
            .map(|entry| detected_to_entry(entry, config))
            .collect(),
    }
}

/// Builds a new launcher entry for a built-in agent, avoiding ID collisions.
pub fn builtin_launcher_entry(
    agent: CLIAgent,
    existing: &[LauncherEntry],
    detected: &[DetectedAgent],
) -> LauncherEntry {
    let command = detected
        .iter()
        .find(|d| d.agent == agent)
        .map(|d| d.default_command.clone())
        .unwrap_or_else(|| default_command_for(agent, None));
    LauncherEntry {
        id: unique_launcher_id(existing.iter().map(|e| e.id.as_str()), agent.slug()),
        name: agent.display_name().to_string(),
        command,
        agent: Some(agent.slug().to_string()),
    }
}

/// Duplicates `entries[index]`, suggesting a YOLO variant when cloning a bare
/// Claude or Codex launcher for the first time.
pub fn duplicate_launcher(entries: &[LauncherEntry], index: usize) -> Option<LauncherEntry> {
    let src = entries.get(index)?;
    let resolved = resolve_launcher_agent(src.agent.as_deref(), &src.command);
    let trimmed_cmd = src.command.trim();
    let (name, command) = if resolved == Some(CLIAgent::Claude)
        && trimmed_cmd == "claude"
        && !entries
            .iter()
            .any(|e| e.command.contains("--dangerously-skip-permissions"))
    {
        (
            "Claude YOLO".to_string(),
            "claude --dangerously-skip-permissions".to_string(),
        )
    } else if resolved == Some(CLIAgent::Codex)
        && trimmed_cmd == "codex"
        && !entries.iter().any(|e| e.command.contains("--yolo"))
    {
        ("Codex YOLO".to_string(), "codex --yolo".to_string())
    } else {
        (
            format!("{} (copy)", src.display_name()),
            trimmed_cmd.to_string(),
        )
    };
    let id = unique_launcher_id(entries.iter().map(|e| e.id.as_str()), &name);
    Some(LauncherEntry {
        id,
        name,
        command,
        agent: src.agent.clone(),
    })
}

fn represented_agents(entries: &[LauncherEntry]) -> HashSet<String> {
    entries
        .iter()
        .filter_map(|e| resolve_launcher_agent(e.agent.as_deref(), &e.command))
        .map(|a| a.slug().to_string())
        .collect()
}

/// Detected agents not yet represented in `current`, for the `+ Add` menu.
pub fn missing_detected_agents(
    current: &[LauncherEntry],
    detected: &[DetectedAgent],
) -> Vec<DetectedAgent> {
    let present = represented_agents(current);
    detected
        .iter()
        .filter(|d| !present.contains(d.agent.slug()))
        .cloned()
        .collect()
}

/// Built-in agents neither detected on PATH nor already in `current`.
pub fn other_builtin_agents(
    current: &[LauncherEntry],
    detected: &[DetectedAgent],
) -> Vec<CLIAgent> {
    let present = represented_agents(current);
    let installed: HashSet<&str> = detected.iter().map(|d| d.agent.slug()).collect();
    ordered_cli_agents()
        .into_iter()
        .filter(|a| !installed.contains(a.slug()) && !present.contains(a.slug()))
        .collect()
}

/// Appends any `detected` agents missing from `current` without modifying
/// existing entries or their order, returning the added display names.
pub fn scan_new_launchers(
    current: &mut Vec<LauncherEntry>,
    detected: &[DetectedAgent],
) -> Vec<String> {
    let additions = missing_detected_agents(current, detected);
    let mut added_names = Vec::with_capacity(additions.len());
    for detected_agent in additions {
        let entry = builtin_launcher_entry(detected_agent.agent, current, detected);
        added_names.push(entry.name.clone());
        current.push(entry);
    }
    added_names
}

/// Scans the local process `PATH` (and `PATHEXT` on Windows) for installed CLI
/// agents. Safe to invoke on a background executor.
pub fn detect_installed_agents() -> Vec<DetectedAgent> {
    let Some(path_var) = std::env::var_os("PATH") else {
        return Vec::new();
    };
    let path_dirs: Vec<PathBuf> = std::env::split_paths(&path_var)
        .filter(|dir| !dir.as_os_str().is_empty())
        .collect();
    let pathext = current_pathext();
    detect_installed_agents_in(&path_dirs, pathext.as_deref())
}

fn current_pathext() -> Option<Vec<String>> {
    if cfg!(windows) {
        let exts = std::env::var_os("PATHEXT")
            .and_then(|val| parse_pathext(&val))
            .unwrap_or_else(default_windows_pathext);
        Some(exts)
    } else {
        None
    }
}

fn default_windows_pathext() -> Vec<String> {
    vec![
        ".COM".to_string(),
        ".EXE".to_string(),
        ".BAT".to_string(),
        ".CMD".to_string(),
    ]
}

fn parse_pathext(raw: &OsStr) -> Option<Vec<String>> {
    let exts: Vec<String> = raw
        .to_string_lossy()
        .split(';')
        .map(str::trim)
        .filter(|ext| !ext.is_empty())
        .map(|ext| {
            if ext.starts_with('.') {
                ext.to_string()
            } else {
                format!(".{ext}")
            }
        })
        .collect();
    (!exts.is_empty()).then_some(exts)
}

/// Pure, testable PATH discovery over explicit directories and optional
/// Windows `PATHEXT` extensions.
pub fn detect_installed_agents_in(
    path_dirs: &[PathBuf],
    pathext: Option<&[String]>,
) -> Vec<DetectedAgent> {
    let mut found = Vec::new();
    for agent in ordered_cli_agents() {
        if let Some(alias) = find_agent_alias(agent, path_dirs, pathext) {
            found.push(DetectedAgent {
                agent,
                default_command: default_command_for(agent, Some(alias)),
            });
        }
    }
    found
}

fn find_agent_alias(
    agent: CLIAgent,
    path_dirs: &[PathBuf],
    pathext: Option<&[String]>,
) -> Option<&'static str> {
    for &alias in launch_aliases(agent) {
        if path_dirs
            .iter()
            .any(|dir| alias_exists_in_dir(dir, alias, pathext))
        {
            return Some(alias);
        }
    }
    None
}

fn alias_exists_in_dir(dir: &Path, alias: &str, pathext: Option<&[String]>) -> bool {
    match pathext {
        Some(exts) => exts.iter().any(|ext| {
            let candidate = dir.join(format!("{alias}{ext}"));
            if candidate.is_file() {
                return true;
            }
            let lower_ext = ext.to_ascii_lowercase();
            lower_ext != *ext && dir.join(format!("{alias}{lower_ext}")).is_file()
        }),
        None => is_executable_file(&dir.join(alias)),
    }
}

#[cfg(unix)]
fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::metadata(path)
        .map(|meta| meta.is_file() && (meta.permissions().mode() & 0o111 != 0))
        .unwrap_or(false)
}

#[cfg(not(unix))]
fn is_executable_file(path: &Path) -> bool {
    path.is_file()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn create_file(dir: &Path, name: &str) {
        let path = dir.join(name);
        std::fs::write(&path, "").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mut perms = std::fs::metadata(&path).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&path, perms).unwrap();
        }
    }

    #[test]
    fn detects_agents_in_priority_order_with_windows_pathext() {
        let temp = tempfile::tempdir().unwrap();
        let dir1 = temp.path().join("bin1");
        let dir2 = temp.path().join("bin2");
        std::fs::create_dir_all(&dir1).unwrap();
        std::fs::create_dir_all(&dir2).unwrap();

        create_file(&dir1, "aider.exe");
        create_file(&dir1, "codex.cmd");
        create_file(&dir2, "claude.exe");
        create_file(&dir2, "agy.cmd");
        create_file(&dir2, "goose.exe");
        create_file(&dir2, "hermes.bat");
        // Colliding or non-interactive binaries must be ignored.
        create_file(&dir2, "cbc.exe");
        create_file(&dir2, "vibe-acp.exe");

        let exts = default_windows_pathext();
        let detected = detect_installed_agents_in(&[dir1, dir2], Some(&exts));

        assert_eq!(
            detected,
            vec![
                DetectedAgent {
                    agent: CLIAgent::Claude,
                    default_command: "claude".into(),
                },
                DetectedAgent {
                    agent: CLIAgent::Codex,
                    default_command: "codex".into(),
                },
                DetectedAgent {
                    agent: CLIAgent::Antigravity,
                    default_command: "agy".into(),
                },
                DetectedAgent {
                    agent: CLIAgent::Aider,
                    default_command: "aider".into(),
                },
                DetectedAgent {
                    agent: CLIAgent::Goose,
                    default_command: "goose session".into(),
                },
                DetectedAgent {
                    agent: CLIAgent::Hermes,
                    default_command: "hermes chat".into(),
                },
            ]
        );
    }

    #[test]
    fn uses_matched_secondary_alias_as_default_command() {
        let temp = tempfile::tempdir().unwrap();
        create_file(temp.path(), "claude-code.cmd");
        let exts = default_windows_pathext();
        let detected = detect_installed_agents_in(&[temp.path().to_path_buf()], Some(&exts));
        assert_eq!(
            detected,
            vec![DetectedAgent {
                agent: CLIAgent::Claude,
                default_command: "claude-code".into(),
            }]
        );
    }

    #[test]
    fn effective_launch_command_prefers_trimmed_override_and_falls_back_to_default() {
        let mut cfg = Config::default();
        assert_eq!(
            effective_launch_command(CLIAgent::Codex, "codex", &cfg),
            "codex"
        );

        cfg.agent_launch_commands
            .insert("codex".into(), "  codex --yolo  ".into());
        assert_eq!(
            effective_launch_command(CLIAgent::Codex, "codex", &cfg),
            "codex --yolo"
        );

        cfg.agent_launch_commands
            .insert("codex".into(), "   ".into());
        assert_eq!(
            effective_launch_command(CLIAgent::Codex, "codex", &cfg),
            "codex"
        );
    }

    #[test]
    fn settings_launch_agents_includes_saved_overrides_for_undetected_agents() {
        let detected = vec![DetectedAgent {
            agent: CLIAgent::Claude,
            default_command: "claude".into(),
        }];
        let mut cfg = Config::default();
        cfg.agent_launch_commands
            .insert("codex".into(), "codex --yolo".into());
        cfg.agent_launch_commands
            .insert("unknown-agent".into(), "noop".into());

        let rows = settings_launch_agents(&detected, &cfg);
        assert_eq!(
            rows,
            vec![
                DetectedAgent {
                    agent: CLIAgent::Claude,
                    default_command: "claude".into(),
                },
                DetectedAgent {
                    agent: CLIAgent::Codex,
                    default_command: "codex".into(),
                },
            ]
        );
    }

    #[test]
    fn infers_and_resolves_launcher_agent_overrides() {
        assert_eq!(infer_agent_from_command("claude"), Some(CLIAgent::Claude));
        assert_eq!(
            infer_agent_from_command("  \"C:\\bin\\claude.exe\" --model sonnet "),
            Some(CLIAgent::Claude)
        );
        assert_eq!(
            infer_agent_from_command("/usr/local/bin/codex --yolo"),
            Some(CLIAgent::Codex)
        );
        assert_eq!(infer_agent_from_command("agy"), Some(CLIAgent::Antigravity));
        assert_eq!(infer_agent_from_command("herdr --tab"), None);
        assert_eq!(infer_agent_from_command("   "), None);

        assert_eq!(resolve_launcher_agent(Some("terminal"), "claude"), None);
        assert_eq!(
            resolve_launcher_agent(Some("codex"), "my-wrapper"),
            Some(CLIAgent::Codex)
        );
        assert_eq!(
            resolve_launcher_agent(None, "codex --yolo"),
            Some(CLIAgent::Codex)
        );
    }

    #[test]
    fn menu_and_editable_launchers_respect_auto_and_materialized_states() {
        let detected = vec![
            DetectedAgent {
                agent: CLIAgent::Claude,
                default_command: "claude".into(),
            },
            DetectedAgent {
                agent: CLIAgent::Codex,
                default_command: "codex".into(),
            },
        ];
        let mut cfg = Config::default();
        cfg.agent_launch_commands
            .insert("codex".into(), "codex --yolo".into());
        cfg.agent_launch_commands
            .insert("cursor".into(), "cursor-agent --work".into());

        let auto_menu = menu_launchers(&detected, &cfg);
        assert_eq!(auto_menu.len(), 2);
        assert_eq!(auto_menu[0].command, "claude");
        assert_eq!(auto_menu[1].command, "codex --yolo");

        let auto_edit = editable_launchers(&detected, &cfg);
        assert_eq!(auto_edit.len(), 3);
        assert_eq!(auto_edit[2].id, "cursor");
        assert_eq!(auto_edit[2].command, "cursor-agent --work");

        cfg.launchers = Some(vec![LauncherEntry {
            id: "custom".into(),
            name: "Herdr".into(),
            command: "herdr".into(),
            agent: None,
        }]);
        let custom_menu = menu_launchers(&detected, &cfg);
        assert_eq!(custom_menu.len(), 1);
        assert_eq!(custom_menu[0].name, "Herdr");
        assert_eq!(editable_launchers(&detected, &cfg).len(), 1);

        cfg.launchers = Some(Vec::new());
        assert!(menu_launchers(&detected, &cfg).is_empty());
        assert!(editable_launchers(&detected, &cfg).is_empty());
    }

    #[test]
    fn duplicate_scan_and_add_catalog_operations() {
        let detected = vec![
            DetectedAgent {
                agent: CLIAgent::Claude,
                default_command: "claude".into(),
            },
            DetectedAgent {
                agent: CLIAgent::Codex,
                default_command: "codex".into(),
            },
            DetectedAgent {
                agent: CLIAgent::Cursor,
                default_command: "cursor-agent".into(),
            },
        ];
        let mut entries = vec![
            LauncherEntry {
                id: "claude".into(),
                name: "Claude Code".into(),
                command: "claude".into(),
                agent: Some("claude".into()),
            },
            LauncherEntry {
                id: "herdr".into(),
                name: "Herdr".into(),
                command: "herdr".into(),
                agent: None,
            },
        ];

        let yolo = duplicate_launcher(&entries, 0).expect("duplicate claude");
        assert_eq!(yolo.name, "Claude YOLO");
        assert_eq!(yolo.command, "claude --dangerously-skip-permissions");
        assert_eq!(yolo.agent.as_deref(), Some("claude"));
        assert_ne!(yolo.id, "claude");
        entries.push(yolo);

        let herdr_copy = duplicate_launcher(&entries, 1).expect("duplicate custom");
        assert_eq!(herdr_copy.name, "Herdr (copy)");
        assert_eq!(herdr_copy.command, "herdr");
        assert_ne!(herdr_copy.id, "herdr");

        let missing = missing_detected_agents(&entries, &detected);
        assert_eq!(
            missing.iter().map(|d| d.agent).collect::<Vec<_>>(),
            vec![CLIAgent::Codex, CLIAgent::Cursor]
        );
        let others = other_builtin_agents(&entries, &detected);
        assert!(!others.contains(&CLIAgent::Claude));
        assert!(!others.contains(&CLIAgent::Codex));
        assert!(others.contains(&CLIAgent::Antigravity));

        let added = scan_new_launchers(&mut entries, &detected);
        assert_eq!(added, vec!["Codex".to_string(), "Cursor".to_string()]);
        assert_eq!(entries.len(), 5);
        assert_eq!(entries[0].id, "claude");
        assert!(scan_new_launchers(&mut entries, &detected).is_empty());
    }
}
