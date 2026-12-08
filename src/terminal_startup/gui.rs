//! Opt-in driver for the real native window. No direct PTY input is used:
//! keyboard events and paste go through the production GUI entry points.
use super::*;

#[derive(Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
enum Request {
    Key { value: String },
    Text { value: String },
    Paste { value: String },
    Theme { value: String },
    Snapshot,
    Quit,
}

fn key(keystroke: Keystroke, window: &mut Window, cx: &mut App) {
    window.dispatch_event(
        PlatformInput::KeyDown(KeyDownEvent {
            keystroke,
            is_held: false,
            prefer_character_input: false,
        }),
        cx,
    );
}

pub(super) async fn run(
    app: &Entity<HittyApp>,
    handle: AnyWindowHandle,
    control: &std::path::Path,
    seconds: u64,
    cx: &mut AsyncApp,
) -> anyhow::Result<()> {
    std::fs::create_dir_all(control)?;
    cx.update_window(handle, |_, window, cx| {
        app.update(cx, |app, cx| app.focus_active(window, cx));
        window.set_window_title("Hitty native input acceptance");
    })?;
    std::fs::write(control.join("ready"), std::process::id().to_string())?;
    let deadline = Instant::now() + Duration::from_secs(seconds);
    for sequence in 0_u64.. {
        let request_path = control.join(format!("{sequence}.request.json"));
        while !request_path.exists() {
            anyhow::ensure!(Instant::now() < deadline, "native GUI driver timed out");
            cx.background_executor()
                .timer(Duration::from_millis(20))
                .await;
        }
        let request: Request = serde_json::from_slice(&std::fs::read(&request_path)?)?;
        let quit = matches!(request, Request::Quit);
        cx.update_window(handle, |_, window, cx| -> anyhow::Result<()> {
            match request {
                Request::Key { value } => key(Keystroke::parse(&value)?, window, cx),
                Request::Text { value } => {
                    for ch in value.chars() {
                        key(
                            Keystroke {
                                modifiers: Modifiers::default(),
                                key: ch.to_string(),
                                key_char: Some(ch.to_string()),
                            },
                            window,
                            cx,
                        );
                    }
                }
                Request::Paste { value } => {
                    let owner = app.read(cx);
                    let view = owner.tabs[owner.active]
                        .pane
                        .focused_or_first(window, cx)
                        .ok_or_else(|| anyhow::anyhow!("no focused terminal"))?;
                    view.update(cx, |view, cx| view.paste(value, cx));
                }
                Request::Theme { value } => {
                    app.update(cx, |app, cx| app.set_preset(&value, window, cx))
                }
                Request::Snapshot | Request::Quit => {}
            }
            window.refresh();
            let _ = window.draw(cx);
            Ok(())
        })??;
        cx.background_executor()
            .timer(Duration::from_millis(200))
            .await;
        let response = cx.update_window(handle, |_, window, cx| {
            use alacritty_terminal::grid::Dimensions;
            let owner = app.read(cx);
            let focused = owner
                .tabs
                .get(owner.active)
                .and_then(|tab| tab.pane.focused_or_first(window, cx))
                .map(|view| view.read(cx).pane_id);
            let panes = views(owner)
                .into_iter()
                .map(|view| {
                    let view = view.read(cx);
                    let term = view.terminal.term.lock();
                    let dimensions = [term.columns(), term.screen_lines()];
                    drop(term);
                    serde_json::json!({
                        "pane_id": view.pane_id, "screen": screen(view),
                        "at_prompt": view.terminal.at_prompt(),
                        "prompt_seq": view.terminal.prompt_seq(),
                        "editor_active": view.input_active(), "marked_text": view.marked_text,
                        "dimensions": dimensions,
                    })
                })
                .collect::<Vec<_>>();
            serde_json::json!({"sequence": sequence, "focused": focused,
                "active_tab": owner.active, "tabs": owner.tabs.len(), "panes": panes,
                "display_scale": window.scale_factor()})
        })?;
        let response_path = control.join(format!("{sequence}.response.json"));
        let temporary = response_path.with_extension("tmp");
        std::fs::write(&temporary, serde_json::to_vec_pretty(&response)?)?;
        std::fs::rename(temporary, response_path)?;
        if quit {
            cx.update_window(handle, |_, window, cx| {
                window.blur();
                window.refresh();
                let _ = window.draw(cx);
                window.remove_window();
            })?;
            return Ok(());
        }
    }
    unreachable!()
}
