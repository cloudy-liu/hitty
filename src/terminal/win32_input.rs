//! ConPTY's win32-input-mode (`CSI ? 9001 h`).
//!
//! Windows ConPTY asks the host to encode keys as `KEY_EVENT_RECORD`s
//! (`CSI Vk;Sc;Uc;Kd;Cs;Rc _`) so Shift+Enter is distinguishable from Enter.
//! WezTerm honours that request; hitty used to ignore it, so Codex on Windows
//! saw Shift+Enter as a plain CR. Kitty remains the higher-priority encoding
//! when an application has negotiated it (Claude Code, Cursor, Agy).

/// Win32 `KEY_EVENT_RECORD` encoding for modified Enter and Escape.
///
/// Modified Enter would otherwise collapse to a plain `VK_RETURN`. Escape
/// needs a complete record too: after the first Win32 input sequence, ConPTY
/// buffers a lone ESC as the start of an incomplete sequence.
/// Press and release are both emitted — WezTerm does the same, and crossterm
/// on Windows matches `insert_newline` on press while ignoring release.
pub(crate) fn encode_win32_key(
    key: &str,
    shift: bool,
    alt: bool,
    control: bool,
) -> Option<Vec<u8>> {
    // Virtual key, scan code, and Unicode character for KEY_EVENT_RECORD.
    let (vk, scan, unicode) = match key {
        "enter" if shift || alt || control => (13, 28, 13),
        "escape" => (27, 1, 27),
        _ => return None,
    };
    const SHIFT_PRESSED: u32 = 0x10;
    const LEFT_ALT_PRESSED: u32 = 0x02;
    const LEFT_CTRL_PRESSED: u32 = 0x08;
    let cs = u32::from(shift) * SHIFT_PRESSED
        + u32::from(alt) * LEFT_ALT_PRESSED
        + u32::from(control) * LEFT_CTRL_PRESSED;
    let mut out = Vec::new();
    for down in [1u32, 0] {
        out.extend_from_slice(format!("\x1b[{vk};{scan};{unicode};{down};{cs};1_").as_bytes());
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::encode_win32_key;

    #[test]
    fn shift_enter_is_vk_return_with_shift_pressed() {
        assert_eq!(
            encode_win32_key("enter", true, false, false),
            Some(b"\x1b[13;28;13;1;16;1_\x1b[13;28;13;0;16;1_".to_vec())
        );
    }

    #[test]
    fn ctrl_enter_uses_left_ctrl() {
        assert_eq!(
            encode_win32_key("enter", false, false, true),
            Some(b"\x1b[13;28;13;1;8;1_\x1b[13;28;13;0;8;1_".to_vec())
        );
    }
}
