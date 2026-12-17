//! Isolated acceptance transport gate; forwards the real hc CLI unchanged.
use std::{env, fs, process::Command, thread, time::Duration};

fn main() {
    let root = env::current_exe().unwrap().parent().unwrap().to_path_buf();
    assert!(root.join("owned-fixture").is_file());
    let binary = fs::read_to_string(root.join("hc.path")).unwrap();
    let args = env::args_os().skip(1).collect::<Vec<_>>();
    let connect = args.first().is_some_and(|arg| arg == "connect");
    if connect && root.join("paused").exists() {
        thread::sleep(Duration::from_millis(500));
        std::process::exit(97);
    }
    let mut command = Command::new(binary.trim());
    command.args(args);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    let mut child = command.spawn().unwrap();
    if connect {
        fs::write(
            root.join("connection.json"),
            format!(
                "{{\"gate_pid\":{},\"connect_pid\":{}}}",
                std::process::id(),
                child.id()
            ),
        )
        .unwrap();
    }
    std::process::exit(child.wait().unwrap().code().unwrap_or(1));
}
