//! Crash the test executable, never the runner or a user's Hitty process.
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

fn probe(mode: &str, config: &Path) -> Output {
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "crash_child", "--nocapture"])
        .env("HITTY_CRASH_TEST_MODE", mode)
        .env("HITTY_CRASH_TEST_CONFIG", config)
        .env_remove("RUST_BACKTRACE")
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("{mode} crash probe timed out");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    child.wait_with_output().unwrap()
}

#[test]
fn a_fresh_profile_records_panics_and_preserves_the_previous_hook() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("fresh/profile");
    let output = probe("panic", &config);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("previous panic hook"));
    let body = std::fs::read_to_string(config.join("crash.log")).unwrap();
    assert!(body.contains("crash probe panic"), "{body}");
    assert!(body.contains("crash_reporting.rs:"), "{body}");
    assert!(body.contains("probe v"), "{body}");
    assert_eq!(body.matches("=== ").count(), 1, "{body}");
}

#[test]
fn normal_execution_does_not_write_log_records() {
    for previous in [b"previous crash\n".to_vec(), vec![b'x'; 256 * 1024 + 1]] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("crash.log");
        std::fs::write(&path, &previous).unwrap();
        assert!(probe("normal", dir.path()).status.success());
        assert_eq!(std::fs::read(path).unwrap(), previous);
        assert!(!dir.path().join("hitty.log").exists());
    }
}

#[test]
fn an_unavailable_log_directory_does_not_break_startup_or_panic_handling() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("a-file");
    std::fs::write(&config, "keep").unwrap();
    assert!(probe("normal", &config).status.success());
    let output = probe("panic", &config);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("previous panic hook"));
    assert_eq!(std::fs::read_to_string(config).unwrap(), "keep");
}

#[cfg(windows)]
#[test]
fn unhandled_windows_exceptions_are_recorded_on_both_threads() {
    for mode in ["native", "native-worker"] {
        let dir = tempfile::tempdir().unwrap();
        let output = probe(mode, dir.path());
        assert_eq!(output.status.code().unwrap() as u32, 0xc0000005, "{mode}");
        let body = std::fs::read_to_string(dir.path().join("crash.log")).unwrap();
        assert!(body.contains("Windows exception 0xc0000005"), "{body}");
        assert!(body.contains("module="), "{body}");
        assert!(body.contains("offset=0x"), "{body}");
        assert_eq!(body.matches("Windows exception").count(), 1, "{body}");
        assert_eq!(
            std::fs::read(dir.path().join("previous-filter")).unwrap(),
            b"called"
        );
    }
}

#[cfg(windows)]
#[test]
fn stack_overflow_is_recorded_without_using_the_panic_hook() {
    for mode in ["stack", "stack-worker"] {
        let dir = tempfile::tempdir().unwrap();
        let output = probe(mode, dir.path());
        assert!(!output.status.success(), "{mode}");
        let body = std::fs::read_to_string(dir.path().join("crash.log")).unwrap();
        assert!(body.contains("Windows exception 0xc00000fd"), "{body}");
        assert_eq!(body.matches("Windows exception").count(), 1, "{body}");
    }
}

#[cfg(windows)]
#[test]
fn handled_windows_exceptions_do_not_write_crash_records() {
    let dir = tempfile::tempdir().unwrap();
    assert!(probe("handled", dir.path()).status.success());
    assert!(
        std::fs::read(dir.path().join("crash.log"))
            .unwrap_or_default()
            .is_empty()
    );
}

#[cfg(windows)]
#[test]
fn native_records_reuse_the_existing_log_size_limit() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("crash.log");
    std::fs::write(&path, vec![b'x'; 256 * 1024 + 1]).unwrap();
    assert!(!probe("native", dir.path()).status.success());
    let body = std::fs::read_to_string(path).unwrap();
    assert!(body.len() < 4096, "{} bytes", body.len());
    assert!(body.contains("Windows exception 0xc0000005"), "{body}");
}

#[cfg(windows)]
#[test]
fn a_native_exception_appends_after_a_caught_rust_panic() {
    let dir = tempfile::tempdir().unwrap();
    assert!(!probe("panic-then-native", dir.path()).status.success());
    let body = std::fs::read_to_string(dir.path().join("crash.log")).unwrap();
    assert!(body.contains("crash probe panic"), "{body}");
    assert_eq!(body.matches("Windows exception").count(), 1, "{body}");
}

#[test]
fn crash_child() {
    let Ok(mode) = std::env::var("HITTY_CRASH_TEST_MODE") else {
        return;
    };
    let config = std::path::PathBuf::from(std::env::var_os("HITTY_CRASH_TEST_CONFIG").unwrap());
    hitty_core::core::config::set_config_dir(config);
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::Diagnostics::Debug::*;
        // Suppress OS error dialogs only in these disposable test processes.
        SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX);
        SetUnhandledExceptionFilter(Some(previous_filter));
    }
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        eprintln!("previous panic hook");
        previous(info);
    }));
    hitty_core::core::crash::install("probe");
    hitty_core::core::crash::install("probe");
    match mode.as_str() {
        "normal" => std::thread::sleep(Duration::from_millis(50)),
        "panic" => panic!("crash probe panic"),
        #[cfg(windows)]
        "native" => native_fault(),
        #[cfg(windows)]
        "panic-then-native" => {
            let _ = std::panic::catch_unwind(|| panic!("crash probe panic"));
            native_fault();
        }
        #[cfg(windows)]
        "native-worker" => std::thread::spawn(native_fault).join().unwrap(),
        #[cfg(windows)]
        "stack" => {
            overflow(0);
        }
        #[cfg(windows)]
        "stack-worker" => {
            std::thread::Builder::new()
                .name("overflow-probe".into())
                .spawn(|| overflow(0))
                .unwrap()
                .join()
                .unwrap();
        }
        #[cfg(windows)]
        "handled" => unsafe {
            use windows_sys::Win32::System::Diagnostics::Debug::*;
            let handler = AddVectoredExceptionHandler(1, Some(handle_test_exception));
            assert!(!handler.is_null());
            RaiseException(0xc0000005, 0, 0, std::ptr::null());
            RemoveVectoredExceptionHandler(handler);
        },
        _ => panic!("unknown crash probe: {mode}"),
    }
}

#[cfg(windows)]
fn native_fault() {
    // A real unhandled SEH exception, without undefined Rust memory accesses.
    unsafe {
        windows_sys::Win32::System::Diagnostics::Debug::RaiseException(
            0xc0000005,
            1,
            0,
            std::ptr::null(),
        );
    }
}

#[cfg(windows)]
#[inline(never)]
#[allow(unconditional_recursion)]
fn overflow(depth: usize) -> usize {
    let frame = std::hint::black_box([depth as u8; 1024]);
    let value = overflow(std::hint::black_box(depth + 1));
    std::hint::black_box(value + frame[0] as usize)
}

#[cfg(windows)]
unsafe extern "system" fn previous_filter(
    _: *const windows_sys::Win32::System::Diagnostics::Debug::EXCEPTION_POINTERS,
) -> i32 {
    let config = std::env::var_os("HITTY_CRASH_TEST_CONFIG").unwrap();
    let _ = std::fs::write(
        std::path::PathBuf::from(config).join("previous-filter"),
        b"called",
    );
    0
}

#[cfg(windows)]
unsafe extern "system" fn handle_test_exception(
    _: *mut windows_sys::Win32::System::Diagnostics::Debug::EXCEPTION_POINTERS,
) -> i32 {
    -1 // EXCEPTION_CONTINUE_EXECUTION; only the test's continuable RaiseException.
}
