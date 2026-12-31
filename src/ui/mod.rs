pub mod app;
pub mod assets;
pub mod code_editor;
mod diff_context;
pub mod diff_overlay;
pub mod diff_rows;
pub mod diff_selection;
pub mod document_column;
pub mod editor_theme;
pub mod file_copy;
mod file_delete;
pub mod file_icons;
pub mod file_tree;
pub mod forwards;
pub mod hints;
pub mod home;
#[allow(dead_code)]
pub mod host_ops;
#[allow(dead_code)]
pub mod host_registry;
#[cfg(any(windows, target_os = "macos"))]
pub mod html_preview;
pub mod i18n;
pub mod keymap;
pub mod local_link;
pub mod machine_mirror;
pub mod markdown_image;
pub mod markdown_mermaid;
pub mod markdown_preview;
pub mod open_in_icons;
mod outline;
pub mod palette;
pub mod pane;
pub mod pane_drag;
pub mod pane_title;
pub mod path_display;
pub mod pending_pane;
pub mod perf;
pub mod prefill;
pub mod presets;
pub mod project_icons;
pub mod remote_connect;
pub mod remote_workspace;
pub mod reorder;
pub mod right_panel;
pub mod rounding;
pub(crate) mod runtime_settings;
pub mod scm;
pub mod scrollbar;
pub mod settings;
pub mod sftp;
pub mod sftp_host;
mod sidebar_agent_icons;
mod sidebar_hover_card;
pub mod ssh_connect;
pub mod ssh_prompt;
pub mod status_indicator;
pub mod switcher;
pub mod tab_sidebar;
pub mod tab_strip;
pub mod theme;
pub mod tray;
pub mod tree_sync;
pub mod windows;
pub mod worktree_prompt;

/// The two answers a confirmation dialog gets, arranged the way macOS arranges
/// them: the action on the right, where Return lands and where every other app
/// on the machine puts it, and the safe answer on the left, marked as the
/// cancel so it also answers Escape, Space and the initial keyboard focus.
///
/// gpui renders answer 0 rightmost, so the action goes first — `Ok(0)` is
/// "they meant it" and everything else, including a dropped channel, is "leave
/// it alone".
pub(crate) fn confirm_answers(action: &str, keep: &str) -> [gpui::PromptButton; 2] {
    [
        gpui::PromptButton::ok(action),
        gpui::PromptButton::cancel(keep),
    ]
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_action_answers_return_and_the_safe_one_answers_escape() {
        // gpui hands answer 0 to the platform first, and both NSAlert and
        // TaskDialog draw that one on the right and give it Return. Reversing
        // these two puts Delete under the mouse where Cancel belongs.
        let [action, keep] = super::confirm_answers("Delete", "Cancel");
        assert_eq!(action.label(), "Delete");
        assert!(!action.is_cancel(), "answer 0 has to keep Return");
        assert_eq!(keep.label(), "Cancel");
        assert!(keep.is_cancel(), "only a cancel answer is given Escape");
    }
}
