#[cfg(target_os = "macos")]
use super::{SpecItem, action_from_id};
use super::{TrayAction, TraySnapshot, icon};
use gpui::AsyncApp;
use tray_icon::menu::MenuEvent;
#[cfg(target_os = "macos")]
use tray_icon::menu::{CheckMenuItem, IsMenuItem, Menu, MenuItem, PredefinedMenuItem, Submenu};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

pub(super) struct Backend {
    // Fields drop in declaration order. Destroy the tray and its popup before
    // the Windows bitmaps that the popup borrows.
    tray: TrayIcon,
    #[cfg(target_os = "windows")]
    menu: super::windows_menu::TrayMenu,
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
        #[cfg(target_os = "macos")]
        MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
            if let Some(action) = action_from_id(&event.id().0) {
                let _ = tx.try_send(action);
            }
        }));
        #[cfg(target_os = "windows")]
        let (menu, slot_leaf_ids) = super::windows_menu::TrayMenu::new();
        #[cfg(target_os = "windows")]
        MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
            if let Some(action) = super::windows_menu::resolve_action(&event.id().0, &slot_leaf_ids)
            {
                let _ = tx.try_send(action);
            }
        }));

        #[cfg(target_os = "macos")]
        let img = icon::render()?;
        #[cfg(target_os = "windows")]
        let img = icon::render(false, Default::default())?;
        let icon = Icon::from_rgba(img.data, img.width, img.height).ok()?;
        #[cfg(target_os = "macos")]
        let root_menu = build_menu(&TraySnapshot::default());
        // The first update installs the current snapshot in the same poll.
        #[cfg(target_os = "windows")]
        let root_menu = menu.menu_clone();
        let tray = TrayIconBuilder::new()
            .with_icon(icon)
            .with_icon_as_template(true)
            .with_tooltip("hitty")
            .with_menu(Box::new(root_menu))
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
            menu,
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
        if previous.is_none_or(|old| {
            old.agents != snap.agents
                || old.notify_mode != snap.notify_mode
                || old.locale != snap.locale
        }) {
            self.menu.sync(snap);
        }
        let tooltip = snap.tooltip();
        if self.tooltip != tooltip && self.tray.set_tooltip(Some(&tooltip)).is_ok() {
            self.tooltip = tooltip;
        }
        let attention = snap.attention();
        let badge_size = snap.attention_badge_size;
        if attention == self.attention && (!attention || badge_size == self.badge_size) {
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

#[cfg(target_os = "macos")]
fn build_menu(snap: &TraySnapshot) -> Menu {
    let menu = Menu::new();
    for item in super::menu_spec(snap) {
        if let Err(e) = append(&menu, &item) {
            log::warn!("tray menu item failed to append: {e}");
        }
    }
    menu
}

#[cfg(target_os = "macos")]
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

#[cfg(target_os = "macos")]
fn leaf_item(item: &SpecItem) -> Box<dyn IsMenuItem> {
    let SpecItem::Item {
        id,
        label,
        checked,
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
    use crate::core::config::NotifyMode;
    use crate::ui::tray::{
        AgentRow, SpecItem, action_from_id, menu_spec,
        windows_menu::{SlotLeafIds, TrayMenu, resolve_action},
    };
    use std::cell::RefCell;
    use std::ptr;
    use tray_icon::menu::{ContextMenu, Menu, MenuItemKind};
    use windows_sys::Win32::{
        Foundation::{HWND, LPARAM, LRESULT, WPARAM},
        Graphics::Gdi::{BITMAP, GetObjectW, HBITMAP},
        System::Threading::{GR_GDIOBJECTS, GR_USEROBJECTS, GetCurrentProcess, GetGuiResources},
        UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, EndMenu, GetMenuItemCount,
            GetMenuItemID, GetMenuItemInfoW, GetSubMenu, HMENU, KillTimer, MENUITEMINFOW,
            MFS_CHECKED, MIIM_BITMAP, MIIM_STATE, MIIM_STRING, PostMessageW, RegisterClassW,
            SetTimer, TPM_RETURNCMD, TrackPopupMenu, UnregisterClassW, WM_APP, WM_ENTERMENULOOP,
            WM_TIMER, WNDCLASSW,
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

    fn user_count() -> u32 {
        unsafe { GetGuiResources(GetCurrentProcess(), GR_USEROBJECTS) }
    }

    fn popup_item_text(hmenu: HMENU, pos: u32) -> String {
        let mut info = MENUITEMINFOW {
            cbSize: size_of::<MENUITEMINFOW>() as u32,
            fMask: MIIM_STRING,
            ..Default::default()
        };
        assert_ne!(unsafe { GetMenuItemInfoW(hmenu, pos, 1, &mut info) }, 0);
        let mut buf = vec![0u16; info.cch as usize + 1];
        info.cch = buf.len() as u32;
        info.dwTypeData = buf.as_mut_ptr();
        assert_ne!(unsafe { GetMenuItemInfoW(hmenu, pos, 1, &mut info) }, 0);
        String::from_utf16_lossy(&buf[..info.cch as usize])
    }

    fn popup_item_checked(hmenu: HMENU, pos: u32) -> bool {
        let mut info = MENUITEMINFOW {
            cbSize: size_of::<MENUITEMINFOW>() as u32,
            fMask: MIIM_STATE,
            ..Default::default()
        };
        assert_ne!(unsafe { GetMenuItemInfoW(hmenu, pos, 1, &mut info) }, 0);
        info.fState & MFS_CHECKED != 0
    }

    fn assert_command_ids_fit_u16(popup: HMENU) {
        let count = unsafe { GetMenuItemCount(popup) };
        assert!(count >= 0);
        for pos in 0..count {
            let sub = unsafe { GetSubMenu(popup, pos) };
            if !sub.is_null() {
                assert_command_ids_fit_u16(sub);
                continue;
            }
            let id = unsafe { GetMenuItemID(popup, pos) };
            assert!(
                id <= u16::MAX as u32,
                "menu item at pos {pos} has command ID {id} > u16::MAX"
            );
        }
    }

    fn assert_agent_avatars(menu: &Menu, slots: &SlotLeafIds, expected: usize) -> Vec<HBITMAP> {
        let popup = menu.hpopupmenu() as _;
        let mut bitmaps = Vec::new();
        for (position, item) in menu.items().iter().enumerate() {
            if !matches!(
                resolve_action(&item.id().0, slots),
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

    fn assert_matches_spec(tray_menu: &TrayMenu, slots: &SlotLeafIds, snap: &TraySnapshot) {
        let menu = tray_menu.menu();
        let popup = menu.hpopupmenu() as _;
        let spec = menu_spec(snap);
        let items = menu.items();
        assert_eq!(items.len(), spec.len());
        assert_eq!(unsafe { GetMenuItemCount(popup) } as usize, spec.len());

        let mut prev_sep = false;
        let mut expected_avatars = 0;
        for (pos, expected) in spec.iter().enumerate() {
            let item = &items[pos];
            match expected {
                SpecItem::Item {
                    id, label, avatar, ..
                } => {
                    prev_sep = false;
                    assert_eq!(popup_item_text(popup, pos as u32), *label);
                    assert_eq!(resolve_action(&item.id().0, slots), action_from_id(id));
                    if avatar.is_some() {
                        expected_avatars += 1;
                    }
                }
                SpecItem::Separator => {
                    assert!(
                        matches!(item, MenuItemKind::Predefined(_)),
                        "expected separator at pos {pos}"
                    );
                    assert!(!prev_sep, "consecutive separators at pos {pos}");
                    prev_sep = true;
                }
                SpecItem::Submenu {
                    label,
                    items: sub_spec,
                } => {
                    prev_sep = false;
                    assert_eq!(popup_item_text(popup, pos as u32), *label);
                    let sub = unsafe { GetSubMenu(popup, pos as i32) };
                    assert!(!sub.is_null());
                    assert_eq!(unsafe { GetMenuItemCount(sub) } as usize, sub_spec.len());
                    let MenuItemKind::Submenu(submenu) = item else {
                        panic!("expected submenu at pos {pos}");
                    };
                    let sub_items = submenu.items();
                    assert_eq!(sub_items.len(), sub_spec.len());
                    for (sub_pos, sub_expected) in sub_spec.iter().enumerate() {
                        let SpecItem::Item {
                            id, label, checked, ..
                        } = sub_expected
                        else {
                            panic!("unexpected non-item in notifications submenu");
                        };
                        assert_eq!(popup_item_text(sub, sub_pos as u32), *label);
                        assert_eq!(
                            popup_item_checked(sub, sub_pos as u32),
                            checked.unwrap_or(false)
                        );
                        assert_eq!(
                            resolve_action(&sub_items[sub_pos].id().0, slots),
                            action_from_id(id)
                        );
                    }
                }
            }
        }
        assert_agent_avatars(menu, slots, expected_avatars);
    }

    #[test]
    fn windows_tray_menu_matches_spec_across_updates() {
        crate::ui::i18n::set_locale("en");
        let (mut tray_menu, slots) = TrayMenu::new();

        let empty = TraySnapshot {
            locale: crate::ui::i18n::current_locale(),
            ..Default::default()
        };
        tray_menu.sync(&empty);
        assert_matches_spec(&tray_menu, &slots, &empty);

        let three = TraySnapshot {
            agents: vec![
                AgentRow {
                    leaf_id: 101,
                    agent: CLIAgent::ALL[0],
                    status: AgentStatus::Waiting,
                    detail: "alpha".into(),
                },
                AgentRow {
                    leaf_id: 202,
                    agent: CLIAgent::ALL[1],
                    status: AgentStatus::Working,
                    detail: "beta".into(),
                },
                AgentRow {
                    leaf_id: 303,
                    agent: CLIAgent::ALL[2],
                    status: AgentStatus::Idle,
                    detail: "gamma".into(),
                },
            ],
            notify_mode: NotifyMode::Unfocused,
            locale: crate::ui::i18n::current_locale(),
            ..Default::default()
        };
        tray_menu.sync(&three);
        assert_matches_spec(&tray_menu, &slots, &three);

        let reordered = TraySnapshot {
            agents: vec![
                AgentRow {
                    leaf_id: 303,
                    agent: CLIAgent::ALL[2],
                    status: AgentStatus::Done,
                    detail: "gamma-done".into(),
                },
                AgentRow {
                    leaf_id: 101,
                    agent: CLIAgent::ALL[0],
                    status: AgentStatus::Working,
                    detail: "alpha-2".into(),
                },
            ],
            notify_mode: NotifyMode::Always,
            locale: crate::ui::i18n::current_locale(),
            ..Default::default()
        };
        tray_menu.sync(&reordered);
        assert_matches_spec(&tray_menu, &slots, &reordered);

        crate::ui::i18n::set_locale("zh-CN");
        let zh = TraySnapshot {
            locale: crate::ui::i18n::current_locale(),
            ..reordered.clone()
        };
        tray_menu.sync(&zh);
        assert_matches_spec(&tray_menu, &slots, &zh);

        crate::ui::i18n::set_locale("en");
        let en = TraySnapshot {
            locale: crate::ui::i18n::current_locale(),
            ..reordered
        };
        tray_menu.sync(&en);
        assert_matches_spec(&tray_menu, &slots, &en);

        tray_menu.sync(&empty);
        assert_matches_spec(&tray_menu, &slots, &empty);
    }

    #[test]
    fn popup_tracking_defers_bitmap_release() {
        struct PopupState {
            tray_menu: TrayMenu,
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
                                state.tray_menu.sync(&TraySnapshot::default());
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

        let (mut tray_menu, slots) = TrayMenu::new();
        let snap = TraySnapshot {
            agents: vec![AgentRow {
                leaf_id: 0,
                agent: CLIAgent::ALL[0],
                status: AgentStatus::Waiting,
                detail: "session 0".into(),
            }],
            ..Default::default()
        };
        tray_menu.sync(&snap);
        let bitmap = assert_agent_avatars(tray_menu.menu(), &slots, 1)[0];
        assert!(bitmap_is_live(bitmap));
        assert!(!super::super::windows_menu::tracking_popup());

        let popup = tray_menu.menu().hpopupmenu() as _;
        POPUP_STATE.with(|slot| {
            *slot.borrow_mut() = Some(PopupState {
                tray_menu,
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

        state.tray_menu.sync(&TraySnapshot::default());
        assert!(assert_agent_avatars(state.tray_menu.menu(), &slots, 0).is_empty());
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

        const ROUNDS: usize = 4000;
        const AGENTS: usize = 8;
        // Warm up the native menu implementation before measuring the process.
        drop(TrayMenu::new());
        let gdi_baseline = gdi_count();
        let user_baseline = user_count();
        let (mut tray_menu, slots) = TrayMenu::new();
        let states = [
            AgentStatus::Waiting,
            AgentStatus::Error,
            AgentStatus::Working,
            AgentStatus::Done,
            AgentStatus::Idle,
        ];
        let modes = [NotifyMode::Never, NotifyMode::Unfocused, NotifyMode::Always];
        let max_gdi = gdi_baseline + (AGENTS * states.len()) as u32;
        let max_user = user_baseline + 8;
        let mut snap = TraySnapshot::default();
        for round in 0..ROUNDS {
            let count = match round % 500 {
                250 => 0,
                251 => 3,
                _ => AGENTS,
            };
            snap.notify_mode = modes[round % modes.len()];
            snap.agents = (0..count)
                .map(|i| AgentRow {
                    leaf_id: (round * AGENTS + i) as u64,
                    agent: CLIAgent::ALL[i],
                    status: states[(i + round) % states.len()],
                    detail: format!("session {round}-{i}"),
                })
                .collect();
            tray_menu.sync(&snap);
            if round == 0 || round == ROUNDS - 1 {
                assert_agent_avatars(tray_menu.menu(), &slots, AGENTS);
                assert_command_ids_fit_u16(tray_menu.menu().hpopupmenu() as _);
                let items = tray_menu.menu().items();
                for (i, row) in snap.agents.iter().enumerate() {
                    assert_eq!(
                        resolve_action(&items[2 + i].id().0, &slots),
                        Some(TrayAction::RevealPane {
                            leaf_id: row.leaf_id
                        })
                    );
                }
            }
            assert!(gdi_count() <= max_gdi, "unbounded GDI use in round {round}");
            assert!(
                user_count() <= max_user,
                "unbounded USER handle use in round {round}"
            );
        }
        assert!(gdi_count() > gdi_baseline);
        let agents = std::mem::take(&mut snap.agents);
        tray_menu.sync(&snap);
        assert_agent_avatars(tray_menu.menu(), &slots, 0);
        assert_eq!(
            gdi_count(),
            gdi_baseline,
            "closing all agents must release their bitmaps"
        );

        // Disabling the tray with live agents drops the popup, then the cache.
        snap.agents = agents;
        tray_menu.sync(&snap);
        assert_agent_avatars(tray_menu.menu(), &slots, AGENTS);
        drop(tray_menu);
        assert_eq!(
            gdi_count(),
            gdi_baseline,
            "tray teardown leaked GDI handles"
        );
        assert_eq!(
            user_count(),
            user_baseline,
            "tray teardown leaked USER handles"
        );
    }
}
