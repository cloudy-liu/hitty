//! The Windows ZIP opts in at build time. A missing config file must never
//! turn a Preview executable into a client of the installed daemon.
pub const ENABLED: bool = cfg!(all(windows, feature = "portable-preview"));

pub fn initialize() {
    #[cfg(windows)]
    if ENABLED && let Err(error) = configure() {
        eprintln!("Hitty Preview: {error}");
        std::process::exit(1);
    }
}

#[cfg(windows)]
fn configure() -> std::io::Result<()> {
    use std::{env, fs, io, path::Path};
    let exe = env::current_exe()?;
    let app = exe
        .parent()
        .ok_or_else(|| io::Error::other("missing app folder"))?;
    let root = app
        .parent()
        .ok_or_else(|| io::Error::other("missing ZIP root"))?;
    let data = root.join("data");
    let profile = data.join("config");
    let state = data.join("state");
    let xdg = data.join("runtime-config");
    let core = xdg.join("herdr-core");
    let hc = root
        .join("runtimes/herdr-core")
        .join(crate::daemon::hc_runtime::INSTALL_VERSION)
        .join("herdr-core.exe");
    if !hc.is_file() {
        return Err(io::Error::other("extract the complete Preview ZIP"));
    }
    for dir in [&profile, &state, &core] {
        fs::create_dir_all(dir)?;
    }
    // Bind the endpoint to this extraction. Copying a used Preview folder
    // must not connect a second daemon to the original core.
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(root.as_os_str().as_encoded_bytes());
    let id = uuid::Uuid::from_bytes(digest[..16].try_into().unwrap());
    let pipe = format!(r"\\.\pipe\hitty-preview-{id}.sock");
    let settings = core.join("config.toml");
    let expected = format!("socket = '{pipe}'\n");
    if fs::read_to_string(&settings).ok().as_ref() != Some(&expected) {
        let temp = core.join(uuid::Uuid::new_v4().to_string());
        fs::write(&temp, expected)?;
        fs::rename(temp, &settings)?;
    }
    let inherited = env::var_os("HITTY_CONFIG_DIR");
    crate::core::config::set_config_dir(profile.clone());
    // Called first in each executable, before starting any worker threads.
    unsafe {
        if inherited.as_deref().map(Path::new) != Some(profile.as_path()) {
            for key in [
                "HITTY",
                "HITTY_PANE",
                "HITTY_WS",
                "HC_TERMINAL_ID",
                "HC_SESSION",
            ] {
                env::remove_var(key);
            }
        }
        env::remove_var("HITTY_PANE_ENGINE");
        env::set_var("HITTY_CONFIG_DIR", profile);
        env::set_var("HITTY_DATA_DIR", data.join("sessions"));
        env::set_var("HITTY_APP", app.join("hitty-app.exe"));
        env::set_var("HITTY_SERVER_EXE", app.join("hitty-server.exe"));
        env::set_var("HITTY_HC_BIN", hc);
        env::set_var("XDG_CONFIG_HOME", xdg);
        env::set_var("XDG_STATE_HOME", state);
        env::set_var("HC_SOCKET", pipe);
    }
    Ok(())
}
