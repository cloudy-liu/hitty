//! Windows popup menus borrow their item bitmaps. muda 0.19.3 converts each
//! IconMenuItem to another HBITMAP on append without keeping an owner for it.
//! Append regular text commands instead and supply our own popup artwork.
use super::{TraySnapshot, icon};
use crate::core::cli_agent::{AgentStatus, CLIAgent};
use std::ptr;
use tray_icon::menu::{ContextMenu, Menu};
use windows_sys::Win32::{
    Graphics::Gdi::{
        BITMAPINFO, BITMAPINFOHEADER, CreateDIBSection, DIB_RGB_COLORS, DeleteObject, HBITMAP,
    },
    System::Threading::GetCurrentThreadId,
    UI::WindowsAndMessaging::{
        GUI_POPUPMENUMODE, GUITHREADINFO, GetGUIThreadInfo, GetMenuItemCount, MENUITEMINFOW,
        MIIM_BITMAP, SetMenuItemInfoW,
    },
};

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

type Key = (CLIAgent, AgentStatus);

#[derive(Default)]
pub(super) struct Avatars(Vec<(Key, Bitmap)>);

impl Avatars {
    // Only the agent type and status affect the pixels. Share across sessions
    // and rebuilds, keeping at most four states per active agent type.
    fn bitmap(&mut self, key: Key) -> Option<HBITMAP> {
        if let Some((_, bitmap)) = self.0.iter().find(|(k, _)| *k == key) {
            return Some(bitmap.0);
        }
        let bitmap = Bitmap::new(key)?;
        let handle = bitmap.0;
        self.0.push((key, bitmap));
        Some(handle)
    }

    pub(super) fn attach(&mut self, menu: &Menu, key: Key) {
        let Some(bitmap) = self.bitmap(key) else {
            return; // The text command is already usable.
        };
        let popup = menu.hpopupmenu() as _;
        let info = MENUITEMINFOW {
            cbSize: size_of::<MENUITEMINFOW>() as u32,
            fMask: MIIM_BITMAP,
            hbmpItem: bitmap,
            ..Default::default()
        };
        // The popup belongs to menu and the last item is the row just
        // appended. Use its position to avoid depending on muda's internal IDs.
        let count = unsafe { GetMenuItemCount(popup) };
        if count <= 0 || unsafe { SetMenuItemInfoW(popup, (count - 1) as u32, 1, &info) } == 0 {
            log::warn!(
                "could not attach tray avatar: {}",
                std::io::Error::last_os_error()
            );
        }
    }

    pub(super) fn retain_agents(&mut self, snap: &TraySnapshot) {
        self.0
            .retain(|((agent, _), _)| snap.agents.iter().any(|row| row.agent == *agent));
    }
}

struct Bitmap(HBITMAP);

impl Bitmap {
    fn new((agent, status): Key) -> Option<Self> {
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
        // Each successful CreateDIBSection has a single owner.
        unsafe { DeleteObject(self.0) };
    }
}
