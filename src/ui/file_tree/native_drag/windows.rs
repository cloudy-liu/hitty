use crate::ui::{host_ops::HostId, path_display::readable_path};
use gpui::{App, ExternalPaths};
use raw_window_handle::Win32WindowHandle;
use std::{os::windows::ffi::OsStrExt, path::PathBuf, ptr};
use windows::{
    Win32::{
        Foundation::HWND,
        System::{
            Com::{CoTaskMemFree, IDataObject},
            Ole::DROPEFFECT_COPY,
        },
        UI::{
            Input::KeyboardAndMouse::{GetAsyncKeyState, GetCapture, ReleaseCapture, VK_LBUTTON},
            Shell::{
                BHID_DataObject, Common::ITEMIDLIST, SHCreateShellItemArrayFromIDLists,
                SHDoDragDrop, SHParseDisplayName,
            },
        },
    },
    core::PCWSTR,
};

struct Pidl(*mut ITEMIDLIST);

// A target can cover the source, e.g. after switching to another app.
#[cfg(not(test))]
pub(super) fn over_other_window(handle: Win32WindowHandle) -> bool {
    use windows::Win32::{
        Foundation::POINT,
        UI::WindowsAndMessaging::{GetCursorPos, IsChild, WindowFromPoint},
    };
    let hwnd = HWND(handle.hwnd.get() as *mut _);
    let mut point = POINT::default();
    unsafe {
        if GetCapture() != hwnd
            || GetAsyncKeyState(VK_LBUTTON.0.into()) >= 0
            || GetCursorPos(&mut point).is_err()
        {
            return false;
        }
        let target = WindowFromPoint(point);
        target != hwnd && !IsChild(hwnd, target).as_bool()
    }
}

impl Drop for Pidl {
    fn drop(&mut self) {
        // SHParseDisplayName transfers a task-allocator PIDL to its caller.
        unsafe { CoTaskMemFree(Some(self.0.cast())) }
    }
}

fn file_data(paths: &[PathBuf]) -> windows::core::Result<IDataObject> {
    let mut items = Vec::with_capacity(paths.len());
    for path in paths {
        let wide: Vec<_> = readable_path(path, HostId::LOCAL)
            .as_os_str()
            .encode_wide()
            .chain(Some(0))
            .collect();
        let mut pidl = ptr::null_mut();
        unsafe { SHParseDisplayName(PCWSTR(wide.as_ptr()), None, &mut pidl, 0, None)? };
        items.push(Pidl(pidl));
    }
    let ids: Vec<_> = items.iter().map(|item| item.0.cast_const()).collect();
    // Let the shell produce the file formats (including CF_HDROP), even for
    // a selection spanning several parent folders. It copies the PIDLs.
    unsafe {
        let array = SHCreateShellItemArrayFromIDLists(&ids)?;
        array.BindToHandler(None, &BHID_DataObject)
    }
}

pub(super) fn start(
    handle: Win32WindowHandle,
    paths: &ExternalPaths,
    cx: &App,
) -> anyhow::Result<()> {
    let data = file_data(paths.paths())?;
    // OLE pumps a nested event loop. Yield until GPUI has returned from its
    // mouse callback so drops back into Hitty can dispatch input normally.
    cx.foreground_executor()
        .spawn(async move {
            let hwnd = HWND(handle.hwnd.get() as *mut _);
            // Only transfer the capture belonging to the originating window.
            unsafe {
                if GetCapture() != hwnd || GetAsyncKeyState(VK_LBUTTON.0.into()) >= 0 {
                    return;
                }
                if let Err(error) =
                    ReleaseCapture().and_then(|_| SHDoDragDrop(hwnd, &data, None, DROPEFFECT_COPY))
                {
                    log::warn!("Windows file drag failed: {error}");
                }
            }
        })
        .detach();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_drop_exposes_original_files_across_folders() {
        use std::{ffi::OsString, os::windows::ffi::OsStringExt};
        use windows::Win32::{
            System::{
                Com::{DVASPECT_CONTENT, FORMATETC, TYMED_HGLOBAL},
                Ole::{CF_HDROP, OleInitialize, OleUninitialize, ReleaseStgMedium},
            },
            UI::Shell::{DragQueryFileW, HDROP},
        };

        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("folder with spaces");
        std::fs::create_dir(&dir).unwrap();
        let files = [root.path().join("报告 #1.html"), dir.join("two.txt")];
        for file in &files {
            std::fs::write(file, "test").unwrap();
        }
        unsafe {
            OleInitialize(None).unwrap();
            for paths in [&files[..1], &files[..], std::slice::from_ref(&dir)] {
                let data = file_data(paths).unwrap();
                let mut medium = data
                    .GetData(&FORMATETC {
                        cfFormat: CF_HDROP.0,
                        dwAspect: DVASPECT_CONTENT.0,
                        lindex: -1,
                        tymed: TYMED_HGLOBAL.0 as u32,
                        ..Default::default()
                    })
                    .unwrap();
                let drop = HDROP(medium.u.hGlobal.0);
                let count = DragQueryFileW(drop, u32::MAX, None);
                let received: Vec<PathBuf> = (0..count)
                    .map(|i| {
                        let mut name = vec![0; DragQueryFileW(drop, i, None) as usize + 1];
                        let len = DragQueryFileW(drop, i, Some(&mut name)) as usize;
                        OsString::from_wide(&name[..len]).into()
                    })
                    .collect();
                ReleaseStgMedium(&mut medium);
                // Shell expands 8.3 aliases such as RUNNER~1 in the CI temp path.
                // Compare each resolved file in order, including the full name.
                assert_eq!(received.len(), paths.len());
                for (actual, expected) in received.iter().zip(paths) {
                    assert_eq!(
                        actual.canonicalize().unwrap(),
                        expected.canonicalize().unwrap()
                    );
                }
            }
            OleUninitialize();
        }
    }
}
