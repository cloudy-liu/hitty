use super::{SpecItem, TrayAction, TraySnapshot, action_from_id, icon};
use gpui::AsyncApp;
use tray_icon::menu::{
    CheckMenuItem, IsMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu,
};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

pub(super) struct Backend {
    // Fields drop in declaration order. Destroy the tray and its popup before
    // the Windows bitmaps that the popup borrows.
    tray: TrayIcon,
    #[cfg(target_os = "windows")]
    avatars: super::windows_menu::Avatars,
    #[cfg(target_os = "windows")]
    tooltip: String,
    #[cfg(target_os = "windows")]
    attention: bool,
    #[cfg(target_os = "windows")]
    badge_size: crate::core::config::AttentionBadgeSize,
}

impl Backend {
    pub(super) async fn create(
        tx: smol::channel::Sender<TrayAction>,
        _cx: &AsyncApp,
    ) -> Option<Self> {
        MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
            if let Some(action) = action_from_id(&event.id().0) {
                let _ = tx.try_send(action);
            }
        }));

        #[cfg(target_os = "macos")]
        let img = icon::render()?;
        #[cfg(target_os = "windows")]
        let img = icon::render(false, Default::default())?;
        let icon = Icon::from_rgba(img.data, img.width, img.height).ok()?;
        #[cfg(target_os = "macos")]
        let menu = build_menu(&TraySnapshot::default());
        // The first update installs the current snapshot in the same poll.
        #[cfg(target_os = "windows")]
        let menu = Menu::new();
        let tray = TrayIconBuilder::new()
            .with_icon(icon)
            .with_icon_as_template(true)
            .with_tooltip("hitty")
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(true)
            .build();
        let tray = match tray {
            Ok(tray) => tray,
            Err(e) => {
                log::warn!("failed to create tray icon: {e}");
                return None;
            }
        };

        #[cfg(target_os = "macos")]
        if let Some(status_item) = tray.ns_status_item() {
            if let Some(mtm) = objc2::MainThreadMarker::new() {
                if let Some(button) = status_item.button(mtm) {
                    if let Some(nsimage) = button.image() {
                        let target_h: f64 = 22.0;
                        let aspect = nsimage.size().width / nsimage.size().height;
                        nsimage.setSize(objc2_foundation::NSSize::new(target_h * aspect, target_h));
                    }
                }
            }
        }
        Some(Self {
            tray,
            #[cfg(target_os = "windows")]
            avatars: Default::default(),
            #[cfg(target_os = "windows")]
            tooltip: String::new(),
            #[cfg(target_os = "windows")]
            attention: false,
            #[cfg(target_os = "windows")]
            badge_size: Default::default(),
        })
    }

    #[cfg(target_os = "macos")]
    pub(super) fn update(&mut self, snap: &TraySnapshot) {
        self.tray.set_menu(Some(Box::new(build_menu(snap))));
        let _ = self.tray.set_tooltip(Some(snap.tooltip()));
    }

    #[cfg(target_os = "windows")]
    pub(super) fn update(&mut self, snap: &TraySnapshot, previous: Option<&TraySnapshot>) {
        if previous
            .is_none_or(|old| old.agents != snap.agents || old.notify_mode != snap.notify_mode)
        {
            let menu = build_menu(snap, &mut self.avatars);
            self.tray.set_menu(Some(Box::new(menu)));
            // set_menu synchronously detaches and drops the previous menu.
            self.avatars.retain_agents(snap);
        }
        let tooltip = snap.tooltip();
        if self.tooltip != tooltip && self.tray.set_tooltip(Some(&tooltip)).is_ok() {
            self.tooltip = tooltip;
        }
        let attention = snap.attention();
        let badge_size = snap.attention_badge_size;
        if attention == self.attention && badge_size == self.badge_size {
            return;
        }
        if let Some(img) = icon::render(attention, badge_size)
            && let Ok(icon) = Icon::from_rgba(img.data, img.width, img.height)
            && self.tray.set_icon(Some(icon)).is_ok()
        {
            self.attention = attention;
            self.badge_size = badge_size;
        }
    }
}

fn build_menu(
    snap: &TraySnapshot,
    #[cfg(target_os = "windows")] avatars: &mut super::windows_menu::Avatars,
) -> Menu {
    let menu = Menu::new();
    for item in super::menu_spec(snap) {
        if let Err(e) = append(&menu, &item) {
            log::warn!("tray menu item failed to append: {e}");
            continue;
        }
        #[cfg(target_os = "windows")]
        if let SpecItem::Item {
            avatar: Some(key), ..
        } = item
        {
            avatars.attach(&menu, key);
        }
    }
    menu
}

fn append(menu: &Menu, item: &SpecItem) -> tray_icon::menu::Result<()> {
    match item {
        SpecItem::Item { .. } => menu.append(leaf_item(item).as_ref()),
        SpecItem::Separator => menu.append(&PredefinedMenuItem::separator()),
        SpecItem::Submenu { label, items } => {
            let sub = Submenu::new(label, true);
            for child in items {
                if let Err(e) = sub.append(leaf_item(child).as_ref()) {
                    log::warn!("tray submenu item failed to append: {e}");
                }
            }
            menu.append(&sub)
        }
    }
}

fn leaf_item(item: &SpecItem) -> Box<dyn IsMenuItem> {
    let SpecItem::Item {
        id,
        label,
        checked,
        #[cfg(target_os = "macos")]
        avatar,
        ..
    } = item
    else {
        return Box::new(PredefinedMenuItem::separator());
    };
    if let Some(checked) = checked {
        return Box::new(CheckMenuItem::with_id(
            id.clone(),
            label,
            true,
            *checked,
            None,
        ));
    }
    #[cfg(target_os = "macos")]
    if let Some((agent, status)) = avatar {
        let rendered = icon::agent_avatar(*agent, *status).map(|pm| {
            let img = icon::to_rgba(&pm);
            tray_icon::menu::Icon::from_rgba(img.data, img.width, img.height)
        });
        if let Some(Ok(avatar_icon)) = rendered {
            return Box::new(tray_icon::menu::IconMenuItem::with_id(
                id.clone(),
                label,
                true,
                Some(avatar_icon),
                None,
            ));
        }
    }
    Box::new(MenuItem::with_id(id.clone(), label, true, None))
}

#[cfg(all(test, target_os = "windows"))]
mod tests {
    use super::*;
    use crate::core::cli_agent::{AgentStatus, CLIAgent};
    use crate::ui::tray::{AgentRow, windows_menu::Avatars};
    use std::cell::RefCell;
    use std::ptr;
    use tray_icon::menu::ContextMenu;
    use windows_sys::Win32::{
        Foundation::{HWND, LPARAM, LRESULT, WPARAM},
        Graphics::Gdi::{BITMAP, GetObjectW, HBITMAP},
        System::Threading::{GR_GDIOBJECTS, GetCurrentProcess, GetGuiResources},
        UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, EndMenu, GetMenuItemInfoW, KillTimer,
            MENUITEMINFOW, MIIM_BITMAP, PostMessageW, RegisterClassW, SetTimer, TPM_RETURNCMD,
            TrackPopupMenu, UnregisterClassW, WM_APP, WM_ENTERMENULOOP, WM_TIMER, WNDCLASSW,
        },
    };

    fn bitmap_is_live(bitmap: HBITMAP) -> bool {
        let mut info = BITMAP::default();
        unsafe {
            GetObjectW(
                bitmap,
                size_of::<BITMAP>() as i32,
                ptr::from_mut(&mut info).cast(),
            ) != 0
        }
    }

    fn gdi_count() -> u32 {
        unsafe { GetGuiResources(GetCurrentProcess(), GR_GDIOBJECTS) }
    }

    fn replace_menu(menu: &mut Menu, avatars: &mut Avatars, snap: &TraySnapshot) {
        *menu = build_menu(snap, avatars);
        avatars.retain_agents(snap);
    }

    fn assert_agent_avatars(menu: &Menu, expected: usize) -> Vec<HBITMAP> {
        let popup = menu.hpopupmenu() as _;
        let mut bitmaps = Vec::new();
        for (position, item) in menu.items().iter().enumerate() {
            if !matches!(
                action_from_id(&item.id().0),
                Some(TrayAction::RevealPane { .. })
            ) {
                continue;
            }
            let mut info = MENUITEMINFOW {
                cbSize: size_of::<MENUITEMINFOW>() as u32,
                fMask: MIIM_BITMAP,
                ..Default::default()
            };
            assert_ne!(
                unsafe { GetMenuItemInfoW(popup, position as u32, 1, &mut info) },
                0
            );
            assert!(
                !info.hbmpItem.is_null(),
                "missing avatar for {:?}",
                item.id()
            );
            bitmaps.push(info.hbmpItem);
        }
        assert_eq!(bitmaps.len(), expected);
        bitmaps
    }

    #[test]
    fn popup_tracking_defers_bitmap_release() {
        struct PopupState {
            menu: Menu,
            avatars: Avatars,
            bitmap: HBITMAP,
            saw_tracking: bool,
            alive_during_popup: bool,
        }

        struct WindowGuard {
            hwnd: HWND,
            class: *const u16,
            registered: bool,
        }

        impl Drop for WindowGuard {
            fn drop(&mut self) {
                unsafe {
                    if !self.hwnd.is_null() {
                        KillTimer(self.hwnd, 1);
                        DestroyWindow(self.hwnd);
                    }
                    if self.registered {
                        UnregisterClassW(self.class, ptr::null_mut());
                    }
                }
                POPUP_STATE.with(|slot| {
                    slot.borrow_mut().take();
                });
            }
        }

        thread_local! {
            static POPUP_STATE: RefCell<Option<PopupState>> = const { RefCell::new(None) };
        }

        unsafe extern "system" fn wnd_proc(
            hwnd: HWND,
            msg: u32,
            wparam: WPARAM,
            lparam: LPARAM,
        ) -> LRESULT {
            match msg {
                WM_ENTERMENULOOP => {
                    unsafe { PostMessageW(hwnd, WM_APP, 0, 0) };
                    0
                }
                WM_APP => {
                    POPUP_STATE.with(|slot| {
                        let mut borrow = slot.borrow_mut();
                        if let Some(state) = borrow.as_mut() {
                            let tracking = super::super::windows_menu::tracking_popup();
                            if !tracking {
                                replace_menu(
                                    &mut state.menu,
                                    &mut state.avatars,
                                    &TraySnapshot::default(),
                                );
                            }
                            state.saw_tracking = tracking;
                            state.alive_during_popup = bitmap_is_live(state.bitmap);
                        }
                    });
                    unsafe { EndMenu() };
                    0
                }
                WM_TIMER => {
                    unsafe { EndMenu() };
                    0
                }
                _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
            }
        }

        let mut avatars = Avatars::default();
        let snap = TraySnapshot {
            agents: vec![AgentRow {
                leaf_id: 0,
                agent: CLIAgent::ALL[0],
                status: AgentStatus::Waiting,
                detail: "session 0".into(),
            }],
            ..Default::default()
        };
        let menu = build_menu(&snap, &mut avatars);
        let bitmap = assert_agent_avatars(&menu, 1)[0];
        assert!(bitmap_is_live(bitmap));
        assert!(!super::super::windows_menu::tracking_popup());

        let popup = menu.hpopupmenu() as _;
        POPUP_STATE.with(|slot| {
            *slot.borrow_mut() = Some(PopupState {
                menu,
                avatars,
                bitmap,
                saw_tracking: false,
                alive_during_popup: false,
            });
        });

        let class: Vec<u16> = "hitty-tray-popup-tracking-test\0".encode_utf16().collect();
        let mut guard = WindowGuard {
            hwnd: ptr::null_mut(),
            class: class.as_ptr(),
            registered: false,
        };
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wnd_proc),
            lpszClassName: class.as_ptr(),
            ..Default::default()
        };
        assert_ne!(unsafe { RegisterClassW(&wc) }, 0);
        guard.registered = true;
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                class.as_ptr(),
                ptr::null(),
                0,
                0,
                0,
                0,
                0,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null(),
            )
        };
        assert!(!hwnd.is_null());
        guard.hwnd = hwnd;

        assert_ne!(unsafe { SetTimer(hwnd, 1, 500, None) }, 0);
        unsafe {
            TrackPopupMenu(popup, TPM_RETURNCMD, 0, 0, 0, hwnd, ptr::null());
        }

        let mut state = POPUP_STATE
            .with(|slot| slot.borrow_mut().take())
            .expect("popup state missing after TrackPopupMenu");
        drop(guard);

        assert!(
            state.saw_tracking,
            "expected tracking_popup() inside menu loop"
        );
        assert!(
            state.alive_during_popup,
            "avatar bitmap was released while popup menu was open"
        );
        assert!(!super::super::windows_menu::tracking_popup());

        replace_menu(
            &mut state.menu,
            &mut state.avatars,
            &TraySnapshot::default(),
        );
        assert!(assert_agent_avatars(&state.menu, 0).is_empty());
        assert!(
            !bitmap_is_live(state.bitmap),
            "deferred removal must release the old avatar bitmap"
        );
    }

    #[test]
    fn rebuilding_tray_menus_releases_gdi_bitmaps() {
        // GetGuiResources counts the whole process. Other UI tests create and
        // destroy windows concurrently, so run this measurement on its own.
        const CHILD: &str = "HITTY_TEST_TRAY_GDI_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let name = concat!(
                module_path!(),
                "::rebuilding_tray_menus_releases_gdi_bitmaps"
            );
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", name.split_once("::").unwrap().1, "--nocapture"])
                .env(CHILD, "1")
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success() && stdout.contains("1 passed"),
                "{stdout}\n{}",
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }

        const ROUNDS: usize = 1250;
        const AGENTS: usize = 8;
        let mut avatars = Avatars::default();
        let mut snap = TraySnapshot::default();
        // Warm up the native menu implementation before measuring the process.
        drop(build_menu(&snap, &mut avatars));
        let baseline = gdi_count();
        let mut menu = Menu::new();
        let states = [
            AgentStatus::Waiting,
            AgentStatus::Working,
            AgentStatus::Done,
            AgentStatus::Idle,
        ];
        let max_handles = baseline + (AGENTS * states.len()) as u32;
        for round in 0..ROUNDS {
            snap.agents = (0..AGENTS)
                .map(|i| AgentRow {
                    leaf_id: i as u64,
                    agent: CLIAgent::ALL[i],
                    status: states[(i + round) % states.len()],
                    detail: format!("session {i}"),
                })
                .collect();
            replace_menu(&mut menu, &mut avatars, &snap);
            if round == 0 || round == ROUNDS - 1 {
                assert_agent_avatars(&menu, AGENTS);
            }
            assert!(
                gdi_count() <= max_handles,
                "unbounded GDI use in round {round}"
            );
        }
        assert!(gdi_count() > baseline);
        let agents = std::mem::take(&mut snap.agents);
        replace_menu(&mut menu, &mut avatars, &snap);
        assert_agent_avatars(&menu, 0);
        assert_eq!(
            gdi_count(),
            baseline,
            "closing all agents must release their bitmaps"
        );

        // Disabling the tray with live agents drops the popup, then the cache.
        snap.agents = agents;
        replace_menu(&mut menu, &mut avatars, &snap);
        assert_agent_avatars(&menu, AGENTS);
        drop(menu);
        drop(avatars);
        assert_eq!(gdi_count(), baseline, "tray teardown leaked GDI handles");
    }
}
