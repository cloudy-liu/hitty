//! Publish the bundled skill before the first local pane can start an agent.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

const SKILL: &str = include_str!("../../skills/hitty/SKILL.md");
const COMMANDS: &str = include_str!("../../skills/hitty/references/commands.md");
const DELEGATION: &str = include_str!("../../skills/hitty/references/delegation.md");

pub fn install(pane_env: &HashMap<String, String>) {
    let directory = |key: &str| {
        pane_env
            .get(key)
            .map(PathBuf::from)
            .or_else(|| std::env::var_os(key).map(PathBuf::from))
            .filter(|path| path.is_absolute())
    };
    let Some(home) = directory(if cfg!(windows) { "USERPROFILE" } else { "HOME" }) else {
        return;
    };
    let roots = [
        home.join(".agents"), // Codex discovers user skills here.
        directory("CLAUDE_CONFIG_DIR").unwrap_or_else(|| home.join(".claude")),
        directory("QODER_CONFIG_DIR").unwrap_or_else(|| home.join(".qoder")),
        directory("QODERCN_CONFIG_DIR").unwrap_or_else(|| home.join(".qoder-cn")),
    ];
    for root in roots.into_iter().collect::<HashSet<_>>() {
        if let Err(error) = install_in(&root.join("skills")) {
            log::warn!(
                "could not install the Hitty skill under {}: {error}",
                root.display()
            );
        }
    }
}

fn install_in(skills: &Path) -> io::Result<()> {
    let target = skills.join("hitty");
    if target.symlink_metadata().is_ok() {
        return Ok(()); // Includes manual installations and user-owned links.
    }
    fs::create_dir_all(skills)?;
    let staged = tempfile::Builder::new()
        .prefix(".hitty-")
        .tempdir_in(skills)?;
    let references = staged.path().join("references");
    fs::create_dir(&references)?;
    fs::write(references.join("commands.md"), COMMANDS)?;
    fs::write(references.join("delegation.md"), DELEGATION)?;
    fs::write(staged.path().join("SKILL.md"), SKILL)?;
    match fs::rename(staged.path(), &target) {
        Err(_) if target.is_dir() => Ok(()), // Another startup published first.
        result => result,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_launch_installs_the_complete_skill_and_preserves_user_edits() {
        let home = tempfile::tempdir().unwrap();
        let skills = home.path().join("skills");
        let target = skills.join("hitty");
        install_in(&skills).unwrap();
        assert_eq!(fs::read_to_string(target.join("SKILL.md")).unwrap(), SKILL);
        assert_eq!(
            fs::read_to_string(target.join("references/commands.md")).unwrap(),
            COMMANDS
        );
        assert_eq!(
            fs::read_to_string(target.join("references/delegation.md")).unwrap(),
            DELEGATION
        );
        fs::write(target.join("SKILL.md"), "local instructions").unwrap();
        install_in(&skills).unwrap();
        assert_eq!(
            fs::read_to_string(target.join("SKILL.md")).unwrap(),
            "local instructions"
        );
    }
}
