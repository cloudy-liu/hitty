#![windows_subsystem = "windows"]

use std::{env, fs, io, process::Command};

fn launch() -> io::Result<()> {
    let exe = env::current_exe()?;
    let root = exe
        .parent()
        .ok_or_else(|| io::Error::other("Missing Preview directory"))?;
    let app = root.join("app/hitty-app.exe");
    let runtime = root
        .join("runtimes/herdr-core")
        .join(hitty_core::daemon::hc_runtime::INSTALL_VERSION);
    for file in [
        &app,
        &root.join("app/hitty.exe"),
        &root.join("app/hitty-server.exe"),
        &root.join("app/conpty.dll"),
        &root.join("app/OpenConsole.exe"),
        &runtime.join("herdr-core.exe"),
        &runtime.join("conpty/conpty.dll"),
        &runtime.join("conpty/x64/OpenConsole.exe"),
    ] {
        if !file.is_file() {
            return Err(io::Error::other(format!("Missing {}", file.display())));
        }
    }
    let data = root.join("data");
    fs::create_dir_all(&data)?;
    let probe = data.join(format!(".write-test-{}", std::process::id()));
    fs::File::create_new(&probe)?;
    fs::remove_file(probe)?;
    let mut child = Command::new(app);
    if let Some(home) = env::var_os("USERPROFILE") {
        child.current_dir(home);
    }
    child.args(env::args_os().skip(1)).spawn()?;
    Ok(())
}

fn main() {
    if let Err(error) = launch() {
        let message = format!("Extract the entire ZIP into a writable folder.\n\n{error}");
        #[cfg(windows)]
        {
            #[link(name = "user32")]
            unsafe extern "system" {
                fn MessageBoxW(hwnd: isize, text: *const u16, title: *const u16, flags: u32)
                -> i32;
            }
            let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<_>>();
            unsafe {
                MessageBoxW(
                    0,
                    wide(&message).as_ptr(),
                    wide("Hitty Preview").as_ptr(),
                    16,
                );
            }
        }
        eprintln!("{message}");
        std::process::exit(1);
    }
}
