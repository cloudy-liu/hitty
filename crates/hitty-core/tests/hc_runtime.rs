use hitty_core::daemon::hc_runtime::{Availability, RuntimeManager};
use std::sync::atomic::AtomicBool;
use std::{
    path::{Path, PathBuf},
    process::Command,
    sync::OnceLock,
};

fn fake_hc(dir: &Path, version: &str) -> PathBuf {
    static BINARY: OnceLock<PathBuf> = OnceLock::new();
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/runtime_hc.rs");
    let built = BINARY.get_or_init(|| {
        let path = std::env::temp_dir().join(format!(
            "hitty-runtime-peer-{}{}",
            std::process::id(),
            std::env::consts::EXE_SUFFIX
        ));
        let status = Command::new("rustc")
            .arg(&source)
            .arg("-o")
            .arg(&path)
            .status()
            .unwrap();
        assert!(status.success());
        path
    });
    std::fs::create_dir_all(dir).unwrap();
    let binary = dir.join(format!("hc{}", std::env::consts::EXE_SUFFIX));
    if std::fs::hard_link(built, &binary).is_err() {
        std::fs::copy(built, &binary).unwrap();
    }
    std::fs::write(binary.with_extension("version"), version).unwrap();
    binary
}

fn hello(version: &str) -> String {
    serde_json::json!({"jsonrpc":"2.0","id":0,"result":{
        "version":version,"generation":1,"framed":true,
        "methods":["terminal.run","terminal.attach","terminal.get","terminal.list",
            "terminal.kill","terminal.rm","terminal.send","terminal.wait","events.subscribe"]
    }})
    .to_string()
}

#[test]
fn enabling_reuses_the_installation_validates_the_core_and_persists_only_new_pane_selection() {
    use hitty_core::core::config::{self, Config};
    let sandbox = tempfile::tempdir().unwrap();
    let profile = sandbox.path().join("profile");
    config::set_config_dir(profile.clone());
    let binary = fake_hc(&sandbox.path().join("installed"), "0.1.21");
    std::fs::write(binary.with_extension("hello"), hello("0.1.21")).unwrap();
    let manager = RuntimeManager::new(profile.clone(), vec![binary.clone()]);
    let ready = manager
        .prepare(
            |_, _| panic!("an installed runtime must be reused"),
            &AtomicBool::new(false),
            &|_| {},
        )
        .unwrap();
    let mut config = Config::default();
    config.shell = Some(config::ShellConfig {
        program: "selected-shell".into(),
        args: vec![],
    });
    ready.activate(&mut config).unwrap();
    assert_eq!(Config::load().pane_engine.as_deref(), Some("herdr-core"));
    assert_eq!(Config::load().shell.unwrap().program, "selected-shell");
    hitty_core::daemon::hc_runtime::select_builtin(&mut config).unwrap();
    assert_eq!(Config::load().pane_engine.as_deref(), Some("native"));
    let calls = std::fs::read_to_string(binary.with_extension("calls")).unwrap();
    assert!(calls.lines().any(|line| line == "connect"));
    assert!(
        calls
            .lines()
            .all(|line| matches!(line, "--version" | "connect")),
        "setup must not restart or upgrade the shared core: {calls}"
    );
    // A successful probe cannot select an engine when persistence fails.
    std::fs::remove_file(profile.join("config.json")).unwrap();
    std::fs::create_dir(profile.join("config.json")).unwrap();
    assert!(ready.activate(&mut config).is_err());
    assert_eq!(config.pane_engine.as_deref(), Some("native"));
    assert_eq!(config.shell.unwrap().program, "selected-shell");
}

#[test]
fn missing_runtime_is_reported_without_creating_a_profile() {
    let sandbox = tempfile::tempdir().unwrap();
    let profile = sandbox.path().join("profile");
    let runtime = RuntimeManager::new(profile.clone(), vec![sandbox.path().join("missing-hc")]);

    assert!(matches!(runtime.discover(), Availability::Missing));
    assert!(!profile.exists(), "discovery must remain passive");
}

#[test]
fn an_old_installed_runtime_is_incompatible_and_discovery_never_connects() {
    let sandbox = tempfile::tempdir().unwrap();
    let binary = fake_hc(&sandbox.path().join("installed"), "0.1.14");
    let runtime = RuntimeManager::new(sandbox.path().join("profile"), vec![binary.clone()]);
    assert!(matches!(
        runtime.discover(),
        Availability::Incompatible { .. }
    ));
    assert_eq!(
        std::fs::read_to_string(binary.with_extension("calls")).unwrap(),
        "--version\n"
    );
}

#[test]
fn a_corrupt_download_never_publishes_a_runtime_or_changes_the_selection() {
    use hitty_core::daemon::hc_runtime::FailureKind;
    let sandbox = tempfile::tempdir().unwrap();
    let profile = sandbox.path().join("profile");
    std::fs::create_dir_all(&profile).unwrap();
    let original = br#"{"pane_engine":"native","scrollback_limit":1234}"#;
    std::fs::write(profile.join("config.json"), original).unwrap();
    let manager = RuntimeManager::new(profile.clone(), vec![]);
    let error = manager
        .prepare(
            |url, _| {
                assert!(url.starts_with("https://releases.herdr.dev/core/0.1.21/"));
                Ok(b"not the signed release".to_vec())
            },
            &AtomicBool::new(false),
            &|_| {},
        )
        .err()
        .unwrap();
    assert_eq!(error.kind, FailureKind::Verification);
    assert!(matches!(manager.discover(), Availability::Missing));
    assert_eq!(
        std::fs::read(profile.join("config.json")).unwrap(),
        original
    );
}

#[test]
fn a_current_binary_cannot_enable_an_older_running_shared_core() {
    use hitty_core::daemon::hc_runtime::FailureKind;
    let sandbox = tempfile::tempdir().unwrap();
    let binary = fake_hc(&sandbox.path().join("installed"), "0.1.21");
    std::fs::write(binary.with_extension("hello"), hello("0.1.15")).unwrap();
    let manager = RuntimeManager::new(sandbox.path().join("profile"), vec![binary]);
    let result = manager.prepare(
        |_, _| panic!("must reuse the binary"),
        &AtomicBool::new(false),
        &|_| {},
    );
    assert_eq!(
        result
            .err()
            .expect("an older running core must be refused")
            .kind,
        FailureKind::LiveCore
    );
}

#[test]
fn enabling_refuses_a_core_without_the_required_protocol_or_methods() {
    use hitty_core::daemon::hc_runtime::FailureKind;
    for (field, value) in [
        ("generation", serde_json::json!(2)),
        ("framed", serde_json::json!(false)),
        ("methods", serde_json::json!(["terminal.run"])),
    ] {
        let sandbox = tempfile::tempdir().unwrap();
        let binary = fake_hc(&sandbox.path().join("installed"), "0.1.21");
        let mut reply: serde_json::Value = serde_json::from_str(&hello("0.1.21")).unwrap();
        reply["result"][field] = value;
        std::fs::write(binary.with_extension("hello"), reply.to_string()).unwrap();
        let profile = sandbox.path().join("profile");
        let manager = RuntimeManager::new(profile.clone(), vec![binary]);
        let result = manager.prepare(
            |_, _| panic!("must reuse the binary"),
            &AtomicBool::new(false),
            &|_| {},
        );
        assert_eq!(result.err().expect(field).kind, FailureKind::LiveCore);
        assert!(!profile.exists(), "refused setup must not save a selection");
    }
}

#[test]
fn interrupted_or_cancelled_downloads_leave_no_partial_installation() {
    use hitty_core::daemon::hc_runtime::FailureKind;
    for cancel_transfer in [false, true] {
        let sandbox = tempfile::tempdir().unwrap();
        let manager = RuntimeManager::new(sandbox.path().join("profile"), vec![]);
        let cancel = AtomicBool::new(false);
        let result = manager.prepare(
            |_, progress| {
                assert!(progress(1024, Some(5000)).is_continue());
                if cancel_transfer {
                    cancel.store(true, std::sync::atomic::Ordering::Relaxed);
                    assert!(progress(2048, Some(5000)).is_break());
                }
                Err("connection interrupted".into())
            },
            &cancel,
            &|_| {},
        );
        assert_eq!(
            result.err().unwrap().kind,
            if cancel_transfer {
                FailureKind::Cancelled
            } else {
                FailureKind::Download
            }
        );
        assert!(matches!(manager.discover(), Availability::Missing));
        assert!(!sandbox.path().join("profile/config.json").exists());
    }
}

#[test]
#[ignore = "requires the reviewed official archive in HITTY_TEST_HC_ARCHIVE"]
fn the_verified_release_installs_its_complete_distribution_and_can_be_reused() {
    let sandbox = tempfile::tempdir().unwrap();
    let manager = RuntimeManager::new(sandbox.path().join("profile"), vec![]);
    let archive = std::fs::read(
        std::env::var_os("HITTY_TEST_HC_ARCHIVE").expect("set HITTY_TEST_HC_ARCHIVE"),
    )
    .unwrap();
    let runtime = manager
        .install(|_, _| Ok(archive), &AtomicBool::new(false), &|_| {})
        .unwrap();
    let root = sandbox.path().join("profile/runtimes/herdr-core/0.1.21");
    let required: &[&str] = if cfg!(windows) {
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
    };
    for required in required {
        assert!(
            root.join(required).metadata().unwrap().len() > 0,
            "missing {required}"
        );
    }
    #[cfg(target_os = "macos")]
    assert!(
        runtime
            .path
            .ends_with("Herdr Core.app/Contents/MacOS/herdr-core")
    );
    assert_eq!(runtime.version, "0.1.21");
    assert_eq!(
        manager.discover(),
        Availability::Compatible(runtime.clone())
    );
    let reused = manager
        .install(
            |_, _| panic!("must not replace an existing install"),
            &AtomicBool::new(false),
            &|_| {},
        )
        .unwrap();
    assert_eq!(runtime, reused);
}
