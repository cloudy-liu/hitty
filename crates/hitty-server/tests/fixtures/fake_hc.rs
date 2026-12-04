//! Standalone framed core fixture. Its terminal store survives viewer processes.
use std::io::{self, BufRead, Read, Write};
use std::path::{Path, PathBuf};

fn frame(out: &mut impl Write, channel: u32, kind: u8, bytes: &[u8]) {
    out.write_all(&channel.to_le_bytes()).unwrap();
    out.write_all(&[kind]).unwrap();
    out.write_all(&(bytes.len() as u32).to_le_bytes()).unwrap();
    out.write_all(bytes).unwrap();
    out.flush().unwrap();
}

// Requests come from serde_json; preserve escaped strings and object values.
fn field<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    let start = text.find(&format!("\"{key}\":"))? + key.len() + 3;
    let text = text[start..].trim_start();
    let mut depth = 0;
    let mut quoted = false;
    let mut escaped = false;
    for (i, c) in text.char_indices() {
        if quoted {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                quoted = false;
                if depth == 0 {
                    return Some(&text[..=i]);
                }
            }
        } else {
            match c {
                '"' => quoted = true,
                '{' | '[' => depth += 1,
                '}' | ']' if depth > 0 => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(&text[..=i]);
                    }
                }
                '}' | ']' | ',' if depth == 0 => return Some(text[..i].trim()),
                _ => {}
            }
        }
    }
    Some(text.trim())
}
fn terminals(dir: &Path) -> Vec<String> {
    let mut entries: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("terminal-"))
        .collect();
    entries.sort_by_key(|e| e.file_name());
    entries
        .into_iter()
        .filter_map(|e| std::fs::read_to_string(e.path()).ok())
        .collect()
}
fn main() {
    let dir = std::env::var_os("HITTY_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let mode = std::fs::read_to_string(dir.join("fake-hc-mode")).unwrap_or_default();
    if std::env::args().nth(1).as_deref() == Some("--version") {
        println!(
            "{}",
            if mode == "wrong-binary" {
                "another-program 1.0"
            } else {
                "hc 0.1.21"
            }
        );
        return;
    }
    if mode == "offline" {
        return;
    }
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    let mut hello = String::new();
    input.read_line(&mut hello).unwrap();
    assert!(hello.contains("\"hello\""));
    let generation = if mode == "generation" { 2 } else { 1 };
    let version = if mode == "old-version" {
        "0.1.14"
    } else {
        "0.1.21"
    };
    let methods = if mode == "missing-methods" {
        "[]"
    } else {
        r#"["terminal.run","terminal.attach","terminal.get","terminal.list","terminal.kill","terminal.rm","terminal.send","terminal.wait","events.subscribe"]"#
    };
    let features = if mode == "no-automatic-feature" {
        "[]"
    } else {
        "[\"automatic_input\"]"
    };
    writeln!(output, "{{\"id\":0,\"result\":{{\"generation\":{generation},\"version\":\"{version}\",\"framed\":true,\"features\":{features},\"methods\":{methods}}}}}").unwrap();
    output.flush().unwrap();
    loop {
        let mut header = [0; 9];
        if input.read_exact(&mut header).is_err() {
            break;
        }
        let channel = u32::from_le_bytes(header[..4].try_into().unwrap());
        let kind = header[4];
        let len = u32::from_le_bytes(header[5..].try_into().unwrap()) as usize;
        assert!(len < 4 * 1024 * 1024);
        let mut bytes = vec![0; len];
        input.read_exact(&mut bytes).unwrap();
        if channel == 0 {
            let text = String::from_utf8(bytes).unwrap();
            let id = field(&text, "id").unwrap();
            let address = field(&text, "terminal")
                .unwrap_or("\"t1\"")
                .trim_matches('"');
            let file = dir.join(format!("terminal-{address}"));
            let terminal = std::fs::read_to_string(&file).ok();
            let mut error = None;
            let result = if text.contains("\"events.subscribe\"") {
                format!(
                    "{{\"seq\":0,\"channel\":20,\"terminals\":[{}]}}",
                    terminals(&dir).join(",")
                )
            } else if text.contains("\"terminal.list\"") {
                format!("{{\"terminals\":[{}]}}", terminals(&dir).join(","))
            } else if text.contains("\"terminal.run\"") {
                let next = std::fs::read_to_string(dir.join("fake-next"))
                    .ok()
                    .and_then(|s| s.parse::<u32>().ok())
                    .unwrap_or(1);
                std::fs::write(dir.join("fake-next"), (next + 1).to_string()).unwrap();
                let labels = field(&text, "labels").unwrap_or("{}");
                let cwd = field(&text, "cwd").unwrap_or("\"\"");
                let argv = field(&text, "argv").unwrap_or("[]");
                let doc = format!(
                    "{{\"address\":\"t{next}\",\"pid\":null,\"state\":\"live\",\"labels\":{labels},\"cwd\":{cwd},\"argv\":{argv}}}"
                );
                if mode == "hold-before-run" {
                    std::fs::write(dir.join("run-pending"), "").unwrap();
                    while !dir.join("release-run").exists() {
                        std::thread::sleep(std::time::Duration::from_millis(10));
                    }
                }
                std::fs::write(dir.join(format!("terminal-t{next}")), &doc).unwrap();
                std::fs::write(dir.join("run-completed"), "").unwrap();
                if mode == "hold-run-reply" {
                    while !dir.join("release-run").exists() {
                        std::thread::sleep(std::time::Duration::from_millis(10));
                    }
                }
                if mode == "uncertain-run" {
                    std::fs::write(dir.join("fake-hc-mode"), "").unwrap();
                    return;
                }
                doc
            } else if text.contains("\"terminal.attach\"") {
                if std::fs::read_to_string(dir.join("fake-hc-mode")).unwrap_or_default()
                    == "attach-fail"
                {
                    error = Some("attach temporarily unavailable");
                    "{}".into()
                } else if let Some(terminal) = terminal {
                    let channel = 4 + address.trim_start_matches('t').parse::<u32>().unwrap();
                    frame(&mut output, channel, 0, b"FAKE_HC_READY\r\n");
                    let automatic = mode != "no-automatic-attach";
                    format!(
                        "{{\"channel\":{channel},\"terminal\":{terminal},\"automatic_input\":{automatic}}}"
                    )
                } else {
                    error = Some("not_found");
                    "{}".into()
                }
            } else if text.contains("\"terminal.get\"") {
                terminal.unwrap_or_else(|| {
                    error = Some("not_found");
                    "{}".into()
                })
            } else if text.contains("\"terminal.kill\"") {
                if let Some(terminal) = terminal {
                    std::fs::write(&file, terminal.replace("\"live\"", "\"finished\"")).unwrap();
                }
                "{}".into()
            } else if text.contains("\"terminal.rm\"") {
                let _ = std::fs::remove_file(&file);
                "{}".into()
            } else {
                "{}".into()
            };
            let reply = if let Some(error) = error {
                format!("{{\"id\":{id},\"error\":{{\"code\":-1,\"message\":\"{error}\"}}}}")
            } else {
                format!("{{\"id\":{id},\"result\":{result}}}")
            };
            frame(&mut output, 0, 0, reply.as_bytes());
        } else if channel != 20 {
            match kind {
                0 if bytes == b"FAKE_DISCONNECT\r" => {
                    std::fs::write(dir.join("fake-hc-mode"), "offline").unwrap();
                    return;
                }
                0 if bytes == b"FAKE_GRAPHICS_QUERY\r" => {
                    frame(&mut output, channel, 0, b"\x1b_Gi=7,a=q,t=d;AAAA\x1b\\");
                }
                0 if bytes == b"exit\r" => frame(&mut output, channel, 2, br#"{"exit_code":7}"#),
                0 => frame(&mut output, channel, 0, &bytes),
                6 => frame(&mut output, channel, 0, b"FAKE_AUTOMATIC_INPUT\r\n"),
                5 => frame(
                    &mut output,
                    channel,
                    0,
                    format!("FAKE_FACTS:{}\r\n", String::from_utf8_lossy(&bytes)).as_bytes(),
                ),
                3 => {
                    let cols = u16::from_le_bytes(bytes[..2].try_into().unwrap());
                    let rows = u16::from_le_bytes(bytes[2..4].try_into().unwrap());
                    frame(
                        &mut output,
                        channel,
                        0,
                        format!("FAKE_RESIZE:{cols}x{rows}").as_bytes(),
                    );
                }
                _ => {}
            }
        }
    }
}
