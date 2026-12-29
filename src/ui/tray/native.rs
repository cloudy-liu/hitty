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
    #[cfg(not(target_os = "macos"))]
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
        #[cfg(not(target_os = "macos"))]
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
            #[cfg(not(target_os = "macos"))]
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
        if (attention != self.attention || snap.attention_badge_size != self.badge_size)
            && let Some(img) = icon::render(attention, snap.attention_badge_size)
            && let Ok(icon) = Icon::from_rgba(img.data, img.width, img.height)
            && self.tray.set_icon(Some(icon)).is_ok()
        {
            self.attention = attention;
            self.badge_size = snap.attention_badge_size;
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
                let child: Box<dyn IsMenuItem> = match child {
                    SpecItem::Item { .. } => leaf_item(child),
                    _ => Box::new(PredefinedMenuItem::separator()),
                };
                if let Err(e) = sub.append(child.as_ref()) {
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
    use tray_icon::menu::ContextMenu;
    use windows_sys::Win32::{
        System::Threading::{GR_GDIOBJECTS, GetCurrentProcess, GetGuiResources},
        UI::WindowsAndMessaging::{GetMenuItemInfoW, MENUITEMINFOW, MIIM_BITMAP},
    };

    fn gdi_count() -> u32 {
        unsafe { GetGuiResources(GetCurrentProcess(), GR_GDIOBJECTS) }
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

        let mut avatars = Avatars::default();
        let mut snap = TraySnapshot::default();
        let mut menu = build_menu(&snap, &mut avatars);
        let baseline = gdi_count();
        let states = [
            AgentStatus::Waiting,
            AgentStatus::Working,
            AgentStatus::Done,
            AgentStatus::Idle,
        ];
        for round in 0..1250 {
            snap.agents = (0..8)
                .map(|i| AgentRow {
                    leaf_id: i as u64,
                    agent: CLIAgent::ALL[i],
                    status: states[(i + round) % states.len()],
                    detail: format!("session {i}"),
                })
                .collect();
            let next = build_menu(&snap, &mut avatars);
            drop(menu);
            menu = next;
            avatars.retain_agents(&snap);
            if round == 0 || round == 1249 {
                for row in 0..8 {
                    let mut info = MENUITEMINFOW {
                        cbSize: size_of::<MENUITEMINFOW>() as u32,
                        fMask: MIIM_BITMAP,
                        ..Default::default()
                    };
                    // Show Hitty and a separator precede the agent rows.
                    assert_ne!(
                        unsafe { GetMenuItemInfoW(menu.hpopupmenu() as _, row + 2, 1, &mut info) },
                        0
                    );
                    assert!(!info.hbmpItem.is_null(), "missing avatar on row {row}");
                }
            }
            assert!(
                gdi_count() <= baseline + 8 * 4,
                "unbounded GDI use in round {round}"
            );
        }
        assert!(gdi_count() > baseline);
        let empty = TraySnapshot::default();
        let _empty_menu = build_menu(&empty, &mut avatars);
        drop(menu);
        avatars.retain_agents(&empty);
        assert_eq!(
            gdi_count(),
            baseline,
            "closing all agents must release their bitmaps"
        );
    }
}
