//! Persistent Windows tray menu with owned avatar bitmaps.
//!
//! muda 0.19.3 has two Windows hazards when menus are rebuilt: each
//! IconMenuItem leaks an unowned HBITMAP on append, and each new item draws
//! from a monotonic u32 ID counter that WM_COMMAND truncates via LOWORD(wparam)
//! so clicks stop matching past 65,535. Keep one Menu alive, pool agent slots,
//! and attach our own HBITMAPs directly to the popup menu.
use super::{TrayAction, TraySnapshot, icon};
use crate::core::cli_agent::{AgentStatus, CLIAgent};
use crate::core::config::NotifyMode;
use crate::ui::i18n::{L10nKey, t};
use std::ptr;
use std::sync::{Arc, Mutex};
use tray_icon::menu::{CheckMenuItem, ContextMenu, Menu, MenuItem, PredefinedMenuItem, Submenu};
use windows_sys::Win32::{
    Graphics::Gdi::{
        BITMAPINFO, BITMAPINFOHEADER, CreateDIBSection, DIB_RGB_COLORS, DeleteObject, HBITMAP,
    },
    System::Threading::GetCurrentThreadId,
    UI::WindowsAndMessaging::{
        GUI_POPUPMENUMODE, GUITHREADINFO, GetGUIThreadInfo, MENUITEMINFOW, MIIM_BITMAP,
        MIIM_STRING, SetMenuItemInfoW,
    },
};

const AGENT_START: usize = 2; // Show Hitty at 0, top separator at 1.
const AGENT_SLOT_PREFIX: &str = "agent-slot:";

pub(super) type SlotLeafIds = Arc<Mutex<Vec<u64>>>;

pub(super) fn resolve_action(id: &str, slots: &SlotLeafIds) -> Option<TrayAction> {
    if let Some(slot) = id
        .strip_prefix(AGENT_SLOT_PREFIX)
        .and_then(|s| s.parse::<usize>().ok())
    {
        return slots
            .lock()
            .ok()?
            .get(slot)
            .copied()
            .map(|leaf_id| TrayAction::RevealPane { leaf_id });
    }
    super::action_from_id(id)
}

// TrackPopupMenu runs a nested message loop. A refresh dispatched inside it
// must not retire the menu or its bitmaps while Windows is still drawing it.
pub(super) fn tracking_popup() -> bool {
    let mut info = GUITHREADINFO {
        cbSize: size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };
    unsafe {
        GetGUIThreadInfo(GetCurrentThreadId(), &mut info) != 0
            && info.flags & GUI_POPUPMENUMODE != 0
    }
}

type AvatarKey = (CLIAgent, AgentStatus);

#[derive(Default)]
struct Avatars {
    bitmaps: Vec<(AvatarKey, Bitmap)>,
}

impl Avatars {
    // Only the agent type and status affect the pixels. Share across sessions
    // and updates, keeping at most four states per active agent type.
    fn bitmap(&mut self, key: AvatarKey) -> Option<HBITMAP> {
        if let Some((_, bitmap)) = self.bitmaps.iter().find(|(k, _)| *k == key) {
            return Some(bitmap.0);
        }
        let bitmap = Bitmap::new(key)?;
        let handle = bitmap.0;
        self.bitmaps.push((key, bitmap));
        Some(handle)
    }

    fn set_item_bitmap(&mut self, menu: &Menu, position: u32, key: Option<AvatarKey>) -> bool {
        let hbitmap = match key {
            Some(key) => {
                let Some(bitmap) = self.bitmap(key) else {
                    return false;
                };
                bitmap
            }
            None => ptr::null_mut(),
        };
        let popup = menu.hpopupmenu() as _;
        let info = MENUITEMINFOW {
            cbSize: size_of::<MENUITEMINFOW>() as u32,
            fMask: MIIM_BITMAP,
            hbmpItem: hbitmap,
            ..Default::default()
        };
        if unsafe { SetMenuItemInfoW(popup, position, 1, &info) } == 0 {
            log::warn!(
                "could not attach tray avatar: {}",
                std::io::Error::last_os_error()
            );
            return false;
        }
        true
    }

    fn retain_agents(&mut self, snap: &TraySnapshot) {
        self.bitmaps
            .retain(|((agent, _), _)| snap.agents.iter().any(|row| row.agent == *agent));
    }
}

struct AgentSlot {
    item: MenuItem,
    text: String,
    attached: Option<AvatarKey>,
}

pub(super) struct TrayMenu {
    // Drop Menu (and its HMENU/hpopupmenu) before `avatars` frees borrowed HBITMAPs.
    menu: Menu,
    show: MenuItem,
    _top_sep: PredefinedMenuItem,
    agent_sep: PredefinedMenuItem,
    has_agent_sep: bool,
    notify_sub: Submenu,
    notify_items: [(NotifyMode, CheckMenuItem); 3],
    settings: MenuItem,
    updates: MenuItem,
    _bottom_sep: PredefinedMenuItem,
    quit: MenuItem,
    slots: Vec<AgentSlot>,
    active_agents: usize,
    slot_leaf_ids: SlotLeafIds,
    notify_mode: Option<NotifyMode>,
    locale: &'static str,
    avatars: Avatars,
}

fn notify_label(mode: NotifyMode) -> &'static str {
    match mode {
        NotifyMode::Never => t(L10nKey::NotifyModeNever),
        NotifyMode::Unfocused => t(L10nKey::NotifyModeUnfocused),
        NotifyMode::Always => t(L10nKey::NotifyModeAlways),
    }
}

impl TrayMenu {
    pub(super) fn new() -> (Self, SlotLeafIds) {
        let menu = Menu::new();
        let show = MenuItem::with_id("show", t(L10nKey::TrayShowHitty), true, None);
        let top_sep = PredefinedMenuItem::separator();
        let agent_sep = PredefinedMenuItem::separator();
        let notify_sub = Submenu::new(t(L10nKey::TrayNotifications), true);
        let notify_items = [
            (
                NotifyMode::Never,
                CheckMenuItem::with_id(
                    "notify:never",
                    notify_label(NotifyMode::Never),
                    true,
                    false,
                    None,
                ),
            ),
            (
                NotifyMode::Unfocused,
                CheckMenuItem::with_id(
                    "notify:unfocused",
                    notify_label(NotifyMode::Unfocused),
                    true,
                    false,
                    None,
                ),
            ),
            (
                NotifyMode::Always,
                CheckMenuItem::with_id(
                    "notify:always",
                    notify_label(NotifyMode::Always),
                    true,
                    false,
                    None,
                ),
            ),
        ];
        for (_, item) in &notify_items {
            if let Err(e) = notify_sub.append(item) {
                log::warn!("tray submenu item failed to append: {e}");
            }
        }
        let settings = MenuItem::with_id("settings", t(L10nKey::AppMenuSettings), true, None);
        let updates = MenuItem::with_id("updates", t(L10nKey::AppMenuCheckForUpdates), true, None);
        let bottom_sep = PredefinedMenuItem::separator();
        let quit = MenuItem::with_id("quit", t(L10nKey::AppMenuQuit), true, None);

        for item in [
            &show as &dyn tray_icon::menu::IsMenuItem,
            &top_sep,
            &notify_sub,
            &settings,
            &updates,
            &bottom_sep,
            &quit,
        ] {
            if let Err(e) = menu.append(item) {
                log::warn!("tray menu item failed to append: {e}");
            }
        }

        let slot_leaf_ids = Arc::new(Mutex::new(Vec::new()));
        let tray_menu = Self {
            menu,
            show,
            _top_sep: top_sep,
            agent_sep,
            has_agent_sep: false,
            notify_sub,
            notify_items,
            settings,
            updates,
            _bottom_sep: bottom_sep,
            quit,
            slots: Vec::new(),
            active_agents: 0,
            slot_leaf_ids: slot_leaf_ids.clone(),
            notify_mode: None,
            locale: crate::ui::i18n::current_locale(),
            avatars: Avatars::default(),
        };
        (tray_menu, slot_leaf_ids)
    }

    pub(super) fn menu_clone(&self) -> Menu {
        self.menu.clone()
    }

    #[cfg(test)]
    pub(super) fn menu(&self) -> &Menu {
        &self.menu
    }

    pub(super) fn sync(&mut self, snap: &TraySnapshot) {
        let locale = if snap.locale.is_empty() {
            crate::ui::i18n::current_locale()
        } else {
            snap.locale
        };
        if self.locale != locale {
            self.show.set_text(t(L10nKey::TrayShowHitty));
            self.settings.set_text(t(L10nKey::AppMenuSettings));
            self.updates.set_text(t(L10nKey::AppMenuCheckForUpdates));
            self.quit.set_text(t(L10nKey::AppMenuQuit));
            for (mode, item) in &self.notify_items {
                item.set_text(notify_label(*mode));
            }
            let notify_text = t(L10nKey::TrayNotifications);
            self.notify_sub.set_text(notify_text);
            // muda 0.19.3 truncates a submenu HMENU to u32 in Submenu::set_text,
            // so update the popup label by position on Win64 directly.
            let notify_pos =
                (AGENT_START + self.active_agents + usize::from(self.has_agent_sep)) as u32;
            let mut wide: Vec<u16> = notify_text
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let info = MENUITEMINFOW {
                cbSize: size_of::<MENUITEMINFOW>() as u32,
                fMask: MIIM_STRING,
                dwTypeData: wide.as_mut_ptr(),
                ..Default::default()
            };
            let popup = self.menu.hpopupmenu() as _;
            if unsafe { SetMenuItemInfoW(popup, notify_pos, 1, &info) } == 0 {
                log::warn!(
                    "could not update tray notifications label: {}",
                    std::io::Error::last_os_error()
                );
            }
            self.locale = locale;
        }

        if self.notify_mode != Some(snap.notify_mode) {
            for (mode, item) in &self.notify_items {
                item.set_checked(*mode == snap.notify_mode);
            }
            self.notify_mode = Some(snap.notify_mode);
        }

        let desired = snap.agents.len();
        if self.active_agents > desired {
            for idx in (desired..self.active_agents).rev() {
                let slot = &mut self.slots[idx];
                if let Err(e) = self.menu.remove(&slot.item) {
                    log::warn!("tray agent item failed to remove: {e}");
                }
                slot.attached = None;
            }
            self.active_agents = desired;
            if desired == 0 && self.has_agent_sep {
                if let Err(e) = self.menu.remove(&self.agent_sep) {
                    log::warn!("tray agent separator failed to remove: {e}");
                } else {
                    self.has_agent_sep = false;
                }
            }
        }
        if desired > self.active_agents {
            if !self.has_agent_sep {
                if let Err(e) = self
                    .menu
                    .insert(&self.agent_sep, AGENT_START + self.active_agents)
                {
                    log::warn!("tray agent separator failed to insert: {e}");
                } else {
                    self.has_agent_sep = true;
                }
            }
            for idx in self.active_agents..desired {
                if idx == self.slots.len() {
                    self.slots.push(AgentSlot {
                        item: MenuItem::with_id(
                            format!("{AGENT_SLOT_PREFIX}{idx}"),
                            "",
                            true,
                            None,
                        ),
                        text: String::new(),
                        attached: None,
                    });
                }
                let label = super::agent_row_label(&snap.agents[idx]);
                let slot = &mut self.slots[idx];
                if slot.text != label {
                    slot.item.set_text(&label);
                    slot.text = label;
                }
                if let Err(e) = self.menu.insert(&slot.item, AGENT_START + idx) {
                    log::warn!("tray agent item failed to insert: {e}");
                    break;
                }
                self.active_agents += 1;
            }
        }

        for (idx, row) in snap.agents.iter().take(self.active_agents).enumerate() {
            let slot = &mut self.slots[idx];
            let label = super::agent_row_label(row);
            if slot.text != label {
                slot.item.set_text(&label);
                slot.text = label;
            }
            let key = (row.agent, row.status);
            if slot.attached != Some(key) {
                let pos = (AGENT_START + idx) as u32;
                if self.avatars.set_item_bitmap(&self.menu, pos, Some(key)) {
                    slot.attached = Some(key);
                } else {
                    if slot.attached.is_some() {
                        self.avatars.set_item_bitmap(&self.menu, pos, None);
                    }
                    slot.attached = None;
                }
            }
        }

        if let Ok(mut ids) = self.slot_leaf_ids.lock() {
            ids.clear();
            ids.extend(
                snap.agents
                    .iter()
                    .take(self.active_agents)
                    .map(|row| row.leaf_id),
            );
        }

        // Every removed or reassigned slot has already detached any old HBITMAP.
        self.avatars.retain_agents(snap);
    }
}

struct Bitmap(HBITMAP);

impl Bitmap {
    fn new((agent, status): AvatarKey) -> Option<Self> {
        // Match muda's 16px menu slot. tiny-skia already supplies premultiplied
        // alpha. A top-down 32-bit DIB needs the same pixels in BGRA order.
        const SIDE: u32 = 16;
        let pm = icon::agent_avatar(agent, status)?;
        let rgba = image::RgbaImage::from_raw(pm.width(), pm.height(), pm.take())?;
        let mut pixels =
            image::imageops::resize(&rgba, SIDE, SIDE, image::imageops::FilterType::Triangle);
        for pixel in pixels.pixels_mut() {
            pixel.0.swap(0, 2);
        }
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: SIDE as i32,
                biHeight: -(SIDE as i32),
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = ptr::null_mut();
        let handle = unsafe {
            CreateDIBSection(
                ptr::null_mut(),
                &info,
                DIB_RGB_COLORS,
                &mut bits,
                ptr::null_mut(),
                0,
            )
        };
        if handle.is_null() {
            return None;
        }
        let bitmap = Self(handle);
        if bits.is_null() {
            return None;
        }
        // A fresh 32-bit DIB has exactly SIDE * 4 bytes per row, with no
        // padding. No menu can reference this allocation until we return.
        unsafe { ptr::copy_nonoverlapping(pixels.as_ptr(), bits.cast(), pixels.len()) };
        Some(bitmap)
    }
}

impl Drop for Bitmap {
    fn drop(&mut self) {
        unsafe { DeleteObject(self.0) };
    }
}
