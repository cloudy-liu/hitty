#![cfg(windows)]

use std::fs;
use std::process::Command;

#[test]
fn codex_launcher_forwards_outside_preview_root() {
    let temp = tempfile::tempdir().expect("create temp dir");
    let bin = temp.path().join("hitty-agent-bin");
    fs::create_dir_all(&bin).expect("create hitty-agent-bin dir");

    let launcher = bin.join("codex.exe");
    fs::copy(env!("CARGO_BIN_EXE_hitty"), &launcher).expect("copy hitty binary as codex.exe");

    let fake_cmd = temp.path().join("fake-codex.cmd");
    fs::write(
        &fake_cmd,
        "@echo off\r\necho PANE=%HITTY_PANE%\r\necho ARGS=%*\r\n",
    )
    .expect("write fake codex command");

    let output = Command::new(&launcher)
        .arg("--version")
        .env("HITTY_CODEX_PROGRAM", &fake_cmd)
        .env("HITTY_PANE", "7")
        .env_remove("HITTY_CONFIG_DIR")
        .output()
        .expect("run codex launcher");

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "launcher failed (status={}): stdout={stdout:?} stderr={stderr:?}",
        output.status
    );
    assert!(
        !stderr.contains("extract the complete Preview ZIP"),
        "preview check ran before codex launcher forwarding: {stderr}"
    );
    assert!(stdout.contains("PANE=7"), "missing PANE=7 in {stdout:?}");
    assert!(
        stdout.contains("shell_environment_policy.set.HITTY_PANE='7'"),
        "missing injected HITTY_PANE override in {stdout:?}"
    );
    assert!(
        stdout.contains("--version"),
        "missing forwarded --version in {stdout:?}"
    );
}
