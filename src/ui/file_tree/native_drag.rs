//! Keep GPUI's ordinary ExternalPaths drag inside the source window. Only the
//! Files drag ghost can hand off to the desktop, never an incoming OS drag.
use gpui::{App, ExternalPaths, Window};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "linux")]
mod wayland;
#[cfg(windows)]
mod windows;
#[cfg(target_os = "linux")]
mod x11;

#[derive(Clone, Default)]
pub(super) struct Source {
    #[cfg(target_os = "linux")]
    x11: x11::Source,
    #[cfg(target_os = "linux")]
    wayland: Option<std::rc::Rc<std::cell::RefCell<wayland::Source>>>,
}

impl Source {
    pub(super) fn cancel(&self) -> bool {
        #[cfg(target_os = "linux")]
        if self.x11.cancel() {
            return true;
        }
        false
    }

    pub(super) fn prepare(&mut self, _window: &Window, _cx: &mut App) {
        // A Wayland source needs the button press serial, before the drag starts.
        #[cfg(all(target_os = "linux", not(test)))]
        if self.wayland.is_none()
            && let Ok(display) = raw_window_handle::HasDisplayHandle::display_handle(_window)
            && let raw_window_handle::RawDisplayHandle::Wayland(display) = display.as_raw()
        {
            // The source is window-owned. The queue task only borrows it for
            // the duration of a nonblocking dispatch, never across an await.
            let source = unsafe { wayland::Source::new(display) };
            let weak = std::rc::Rc::downgrade(&source);
            self.wayland = Some(source);
            let executor = _cx.background_executor().clone();
            _cx.foreground_executor()
                .spawn(async move {
                    let mut startup = 3;
                    loop {
                        let active = {
                            let Some(source) = weak.upgrade() else { break };
                            let Ok(active) = source.borrow_mut().pump() else {
                                break;
                            };
                            active
                        };
                        let delay = if active || startup > 0 { 16 } else { 500 };
                        startup = (startup - 1).max(0);
                        executor
                            .timer(std::time::Duration::from_millis(delay))
                            .await;
                    }
                })
                .detach();
        }
    }

    pub(super) fn begin(&self, paths: &ExternalPaths, window: &Window, cx: &mut App) {
        // A fast first motion can already be outside. GPUI sets active_drag
        // immediately after the on_drag callback returns.
        if outside(window) {
            let source = self.clone();
            let paths = paths.clone();
            window.defer(cx, move |window, cx| source.handoff(&paths, window, cx));
        }
    }

    pub(super) fn handoff(&self, paths: &ExternalPaths, window: &mut Window, cx: &mut App) {
        if !cx.has_active_drag() || !outside(window) || paths.paths().is_empty() {
            return;
        }
        // Only a local Files row creates a desktop drag source.
        let host = crate::ui::host_registry::HostRegistry::local(cx);
        if !paths.paths().iter().all(|path| host.is_absolute(path)) {
            return;
        }
        let Ok(handle) = HasWindowHandle::window_handle(window) else {
            return;
        };
        let result = match handle.as_raw() {
            #[cfg(windows)]
            RawWindowHandle::Win32(handle) => windows::start(handle, paths, cx),
            #[cfg(target_os = "macos")]
            RawWindowHandle::AppKit(handle) => macos::start(handle, paths.paths()),
            #[cfg(target_os = "linux")]
            RawWindowHandle::Xcb(handle) => self.x11.start(handle.window.get(), paths.paths()),
            #[cfg(target_os = "linux")]
            RawWindowHandle::Wayland(handle) => {
                let Some(source) = &self.wayland else { return };
                source.borrow_mut().start(handle, paths.paths())
            }
            _ => return,
        };
        match result {
            Ok(()) => {
                cx.stop_active_drag(window);
            }
            Err(error) => log::warn!("Cannot start desktop file drag: {error:#}"),
        }
    }
}

fn outside(window: &Window) -> bool {
    let p = window.mouse_position();
    let size = window.viewport_size();
    #[cfg(all(windows, not(test)))]
    if let Ok(handle) = HasWindowHandle::window_handle(window)
        && let RawWindowHandle::Win32(handle) = handle.as_raw()
        && windows::over_other_window(handle)
    {
        return true;
    }
    p.x < gpui::px(0.) || p.y < gpui::px(0.) || p.x >= size.width || p.y >= size.height
}

#[cfg(any(target_os = "linux", test))]
fn uri_list(paths: &[std::path::PathBuf]) -> anyhow::Result<String> {
    use std::fmt::Write;
    let mut data = String::new();
    for path in paths {
        let url =
            url::Url::from_file_path(path).map_err(|_| anyhow::anyhow!("invalid file path"))?;
        write!(data, "{url}\r\n")?;
    }
    Ok(data)
}

#[cfg(test)]
#[test]
fn desktop_uris_round_trip_reserved_characters_and_unicode() {
    let root = tempfile::tempdir().unwrap();
    let paths = ["报告 #1%.html", "a folder"].map(|name| root.path().join(name));
    let data = uri_list(&paths).unwrap();
    assert!(data.ends_with("\r\n"));
    assert!(data.contains("%20%231%25.html"));
    let received: Vec<_> = data
        .split_terminator("\r\n")
        .map(|line| url::Url::parse(line).unwrap().to_file_path().unwrap())
        .collect();
    assert_eq!(received, paths);
}
