use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use serde::{Deserialize, Serialize};

pub const SUPPORTED_GUI_LANGUAGES: &[&str] = &["en", "zh-CN", "ja-JP"];

#[derive(Default, Clone, Eq, PartialEq, Hash)]
pub struct FontFeatures(pub Arc<Vec<(String, u32)>>);

impl FontFeatures {
    pub fn tag_value_list(&self) -> &[(String, u32)] {
        self.0.as_slice()
    }

    pub fn is_calt_enabled(&self) -> Option<bool> {
        self.0
            .iter()
            .find(|(feature, _)| feature == "calt")
            .map(|(_, value)| *value == 1)
    }
}

impl std::fmt::Debug for FontFeatures {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut debug = f.debug_struct("FontFeatures");
        for (tag, value) in self.tag_value_list() {
            debug.field(tag, value);
        }
        debug.finish()
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(untagged)]
enum FeatureValue {
    Bool(bool),
    Number(serde_json::Number),
}

fn is_valid_feature_tag(tag: &str) -> bool {
    tag.len() == 4 && tag.chars().all(|c| c.is_ascii_alphanumeric())
}

impl<'de> serde::Deserialize<'de> for FontFeatures {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        use serde::de::{MapAccess, Visitor};

        struct FontFeaturesVisitor;

        impl<'de> Visitor<'de> for FontFeaturesVisitor {
            type Value = FontFeatures;

            fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
                formatter.write_str("a map of font features")
            }

            fn visit_map<M>(self, mut access: M) -> Result<Self::Value, M::Error>
            where
                M: MapAccess<'de>,
            {
                let mut feature_list = Vec::new();
                while let Some((key, value)) =
                    access.next_entry::<String, Option<FeatureValue>>()?
                {
                    if !is_valid_feature_tag(&key) {
                        log::error!("Incorrect font feature tag: {key}");
                        continue;
                    }
                    let Some(value) = value else { continue };
                    match value {
                        FeatureValue::Bool(enable) => {
                            feature_list.push((key, u32::from(enable)));
                        }
                        FeatureValue::Number(value) => match value.as_u64() {
                            Some(value) => feature_list.push((key, value as u32)),
                            None => {
                                log::error!(
                                    "Incorrect font feature value {value} for feature tag {key}"
                                );
                                continue;
                            }
                        },
                    }
                }
                Ok(FontFeatures(Arc::new(feature_list)))
            }
        }

        deserializer.deserialize_map(FontFeaturesVisitor)
    }
}

impl serde::Serialize for FontFeatures {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        use serde::ser::SerializeMap;

        let mut map = serializer.serialize_map(None)?;
        for (tag, value) in self.tag_value_list() {
            map.serialize_entry(tag, value)?;
        }
        map.end()
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct Config {
    pub font_family: String,
    pub font_fallbacks: Vec<String>,
    pub font_family_bold: Option<String>,
    pub font_family_italic: Option<String>,
    pub font_features: Option<FontFeatures>,
    pub font_size: f32,
    pub line_height: f32,
    /// The interface's root font size, in pixels — everything outside the
    /// terminal grid is sized against it.
    ///
    /// It is the CSS-style `rem` the whole chrome is laid out in, not one
    /// label's size: raising it scales panel text, section headings and the
    /// spacing derived from them together. Its own default matches the size
    /// the chrome was drawn at, so an existing config renders unchanged.
    #[serde(default = "default_ui_font_size")]
    pub ui_font_size: f32,
    pub theme: String,
    pub theme_preset: String,
    /// Reading theme package; its light/dark variant follows the applied UI mode.
    pub markdown_theme: String,
    /// "default" keeps the platform monospace face; "terminal" follows font_family.
    #[serde(
        default = "default_editor_font_family",
        deserialize_with = "de_editor_font_family"
    )]
    pub editor_font_family: String,
    #[serde(
        default = "default_editor_font_size",
        deserialize_with = "de_editor_font_size"
    )]
    pub editor_font_size: f32,
    #[serde(
        default = "default_editor_line_height",
        deserialize_with = "de_editor_line_height"
    )]
    pub editor_line_height: f32,
    /// Show an explanatory hint when a non-text file cannot be previewed.
    pub show_binary_file_notice: bool,
    #[serde(default = "default_true")]
    pub confirm_file_delete: bool,
    pub theme_follow_system: bool,
    pub theme_preset_light: String,
    pub theme_preset_dark: String,
    #[serde(default = "default_true")]
    pub theme_legible_palette: bool,
    pub window_opacity: Option<f32>,
    pub window_blur: Option<bool>,
    #[serde(default, deserialize_with = "de_lenient")]
    pub window_backdrop: WindowBackdrop,
    #[serde(default = "default_true")]
    pub dim_inactive_panes: bool,
    pub keybindings: HashMap<String, String>,
    #[serde(default = "default_preset")]
    pub keybinding_preset: String,
    #[serde(default = "default_prefix")]
    pub prefix: String,
    pub shell: Option<ShellConfig>,
    /// Which engine hosts a new local pane's PTY: `None`/`"native"` opens it
    /// in the daemon (default), `"herdr-core"` hosts it in a Herdr core over
    /// `hc` (spike, cloudy-liu/hitty#23). `HITTY_PANE_ENGINE` overrides this
    /// for development and tests.
    #[serde(default, deserialize_with = "de_lenient")]
    pub pane_engine: Option<String>,
    /// Lenient on purpose: this is a hand-edited key with a nested shape, and a
    /// typo in one entry must not fail the whole `Config` and hand the user
    /// back defaults that the next settings write would then persist over what
    /// they wrote.
    #[serde(default, deserialize_with = "de_lenient")]
    pub custom_shells: Vec<CustomShell>,

    pub link_url: bool,
    /// What a clicked file link opens in. `None` means the key predates this
    /// setting; [`Config::sanitize`] resolves it, and every reader should go
    /// through [`Config::file_open_mode`] rather than read it raw.
    #[serde(default, deserialize_with = "de_lenient")]
    pub link_file_open: Option<LinkFileOpen>,
    pub link_file_command: Option<String>,
    pub ssh_loopback_forward: bool,
    pub cursor_blink: bool,
    pub scrollback_limit: usize,
    #[serde(default, deserialize_with = "de_lenient")]
    pub new_tab_position: NewTabPosition,
    #[serde(default, deserialize_with = "de_lenient")]
    pub tab_bar_position: TabBarPosition,
    #[serde(default = "default_sidebar_width")]
    pub sidebar_width: f32,
    #[serde(default)]
    pub sidebar_collapsed: bool,
    #[serde(default)]
    pub right_panel_visible: bool,
    #[serde(default = "default_right_panel_width")]
    pub right_panel_width: f32,
    #[serde(default, deserialize_with = "de_lenient")]
    pub right_panel_tab: RightPanelTab,
    /// Last-chosen editor (or `"file-manager"`) for opening a session's working
    /// directory from the Info panel and the `OpenWorkingDirectory` action.
    #[serde(
        default,
        deserialize_with = "de_lenient",
        skip_serializing_if = "Option::is_none"
    )]
    pub open_in_editor: Option<String>,
    /// Whether the Conversation section in the Info panel is collapsed.
    #[serde(default, deserialize_with = "de_lenient")]
    pub info_conversation_collapsed: bool,
    /// Global, not per-overlay — the same call VS Code's
    /// `diffEditor.renderSideBySide` makes.
    #[serde(default, deserialize_with = "de_lenient")]
    pub diff_view: DiffViewMode,
    /// How the code / diff surface shares the window with the terminal — for a
    /// tab that has not been told otherwise. The choice itself is per tab, made
    /// on the document header's context menu; this is the value a fresh tab
    /// starts from, and therefore the one every untold tab is still reading,
    /// which is why the menu never writes it.
    #[serde(default, deserialize_with = "de_lenient")]
    pub document_layout: DocumentLayout,
    /// The share of the terminal column — the flex area between the sidebar and
    /// the right panel — the document column takes when docked. The named
    /// widths land on a third, a half and two thirds; a drag leaves whatever it
    /// leaves, held to [`DOCUMENT_RATIO_MIN`]..=[`DOCUMENT_RATIO_MAX`]. Live
    /// layout narrows it further when the terminal's floor needs the width.
    #[serde(default = "default_document_ratio")]
    pub document_ratio: f32,
    /// The source control panel's history section starts collapsed: a graph
    /// unfurling the first time someone opens the panel is a worse first
    /// impression than one they asked for.
    #[serde(default)]
    pub scm_graph_expanded: bool,
    /// Download small author photos for History; local initials remain available.
    #[serde(default = "default_true")]
    pub scm_remote_avatars: bool,
    #[serde(default, deserialize_with = "de_lenient")]
    pub sidebar_grouping: SidebarGrouping,
    /// Scratch always keeps its arrow.
    #[serde(default = "default_true")]
    pub sidebar_group_arrows: bool,
    #[serde(flatten, with = "sidebar_project_icons")]
    pub sidebar_project_icons: SidebarProjectIcons,
    /// Pixel adjustments relative to the default heading and session sizes.
    #[serde(default, deserialize_with = "de_lenient")]
    pub sidebar_group_font_offset: i32,
    #[serde(default, deserialize_with = "de_lenient")]
    pub sidebar_session_font_offset: i32,
    #[serde(default = "default_true")]
    pub sidebar_diff_preview: bool,
    #[serde(default = "default_true")]
    pub sidebar_agent_status_text: bool,
    /// Show the agent name in sidebar rows. The former combined switch also
    /// controlled this label.
    #[serde(default, alias = "sidebar_agent_product_icons")]
    pub sidebar_agent_names: bool,
    /// Agent slugs that opt into alternate product artwork instead of their
    /// default glyph.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub sidebar_agent_custom_icons: BTreeSet<String>,
    /// Draw a recognized agent pane's icon and name in a row above its
    /// terminal. On by default; the hover toolbar on agent panes does not
    /// depend on it.
    #[serde(default = "default_true")]
    pub show_agent_pane_titles: bool,
    /// Add the title the agent wrote for its own pane (OSC 0/2: what it is
    /// working on) after its name in that row. Off by default.
    #[serde(default)]
    pub show_agent_pane_task_titles: bool,
    /// Custom sidebar group titles, keyed by the group's root path — `""`
    /// stands for the Scratch group. A group without an entry keeps the name
    /// derived from its path, and an entry is removed (not blanked) when the
    /// user commits an empty rename, so the derived name comes back.
    ///
    /// Slated for removal. A sidebar group has no identity to hang a name on
    /// — it is recomputed every frame from a leaf's cwd — so its path is the
    /// only key available, and moving or renaming that root orphans the entry
    /// with nothing to collect it. #756 gives the project a real `Project`
    /// entity that carries its own name; these entries migrate onto it and
    /// this field goes away.
    ///
    /// A `BTreeMap` rather than the `HashMap`s around it: the hashed order is
    /// per-process, so it would rewrite the whole map's key order in the
    /// config file on every save once there is more than one entry.
    #[serde(default)]
    pub sidebar_group_names: BTreeMap<String, String>,
    /// Folded sidebar groups, keyed by the same root path string as
    /// [`Self::sidebar_group_names`] (`""` for the Scratch group). A `BTreeSet`
    /// rather than a `HashSet` so the config file keeps a stable order across
    /// saves.
    #[serde(default)]
    pub sidebar_collapsed_groups: BTreeSet<String>,
    /// Pinned sidebar groups, in the order they appear at the top of the
    /// sidebar. Each entry is a repo or directory root path (`""` is never
    /// pinned).
    #[serde(default)]
    pub sidebar_pinned_groups: Vec<String>,
    #[serde(default, deserialize_with = "de_lenient")]
    pub notify_on_command_finish: NotifyMode,
    /// Audio for Agent completion/input, independent of desktop notifications.
    #[serde(default, deserialize_with = "de_lenient")]
    pub agent_notification_sound: NotifyMode,
    /// Size of the Windows taskbar and tray attention dots.
    #[serde(default, deserialize_with = "de_lenient")]
    pub attention_badge_size: AttentionBadgeSize,
    pub check_for_updates: bool,
    /// Whether a found update is fetched and verified before the user asks for
    /// it. On by default: it turns "spend five minutes downloading" into "press
    /// restart", which is the whole difference between an update people apply
    /// and one they postpone forever. Nothing is ever *installed* without an
    /// explicit choice — the staged package waits in Settings.
    ///
    /// Worth turning off on a metered connection: the packages run 25–30 MB and
    /// a check happens every six hours.
    #[serde(default = "default_true")]
    pub auto_download_updates: bool,
    /// Whether the GUI puts the bundled `hitty` CLI on PATH at launch (see
    /// `core::cli_install`). On by default: the CLI is the agent-facing half of
    /// this product and is worth nothing sitting unreachable inside the bundle.
    /// Off is for people who keep their own `hitty` — a `cargo install` build, a
    /// package manager's copy — and do not want it shadowed.
    #[serde(default = "default_true")]
    pub install_cli_on_path: bool,
    /// GUI-only locale selection. Values: `en` or `zh-CN`.
    /// CLI output stays English so agent/script integrations are stable.
    #[serde(default = "default_gui_language")]
    pub gui_language: String,
    #[serde(default = "default_notify_threshold_secs")]
    pub notify_threshold_secs: u64,
    #[serde(default = "default_true")]
    pub restore_session: bool,
    #[serde(default = "default_true")]
    pub show_tray_icon: bool,
    #[serde(default, deserialize_with = "de_lenient")]
    pub bell: BellMode,
    /// Whether hitty edits the shell prompt itself. On by default: the inline
    /// editor is what gives a prompt selection, undo, a completion menu and the
    /// fuzzy history — none of which a shell's own line editor offers.
    ///
    /// Off hands every keystroke at the prompt straight to the PTY, so zsh's
    /// ZLE / readline / fish own editing again and the keybindings written in a
    /// dotfile work exactly as they do outside hitty. Shell integration itself
    /// stays on: prompt boundaries, cwd, exit status and notifications are
    /// unaffected. `tab_completion` and `history_search` are hitty's own menus,
    /// so both are moot while this is off.
    #[serde(default = "default_true")]
    pub prompt_editor: bool,
    #[serde(default = "default_true")]
    pub tab_completion: bool,
    #[serde(default = "default_true")]
    pub history_search: bool,

    #[serde(default, deserialize_with = "de_lenient")]
    pub cursor_style: CursorStyle,

    pub macos_option_as_alt: bool,
    pub mouse_hide_while_typing: bool,
    pub focus_follows_mouse: bool,
    pub mouse_scroll_multiplier: f32,
    /// Spread a wheel detent over several frames instead of jumping the whole
    /// distance at once. Trackpad gestures are left alone — they are already a
    /// continuous stream, and animating one would just add lag.
    #[serde(default = "default_true")]
    pub smooth_scroll: bool,
    #[serde(default = "default_true")]
    pub mouse_reporting: bool,
    /// Which modifier turns the wheel into a font zoom over a terminal.
    ///
    /// Defaults to the platform modifier, which is what hitty has always done —
    /// but on macOS that is ⌘, a key people are holding half the time for
    /// something else entirely, so the font jumps size while they scroll
    /// (#668). Movable, and switchable off.
    #[serde(default, deserialize_with = "de_lenient")]
    pub mouse_zoom_modifier: MouseZoomModifier,
    pub clipboard_trim_trailing_spaces: bool,
    pub copy_on_select: bool,
    /// Optional HTTP/SOCKS proxy for hitty's *own* update checks and release
    /// downloads; when set it overrides the system proxy and the environment.
    /// Programs running in a pane are unaffected — they inherit their proxy
    /// from their own environment, as in any other terminal.
    ///
    /// Normalised by [`Config::sanitize`], so `Some` always means a non-blank
    /// value. Examples: `http://127.0.0.1:7890`, `socks5://127.0.0.1:1080`.
    #[serde(default)]
    pub http_proxy: Option<String>,
    #[serde(default = "default_true")]
    pub smart_select: bool,
    #[serde(default = "default_word_separators")]
    pub word_separators: String,
    #[serde(default, deserialize_with = "de_lenient")]
    pub startup_mode: StartupMode,
    #[serde(default = "default_true")]
    pub remember_window_size: bool,

    #[serde(default)]
    pub working_directory: WorkingDirectory,
    #[serde(default)]
    pub env: HashMap<String, String>,

    #[serde(default)]
    pub ssh_profiles: Vec<crate::core::ssh_profile::SshProfile>,
    #[serde(default = "default_true")]
    pub verify_host_keys: bool,
    #[serde(default)]
    pub ssh_warn_on_close: bool,
    #[serde(default)]
    pub ssh_profile_frecency: HashMap<uuid::Uuid, ProfileUsage>,

    #[serde(default)]
    pub command_frecency: HashMap<String, ProfileUsage>,

    #[serde(default)]
    pub agent_commands: HashMap<String, String>,
    /// Per-agent launch command overrides used by the sidebar directory `+`
    /// menu, keyed by `CLIAgent::slug()` (for example `{"codex": "codex --yolo"}`).
    /// Omitted or blank entries fall back to the agent's bare default command.
    #[serde(
        default,
        deserialize_with = "de_lenient",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub agent_launch_commands: BTreeMap<String, String>,
    /// Ordered sidebar directory `+` launcher entries once the user edits the
    /// list. `None` keeps automatic PATH discovery merged with legacy
    /// `agent_launch_commands`; `Some(vec![])` intentionally disables all extra
    /// launchers so clicking `+` opens a plain terminal directly.
    #[serde(
        default,
        deserialize_with = "de_lenient",
        skip_serializing_if = "Option::is_none"
    )]
    pub launchers: Option<Vec<LauncherEntry>>,
    #[serde(default = "default_true")]
    pub restore_agent_sessions: bool,
    /// Give each pane its own shell history instead of one file every pane
    /// appends to and reads back.
    ///
    /// Seeded from the shell's real history file, so a new pane is not blank,
    /// and merged back into it when the pane closes, so nothing typed is lost.
    /// Off by default because shared history is what a terminal has always
    /// done, and someone who has not asked for the change would experience it
    /// as their history mysteriously forgetting the other window.
    #[serde(default)]
    pub per_pane_history: bool,

    /// This instance is the stand-in for a file that could not be read or
    /// parsed: `load` kept a copy aside and handed back defaults. Never
    /// serialized — it describes how the file *load* went, not a setting —
    /// and it makes [`Config::save`] refuse to run, because writing these
    /// defaults back over the user's hand-edited file is how one typo becomes
    /// permanent data loss (#537). Cleared only by a load that parses.
    #[serde(skip)]
    pub quarantined: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct ProfileUsage {
    pub count: u32,
    pub last_used: u64,
}

impl ProfileUsage {
    pub fn score(&self, now: u64) -> f64 {
        if self.count == 0 {
            return 0.0;
        }
        let age_days = now.saturating_sub(self.last_used) as f64 / 86_400.0;
        self.count as f64 / (1.0 + age_days / 7.0)
    }
}

pub fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct WorkingDirectory {
    #[serde(deserialize_with = "de_lenient")]
    pub strategy: WdStrategy,
    pub path: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum WdStrategy {
    #[default]
    Inherit,
    Home,
    Custom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum StartupMode {
    #[default]
    Normal,
    Maximized,
    Fullscreen,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum CursorStyle {
    #[default]
    Block,
    Bar,
    Underline,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum NewTabPosition {
    #[default]
    AfterCurrent,
    End,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum TabBarPosition {
    Top,
    #[default]
    Left,
}

/// Native window backdrop material for the Windows GUI. Other platforms retain
/// the value for config synchronization but do not use it for rendering.
/// `Auto` keeps the legacy behavior where theme blur decides between blurred
/// and plain translucent, `Blur` explicitly requests classic WCA acrylic, the
/// material variants fall back to acrylic or plain translucency on older builds
/// inside `src/ui/theme.rs`, and `Off` never requests a material.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum WindowBackdrop {
    #[default]
    Auto,
    Blur,
    Mica,
    MicaAlt,
    Acrylic,
    Off,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum SidebarGrouping {
    #[default]
    Repo,
    /// By repository where there is one; a tab whose cwd is known not to be
    /// in a repo groups under that cwd instead of falling to Scratch.
    RepoOrDirectory,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum SidebarProjectIcons {
    #[default]
    #[serde(alias = "hidden")]
    Auto,
    Folder,
}

/// Read the two keys separately so that a file containing both is still valid.
/// The native screenshot fixtures accept the same options as config.json.
pub mod sidebar_project_icons {
    use super::{Deserialize, SidebarProjectIcons, de_lenient};

    pub fn deserialize<'de, D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> Result<SidebarProjectIcons, D::Error> {
        #[derive(Deserialize)]
        struct Settings {
            #[serde(default, deserialize_with = "de_lenient")]
            sidebar_project_icons: Option<SidebarProjectIcons>,
            #[serde(default, deserialize_with = "de_lenient")]
            sidebar_group_folders: Option<bool>,
        }

        let settings = Settings::deserialize(deserializer)?;
        Ok(settings
            .sidebar_project_icons
            .unwrap_or(match settings.sidebar_group_folders {
                Some(true) => SidebarProjectIcons::Folder,
                Some(false) | None => SidebarProjectIcons::Auto,
            }))
    }

    pub fn serialize<S: serde::Serializer>(
        icons: &SidebarProjectIcons,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.collect_map([("sidebar_project_icons", icons)])
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum NotifyMode {
    Never,
    #[default]
    Unfocused,
    Always,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum AttentionBadgeSize {
    Small,
    #[default]
    Medium,
    Large,
}

/// The modifier that makes the mouse wheel resize the font.
///
/// `Platform` keeps the historical binding — ⌘ on macOS, Ctrl elsewhere — and
/// is stored rather than the resolved key so one config file can be shared
/// between machines that disagree about which key that is.
///
/// Shift is deliberately not offered: shift+wheel is the escape hatch that
/// scrolls the scrollback out from under a mouse-reporting program.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum MouseZoomModifier {
    #[default]
    Platform,
    Ctrl,
    Alt,
    /// The wheel never zooms; every scroll goes to the buffer.
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum BellMode {
    #[default]
    None,
    Visual,
    Audible,
    Both,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct ShellConfig {
    pub program: String,
    #[serde(default)]
    pub args: Vec<String>,
}

/// A launcher the user put in the new-tab menu themselves.
///
/// `shell` names the one command that stands in for the platform default;
/// these are the rest — a distro, a container, a REPL, the same shell against a
/// different profile. They are launched exactly as written, which is why `args`
/// crosses as user-authored: hitty has no defaults to contribute to a command it
/// did not choose.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct CustomShell {
    pub label: String,
    pub program: String,
    pub args: Vec<String>,
}

/// An entry in the sidebar directory `+` launch menu, persisted once the user
/// adds, edits, duplicates, removes, or reorders launchers.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct LauncherEntry {
    pub id: String,
    pub name: String,
    pub command: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
}

impl LauncherEntry {
    /// Label rendered in the `+` menu: the configured display name, or the
    /// trimmed command when the name is left blank.
    pub fn display_name(&self) -> &str {
        let name = self.name.trim();
        if name.is_empty() {
            self.command.trim()
        } else {
            name
        }
    }
}

fn sanitize_launchers(entries: Vec<LauncherEntry>) -> Vec<LauncherEntry> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::with_capacity(entries.len());
    for entry in entries {
        let command = entry.command.trim().to_string();
        if command.is_empty() {
            continue;
        }
        let name = entry.name.trim().to_string();
        let agent = entry
            .agent
            .map(|a| a.trim().to_ascii_lowercase())
            .filter(|a| !a.is_empty());
        let raw_id = entry.id.trim();
        let id = if !raw_id.is_empty() {
            unique_from_seed(&mut seen, raw_id)
        } else {
            let source = if name.is_empty() { &command } else { &name };
            unique_from_seed(&mut seen, &slugify_launcher_seed(source))
        };
        out.push(LauncherEntry {
            id,
            name,
            command,
            agent,
        });
    }
    out
}

/// Returns a deterministic unique launcher ID derived from `seed`, appending
/// `-2`, `-3`, ... when `taken` already contains that ID.
pub fn unique_launcher_id<'a>(taken: impl Iterator<Item = &'a str>, seed: &str) -> String {
    let mut seen: std::collections::HashSet<String> = taken.map(ToOwned::to_owned).collect();
    unique_from_seed(&mut seen, &slugify_launcher_seed(seed))
}

fn unique_from_seed(seen: &mut std::collections::HashSet<String>, seed: &str) -> String {
    let mut id = seed.to_string();
    let mut suffix = 2usize;
    while !seen.insert(id.clone()) {
        id = format!("{seed}-{suffix}");
        suffix += 1;
    }
    id
}

fn slugify_launcher_seed(source: &str) -> String {
    let mut slug = String::new();
    let mut prev_dash = true;
    for ch in source.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash {
            slug.push('-');
            prev_dash = true;
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }
    if slug.is_empty() {
        "launcher".to_string()
    } else {
        slug
    }
}

pub fn default_font_fallbacks() -> Vec<String> {
    let names: &[&str] = if cfg!(target_os = "macos") {
        &[
            "Menlo",
            "Hasklug Nerd Font Mono",
            "Maple Mono NF CN",
            "PingFang SC",
            "Apple Color Emoji",
        ]
    } else if cfg!(target_os = "windows") {
        &[
            "Maple Mono NF CN",
            "Cascadia Mono",
            "Microsoft YaHei",
            "Segoe UI Emoji",
        ]
    } else {
        &[
            "Maple Mono NF CN",
            "DejaVu Sans Mono",
            "Noto Sans CJK SC",
            "Noto Color Emoji",
        ]
    };
    names.iter().map(|n| n.to_string()).collect()
}

pub fn platform_last_resort_fallbacks() -> &'static [&'static str] {
    if cfg!(target_os = "macos") {
        &["PingFang SC", "Apple Color Emoji"]
    } else if cfg!(target_os = "windows") {
        &["Microsoft YaHei", "Segoe UI Emoji"]
    } else {
        &["Noto Sans CJK SC", "Noto Color Emoji"]
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            font_family: "Hack".to_string(),
            font_fallbacks: default_font_fallbacks(),
            font_family_bold: None,
            font_family_italic: None,
            font_features: None,
            font_size: 15.0,
            line_height: 1.4,
            ui_font_size: default_ui_font_size(),
            theme: "light".to_string(),
            theme_preset: "light".to_string(),
            markdown_theme: "github".to_string(),
            editor_font_family: default_editor_font_family(),
            editor_font_size: default_editor_font_size(),
            editor_line_height: default_editor_line_height(),
            show_binary_file_notice: true,
            confirm_file_delete: true,
            theme_follow_system: false,
            theme_preset_light: "light".to_string(),
            theme_preset_dark: "dark".to_string(),
            theme_legible_palette: true,
            window_opacity: None,
            window_blur: None,
            window_backdrop: WindowBackdrop::default(),
            dim_inactive_panes: true,
            keybindings: HashMap::new(),
            keybinding_preset: default_preset(),
            prefix: default_prefix(),
            shell: None,
            pane_engine: None,
            custom_shells: Vec::new(),
            link_url: true,
            link_file_open: Some(LinkFileOpen::Internal),
            link_file_command: None,
            ssh_loopback_forward: false,
            cursor_blink: true,
            scrollback_limit: 10_000,
            new_tab_position: NewTabPosition::AfterCurrent,
            tab_bar_position: TabBarPosition::Left,
            sidebar_width: default_sidebar_width(),
            sidebar_collapsed: false,
            right_panel_visible: false,
            right_panel_width: default_right_panel_width(),
            right_panel_tab: RightPanelTab::Info,
            open_in_editor: None,
            info_conversation_collapsed: false,
            diff_view: DiffViewMode::Split,
            document_layout: DocumentLayout::default(),
            document_ratio: default_document_ratio(),
            scm_graph_expanded: false,
            scm_remote_avatars: true,
            sidebar_grouping: SidebarGrouping::Repo,
            sidebar_group_arrows: true,
            sidebar_project_icons: SidebarProjectIcons::Auto,
            sidebar_group_font_offset: 0,
            sidebar_session_font_offset: 0,
            sidebar_diff_preview: true,
            sidebar_agent_status_text: true,
            sidebar_agent_names: false,
            sidebar_agent_custom_icons: BTreeSet::new(),
            show_agent_pane_titles: true,
            show_agent_pane_task_titles: false,
            sidebar_group_names: BTreeMap::new(),
            sidebar_collapsed_groups: BTreeSet::new(),
            sidebar_pinned_groups: Vec::new(),
            notify_on_command_finish: NotifyMode::Unfocused,
            agent_notification_sound: NotifyMode::Unfocused,
            attention_badge_size: AttentionBadgeSize::Medium,
            check_for_updates: true,
            auto_download_updates: true,
            install_cli_on_path: true,
            gui_language: default_gui_language(),
            notify_threshold_secs: default_notify_threshold_secs(),
            restore_session: true,
            show_tray_icon: true,
            bell: BellMode::None,
            prompt_editor: true,
            tab_completion: true,
            history_search: true,
            cursor_style: CursorStyle::Block,
            macos_option_as_alt: false,
            mouse_hide_while_typing: true,
            focus_follows_mouse: false,
            mouse_scroll_multiplier: 1.0,
            smooth_scroll: true,
            mouse_reporting: true,
            mouse_zoom_modifier: MouseZoomModifier::default(),
            clipboard_trim_trailing_spaces: false,
            copy_on_select: false,
            http_proxy: None,
            smart_select: true,
            word_separators: default_word_separators(),
            startup_mode: StartupMode::Normal,
            remember_window_size: true,
            working_directory: WorkingDirectory::default(),
            env: HashMap::new(),
            ssh_profiles: Vec::new(),
            verify_host_keys: true,
            ssh_warn_on_close: false,
            ssh_profile_frecency: HashMap::new(),
            command_frecency: HashMap::new(),
            agent_commands: HashMap::new(),
            agent_launch_commands: BTreeMap::new(),
            launchers: None,
            restore_agent_sessions: true,
            per_pane_history: false,
            quarantined: false,
        }
    }
}

/// How the file behind a [`Config::load_with_outcome`] went — the answer a
/// hot-reload watcher needs before it swaps a running app onto the result,
/// because "no file yet" and "a broken file" must not do the same thing
/// (#537).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadOutcome {
    /// The file parsed (after the usual field-level leniency).
    Parsed,
    /// There is no file (or no config dir yet): the defaults simply are the
    /// config, and saving them is fine.
    Absent,
    /// The file existed but did not parse. A copy was kept beside it, and the
    /// returned config is the defaults with writes suppressed — saving over
    /// the broken file would make one typo permanent.
    Quarantined,
    /// The file is there but could not be read at all. Writes are suppressed
    /// the same way, but nothing was parked beside it: there was nothing
    /// readable to copy. Distinct from [`LoadOutcome::Quarantined`] because
    /// telling the user to look in `config.json.corrupt` for contents that
    /// were never written there sends them after a file that is not there.
    Unreadable,
}

impl LoadOutcome {
    /// Whether the file is standing between the user and their settings: the
    /// values handed back are defaults with writes suppressed, not anything
    /// the user wrote.
    pub fn failed(self) -> bool {
        matches!(self, Self::Quarantined | Self::Unreadable)
    }
}

impl Config {
    pub fn load() -> Self {
        Self::load_with_outcome().0
    }

    /// [`Config::load`] with the verdict the file earned. Most callers want
    /// the values either way and use `load`; the watcher that swaps a running
    /// app onto the result needs the outcome to keep a broken file from
    /// evicting the settings the app is running on.
    pub fn load_with_outcome() -> (Self, LoadOutcome) {
        let Some(path) = Self::path() else {
            return (Config::default(), LoadOutcome::Absent);
        };
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return (Config::default(), LoadOutcome::Absent);
            }
            Err(e) => {
                // Unreadable is not unparseable, but the rule is the same:
                // what cannot be read must not be overwritten. There may be
                // nothing readable to keep a copy of, so nothing is parked —
                // the file itself is still where the user left it.
                log::warn!(
                    "failed to read config at {}: {e}; using defaults, writes suppressed",
                    path.display()
                );
                let mut cfg = Config::default();
                cfg.quarantined = true;
                return (cfg, LoadOutcome::Unreadable);
            }
        };
        match serde_json::from_str::<Config>(strip_bom(&text)) {
            Ok(mut cfg) => {
                cfg.sanitize();
                (cfg, LoadOutcome::Parsed)
            }
            Err(e) => {
                // The next `save` overwrites this file wholesale, so handing
                // back defaults with no trace quietly discards whatever the
                // file held the moment anything — a dragged sidebar divider —
                // writes. Park a copy first, the way `WindowViews::load`
                // does, and mark the stand-in so `save` refuses to run for it.
                log::warn!(
                    "failed to parse config at {}: {e}; keeping it aside and using defaults",
                    path.display()
                );
                quarantine(&path);
                let mut cfg = Config::default();
                cfg.quarantined = true;
                (cfg, LoadOutcome::Quarantined)
            }
        }
    }

    /// What a clicked file link should open in, with the pre-setting default
    /// filled in for a `Config` that never went through [`Self::sanitize`].
    pub fn file_open_mode(&self) -> LinkFileOpen {
        self.link_file_open.unwrap_or_default()
    }

    fn sanitize(&mut self) {
        self.sidebar_group_font_offset = sidebar_font_offset(self.sidebar_group_font_offset);
        self.sidebar_session_font_offset = sidebar_font_offset(self.sidebar_session_font_offset);
        if !self.font_size.is_finite() || self.font_size <= 0.0 {
            self.font_size = Config::default().font_size;
        }
        self.font_size = self.font_size.clamp(FONT_SIZE_MIN, FONT_SIZE_MAX);
        if !self.line_height.is_finite() || self.line_height <= 0.0 {
            self.line_height = Config::default().line_height;
        }
        self.line_height = self.line_height.clamp(LINE_HEIGHT_MIN, LINE_HEIGHT_MAX);
        if !self.ui_font_size.is_finite() || self.ui_font_size <= 0.0 {
            self.ui_font_size = default_ui_font_size();
        }
        // The whole chrome is a multiple of this, so a wild value does not
        // shrink one label — it makes the window unusable. Keep the range to
        // sizes the layout still holds together at.
        self.ui_font_size = self.ui_font_size.clamp(UI_FONT_SIZE_MIN, UI_FONT_SIZE_MAX);
        if !self.editor_font_size.is_finite() || self.editor_font_size <= 0.0 {
            self.editor_font_size = EDITOR_FONT_SIZE_DEFAULT;
        }
        self.editor_font_size = self
            .editor_font_size
            .clamp(EDITOR_FONT_SIZE_MIN, EDITOR_FONT_SIZE_MAX);
        if !self.editor_line_height.is_finite() || self.editor_line_height <= 0.0 {
            self.editor_line_height = EDITOR_LINE_HEIGHT_DEFAULT;
        }
        self.editor_line_height = self
            .editor_line_height
            .clamp(EDITOR_LINE_HEIGHT_MIN, EDITOR_LINE_HEIGHT_MAX);
        self.scrollback_limit = self.scrollback_limit.clamp(100, MAX_SCROLLBACK);
        if !self.mouse_scroll_multiplier.is_finite() || self.mouse_scroll_multiplier <= 0.0 {
            self.mouse_scroll_multiplier = Config::default().mouse_scroll_multiplier;
        }
        self.mouse_scroll_multiplier = self.mouse_scroll_multiplier.clamp(0.1, 10.0);
        self.notify_threshold_secs = self.notify_threshold_secs.clamp(1, 3600);
        self.window_opacity = self
            .window_opacity
            .filter(|o| o.is_finite())
            .map(|o| o.clamp(0.2, 1.0));
        if !self.sidebar_width.is_finite() || self.sidebar_width <= 0.0 {
            self.sidebar_width = default_sidebar_width();
        }
        self.sidebar_width = self.sidebar_width.clamp(100.0, 2000.0);
        if !self.right_panel_width.is_finite() || self.right_panel_width <= 0.0 {
            self.right_panel_width = default_right_panel_width();
        }
        self.right_panel_width = self.right_panel_width.clamp(100.0, 2000.0);
        if !self.document_ratio.is_finite() || self.document_ratio <= 0.0 {
            self.document_ratio = default_document_ratio();
        }
        self.document_ratio = self
            .document_ratio
            .clamp(DOCUMENT_RATIO_MIN, DOCUMENT_RATIO_MAX);
        if let Some(command) = &self.link_file_command
            && command.trim().is_empty()
        {
            self.link_file_command = None;
        }
        // Absent means a config written before file links could open in the
        // built-in editor. Anyone who had already pointed `link_file_command`
        // at their own editor asked for that and keeps it; everyone else, who
        // was silently getting the OS file association, gets the editor. A
        // fresh `link_file_open` in a `Default` config would have taken the
        // first group's editor away on upgrade.
        self.link_file_open
            .get_or_insert(match self.link_file_command {
                Some(_) => LinkFileOpen::Command,
                None => LinkFileOpen::Internal,
            });
        // Normalise here so every reader can take the field as-is instead of
        // repeating a trim-and-drop-if-blank dance.
        self.http_proxy = self
            .http_proxy
            .take()
            .map(|proxy| proxy.trim().to_string())
            .filter(|proxy| !proxy.is_empty());
        if !SUPPORTED_GUI_LANGUAGES.contains(&self.gui_language.as_str()) {
            self.gui_language = default_gui_language();
        }
        self.agent_launch_commands = std::mem::take(&mut self.agent_launch_commands)
            .into_iter()
            .filter_map(|(slug, command)| {
                let slug = slug.trim().to_ascii_lowercase();
                let command = command.trim().to_string();
                (!slug.is_empty() && !command.is_empty()).then_some((slug, command))
            })
            .collect();
        self.launchers = self.launchers.take().map(sanitize_launchers);
    }

    pub fn save(&self) {
        if self.quarantined {
            // The file this instance stands in for could not be read, so what
            // the user wrote is still on disk — writing these defaults over it
            // is the wholesale loss #537 is about. The fix is to repair the
            // file; the next load that parses produces a writable config.
            log::warn!("not saving over a config file that failed to load; fix or remove it first");
            return;
        }
        let Some(path) = Self::path() else {
            return;
        };
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        match serde_json::to_string_pretty(self) {
            Ok(text) => {
                if let Err(e) = write_atomic(&path, text.as_bytes()) {
                    log::warn!("failed to write config at {}: {e}", path.display());
                }
            }
            Err(e) => log::warn!("failed to serialize config: {e}"),
        }
    }

    fn path() -> Option<PathBuf> {
        config_path("config.json")
    }
}

static CONFIG_DIR_OVERRIDE: OnceLock<PathBuf> = OnceLock::new();

pub fn set_config_dir(dir: PathBuf) {
    let _ = CONFIG_DIR_OVERRIDE.set(dir);
}

fn config_dir() -> Option<PathBuf> {
    if let Some(dir) = CONFIG_DIR_OVERRIDE.get() {
        return Some(dir.clone());
    }
    machine_config_dir()
}

/// The config directory this machine resolves to when no single invocation
/// redirects it — `$HITTY_CONFIG_DIR` where the box names one, the default under
/// `$HOME` otherwise.
///
/// [`config_dir`] with the `--config-dir` override left off, which is the
/// question "is this the machine's hitty or a second one somebody pointed
/// elsewhere" (see `machine::adopt_legacy_data_dir`). It cannot be answered by
/// whether the override is set: `daemon::spawn` passes `--config-dir` to every
/// daemon it starts, the ordinary install's included.
pub fn machine_config_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("HITTY_CONFIG_DIR").filter(|d| !d.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    default_config_dir()
}

#[cfg(not(windows))]
pub fn default_config_dir() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").filter(|h| !h.is_empty())?;
    Some(PathBuf::from(home).join(".config/hitty"))
}

#[cfg(windows)]
pub fn default_config_dir() -> Option<PathBuf> {
    if let Some(appdata) = std::env::var_os("APPDATA").filter(|d| !d.is_empty()) {
        return Some(PathBuf::from(appdata).join("hitty"));
    }
    let profile = std::env::var_os("USERPROFILE").filter(|d| !d.is_empty())?;
    Some(PathBuf::from(profile).join(".config").join("hitty"))
}

pub fn config_path(file: &str) -> Option<PathBuf> {
    Some(config_dir()?.join(file))
}

pub fn strip_bom(text: &str) -> &str {
    text.strip_prefix('\u{FEFF}').unwrap_or(text)
}

/// Sets a corrupt state file aside (copied, the original left in place) so the
/// caller can fall back to defaults without silently destroying what was there.
pub(crate) fn quarantine(path: &std::path::Path) {
    // A broken file is read again and again — `Config::load` alone runs on
    // every pane spawn and every palette command — so this is reached over
    // and over for the same contents. A sibling already holding those bytes
    // *is* the copy this call would make; without the check, opening a
    // couple of tabs on a broken config.json fills the config directory with
    // eight identical `.corrupt` files and then overwrites the first one.
    if let Ok(bytes) = std::fs::read(path)
        && already_kept(path, &bytes)
    {
        return;
    }
    let aside = quarantine_path(path);
    match std::fs::copy(path, &aside) {
        Ok(_) => log::warn!("the previous contents were kept at {}", aside.display()),
        Err(e) => log::warn!("could not keep a copy at {}: {e}", aside.display()),
    }
}

/// Whether an earlier quarantine of `path` already holds exactly `bytes`.
fn already_kept(path: &std::path::Path, bytes: &[u8]) -> bool {
    quarantine_candidates(path).any(|kept| std::fs::read(&kept).is_ok_and(|held| held == bytes))
}

/// Like [`quarantine`], but moves the file out of the way — for files that
/// cannot even be read, where copying would fail too.
pub(crate) fn quarantine_by_rename(path: &std::path::Path) {
    let aside = quarantine_path(path);
    match std::fs::rename(path, &aside) {
        Ok(()) => log::warn!("the previous contents were moved to {}", aside.display()),
        Err(e) => log::warn!("could not move the file to {}: {e}", aside.display()),
    }
}

/// Every name a quarantined copy of `path` may go under, oldest first.
fn quarantine_candidates(path: &std::path::Path) -> impl Iterator<Item = PathBuf> + use<'_> {
    const MAX_QUARANTINED: u32 = 8;

    std::iter::once(path.with_extension("json.corrupt"))
        .chain((1..MAX_QUARANTINED).map(|n| path.with_extension(format!("json.corrupt.{n}"))))
}

fn quarantine_path(path: &std::path::Path) -> PathBuf {
    let mut candidates = quarantine_candidates(path);
    let base = candidates.next().expect("the base name is always offered");
    if !base.exists() {
        return base;
    }
    candidates
        .find(|candidate| !candidate.exists())
        .unwrap_or(base)
}

pub fn write_atomic(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    write_atomic_mode(path, bytes, false)
}

pub fn write_atomic_private(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    write_atomic_mode(path, bytes, true)
}

fn write_atomic_mode(path: &std::path::Path, bytes: &[u8], private: bool) -> std::io::Result<()> {
    use std::io::Write as _;
    let dir = path.parent().unwrap_or_else(|| std::path::Path::new("."));
    let tmp = dir.join(format!(
        ".{}.tmp.{}",
        path.file_name().and_then(|n| n.to_str()).unwrap_or("out"),
        std::process::id()
    ));
    {
        let mut open = std::fs::OpenOptions::new();
        open.write(true).create(true).truncate(true);
        #[cfg(unix)]
        if private {
            use std::os::unix::fs::OpenOptionsExt as _;
            open.mode(0o600);
        }
        #[cfg(not(unix))]
        let _ = private;
        let mut f = open.open(&tmp)?;
        f.write_all(bytes)?;
        f.flush()?;
        let _ = f.sync_all();
    }
    match std::fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            Err(e)
        }
    }
}

pub fn config_dir_path() -> Option<PathBuf> {
    config_dir()
}

pub fn shell_command() -> Option<(String, Vec<String>)> {
    Config::load().shell.map(|s| (s.program, s.args))
}

pub fn working_directory_base() -> Option<PathBuf> {
    Config::load().working_directory_base()
}

impl Config {
    pub(crate) fn working_directory_base(&self) -> Option<PathBuf> {
        let wd = &self.working_directory;
        let home = || std::env::var_os("HOME").map(PathBuf::from);
        match wd.strategy {
            WdStrategy::Inherit => None,
            WdStrategy::Home => home(),
            WdStrategy::Custom => {
                let p = wd.path.trim();
                if p.is_empty() {
                    home()
                } else {
                    Some(PathBuf::from(p))
                }
            }
        }
    }
}

pub fn extra_env() -> HashMap<String, String> {
    Config::load().env
}

pub fn agent_commands_cached() -> &'static HashMap<String, String> {
    static CACHE: std::sync::OnceLock<HashMap<String, String>> = std::sync::OnceLock::new();
    CACHE.get_or_init(|| {
        Config::load()
            .agent_commands
            .into_iter()
            .map(|(k, v)| (k.to_ascii_lowercase(), v))
            .collect()
    })
}

fn default_editor_font_family() -> String {
    "default".into()
}

fn default_editor_font_size() -> f32 {
    EDITOR_FONT_SIZE_DEFAULT
}

fn default_editor_line_height() -> f32 {
    EDITOR_LINE_HEIGHT_DEFAULT
}

fn de_editor_font_family<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<String, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(value
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(default_editor_font_family))
}

fn de_editor_font_size<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<f32, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(value
        .as_f64()
        .map(|v| v as f32)
        .unwrap_or(EDITOR_FONT_SIZE_DEFAULT))
}

fn de_editor_line_height<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<f32, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(value
        .as_f64()
        .map(|v| v as f32)
        .unwrap_or(EDITOR_LINE_HEIGHT_DEFAULT))
}

fn default_preset() -> String {
    "default".to_string()
}

fn default_true() -> bool {
    true
}

fn default_gui_language() -> String {
    "en".to_string()
}

fn default_word_separators() -> String {
    ",│`|:\"' ()[]{}<>\t".to_string()
}

fn default_notify_threshold_secs() -> u64 {
    10
}

fn default_prefix() -> String {
    "ctrl-b".to_string()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RightPanelTab {
    #[default]
    Info,
    /// The source control panel. Renamed from `Changes` in place rather than
    /// added alongside it: `rename` works in both directions, so a config
    /// written by this version still says `"changes"` and an older build reads
    /// it back unchanged.
    #[serde(rename = "changes", alias = "scm", alias = "git")]
    Scm,
    Files,
    Outline,
}

/// What opens when a file link in the grid is clicked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkFileOpen {
    /// hitty's own editor. The default, and the only one of the three that can
    /// honour a `:line:column` suffix or open a file on a remote host.
    #[default]
    Internal,
    /// Whatever the OS has the file associated with.
    System,
    /// [`Config::link_file_command`], for people who want their own editor.
    Command,
}

/// How the diff overlay lays a file out. Side-by-side is the default because
/// that is what everyone already sees.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffViewMode {
    #[default]
    Split,
    Unified,
}

fn default_right_panel_width() -> f32 {
    260.
}

/// Where the code / diff surface is drawn.
///
/// It used to be one thing — a full-workspace overlay — so there was nothing to
/// name. Docking it beside the terminal is the default now: opening a file to
/// read it while an agent talks underneath was the reason the built-in editor
/// exists, and an overlay covers the agent. `Fill` is that overlay, kept for
/// anyone who wants the whole window for the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DocumentLayout {
    #[default]
    Dock,
    Fill,
}

fn default_document_ratio() -> f32 {
    0.5
}

/// The band `document_ratio` is held to — in the file *and* at the divider.
///
/// One shared pair rather than two, for the reason `FONT_SIZE_MIN` and its
/// stepper are one pair (#550): a GUI that clamps somewhere the file does not
/// writes a value `sanitize` then moves, and the user finds the thing they
/// dropped somewhere else on the next launch. The divider clamps in *pixels*
/// against the terminal's floor as well, which is the tighter limit on a narrow
/// window; on a wide one this band is, and both ends of it have to be reachable
/// and keepable.
pub const DOCUMENT_RATIO_MIN: f32 = 0.2;
pub const DOCUMENT_RATIO_MAX: f32 = 0.8;

/// The named shares of the terminal column a document column can be snapped to,
/// in the order the segmented control and the divider's double-click cycle use.
pub const DOCUMENT_RATIO_THIRD: f32 = 1. / 3.;
pub const DOCUMENT_RATIO_HALF: f32 = 0.5;
pub const DOCUMENT_RATIO_TWO_THIRDS: f32 = 2. / 3.;
pub const DOCUMENT_RATIO_STOPS: [f32; 3] = [
    DOCUMENT_RATIO_THIRD,
    DOCUMENT_RATIO_HALF,
    DOCUMENT_RATIO_TWO_THIRDS,
];

/// The rem the chrome has always been laid out against — gpui's own default,
/// which is what `text_sm()` and `text_xs()` resolve 14px and 12px from. Left
/// alone, the interface looks exactly as it did before the size was settable.
pub const UI_FONT_SIZE_DEFAULT: f32 = 16.0;
pub const UI_FONT_SIZE_MIN: f32 = 12.0;
pub const UI_FONT_SIZE_MAX: f32 = 24.0;

pub const EDITOR_FONT_SIZE_DEFAULT: f32 = 13.0;
pub const EDITOR_FONT_SIZE_MIN: f32 = 8.0;
pub const EDITOR_FONT_SIZE_MAX: f32 = 72.0;
pub const EDITOR_LINE_HEIGHT_DEFAULT: f32 = 1.5;
pub const EDITOR_LINE_HEIGHT_MIN: f32 = 1.0;
pub const EDITOR_LINE_HEIGHT_MAX: f32 = 3.0;

/// The terminal's font-size and line-height bounds, shared by `sanitize` and
/// the GUI's steppers. The GUI used to keep its own, narrower pair (6–48,
/// 1.0–2.0), so a value inside the config range but outside the GUI's got
/// pushed the *wrong way* by a single step — `font_size: 50` shrank to 48 on
/// "+" — and written back to the file, permanently (#550). One range, defined
/// where the value is validated, is the `ui_font_size` precedent.
pub const FONT_SIZE_MIN: f32 = 4.0;
pub const FONT_SIZE_MAX: f32 = 256.0;
pub const LINE_HEIGHT_MIN: f32 = 0.5;
pub const LINE_HEIGHT_MAX: f32 = 4.0;

pub fn sidebar_font_offset(offset: i32) -> i32 {
    offset.clamp(-2, 6)
}

fn default_ui_font_size() -> f32 {
    UI_FONT_SIZE_DEFAULT
}

fn default_sidebar_width() -> f32 {
    220.0
}

pub const MAX_SCROLLBACK: usize = 100_000;

pub(crate) fn de_lenient<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::de::DeserializeOwned + Default,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(T::deserialize(&value).unwrap_or_else(|e| {
        log::warn!("ignoring invalid config value {value}: {e}; using default");
        T::default()
    }))
}

#[cfg(test)]
mod tests {
    #[test]
    fn binary_preview_notice_defaults_on_and_preserves_opt_out() {
        let mut config: super::Config = serde_json::from_str("{}").unwrap();
        assert!(config.show_binary_file_notice);
        config.show_binary_file_notice = false;
        let saved = serde_json::to_string(&config).unwrap();
        let restored: super::Config = serde_json::from_str(&saved).unwrap();
        assert!(!restored.show_binary_file_notice);
    }

    #[test]
    fn agent_sound_upgrades_preserve_desktop_preferences() {
        for desktop in ["never", "unfocused", "always"] {
            let cfg: Config =
                serde_json::from_str(&format!(r#"{{"notify_on_command_finish":"{desktop}"}}"#))
                    .unwrap();
            let saved = serde_json::to_value(&cfg).unwrap();
            assert_eq!(saved["notify_on_command_finish"], desktop);
            assert_eq!(saved["agent_notification_sound"], "unfocused");
        }
    }

    #[test]
    fn legacy_update_channel_is_ignored_and_not_saved() {
        for channel in ["stable", "nightly"] {
            let config: super::Config = serde_json::from_value(serde_json::json!({
                "update_channel": channel,
                "font_size": 17.0,
                "check_for_updates": false,
                "sidebar_group_names": {"C:/work": "My work"}
            }))
            .unwrap();
            let saved = serde_json::to_value(&config).unwrap();
            assert!(saved.get("update_channel").is_none());
            assert_eq!(saved["font_size"], 17.0);
            assert_eq!(saved["check_for_updates"], false);
            assert_eq!(saved["sidebar_group_names"]["C:/work"], "My work");
            let restored: super::Config = serde_json::from_value(saved).unwrap();
            assert_eq!(restored.font_size, config.font_size);
        }
    }

    use super::*;

    #[test]
    fn profile_usage_score_ranks_frequency_and_recency() {
        let now = 100_000_000u64;
        let day = 86_400u64;
        assert_eq!(ProfileUsage::default().score(now), 0.0);
        let a = ProfileUsage {
            count: 10,
            last_used: now,
        };
        let b = ProfileUsage {
            count: 2,
            last_used: now,
        };
        assert!(a.score(now) > b.score(now));
        let recent = ProfileUsage {
            count: 3,
            last_used: now,
        };
        let stale = ProfileUsage {
            count: 3,
            last_used: now - 30 * day,
        };
        assert!(recent.score(now) > stale.score(now));
    }

    #[test]
    fn ssh_warn_on_close_and_frecency_round_trip() {
        let mut cfg = Config::default();
        assert!(!cfg.ssh_warn_on_close);
        cfg.ssh_warn_on_close = true;
        let id = uuid::Uuid::new_v4();
        cfg.ssh_profile_frecency.insert(
            id,
            ProfileUsage {
                count: 4,
                last_used: 42,
            },
        );
        let json = serde_json::to_string(&cfg).unwrap();
        let back: Config = serde_json::from_str(&json).unwrap();
        assert!(back.ssh_warn_on_close);
        assert_eq!(back.ssh_profile_frecency.get(&id).unwrap().count, 4);
    }

    /// The upgrade path, which is the whole reason `link_file_open` is an
    /// `Option`: whichever way a config written before this key existed is
    /// read, it has to keep doing what it did yesterday.
    #[test]
    fn link_file_open_takes_its_default_from_the_config_it_upgrades() {
        let mut had_a_command: Config =
            serde_json::from_str(r#"{"link_file_command":"code --goto {path}"}"#).unwrap();
        had_a_command.sanitize();
        assert_eq!(
            had_a_command.file_open_mode(),
            LinkFileOpen::Command,
            "someone who pointed this at their own editor asked for it and keeps it"
        );
        assert_eq!(
            had_a_command.link_file_command.as_deref(),
            Some("code --goto {path}")
        );

        let mut had_none: Config = serde_json::from_str(r#"{"font_size": 15.0}"#).unwrap();
        had_none.sanitize();
        assert_eq!(
            had_none.file_open_mode(),
            LinkFileOpen::Internal,
            "everyone else was silently getting the OS file association"
        );

        // A command that only ever held whitespace is no command at all —
        // `sanitize` drops it, and the mode must not be decided on the corpse.
        let mut blank: Config = serde_json::from_str(r#"{"link_file_command":"   "}"#).unwrap();
        blank.sanitize();
        assert_eq!(blank.link_file_command, None);
        assert_eq!(blank.file_open_mode(), LinkFileOpen::Internal);

        let mut chosen: Config =
            serde_json::from_str(r#"{"link_file_open":"system","link_file_command":"code"}"#)
                .unwrap();
        chosen.sanitize();
        assert_eq!(
            chosen.file_open_mode(),
            LinkFileOpen::System,
            "an explicit choice outranks whatever the command box holds"
        );

        let json = serde_json::to_string(&chosen).unwrap();
        assert!(json.contains("\"link_file_open\":\"system\""), "persisted");
        let back: Config = serde_json::from_str(&json).unwrap();
        assert_eq!(back.file_open_mode(), LinkFileOpen::System);

        // Unknown values fall back rather than refusing the whole file.
        let garbage: Config = serde_json::from_str(r#"{"link_file_open":"emacs"}"#).unwrap();
        assert_eq!(garbage.file_open_mode(), LinkFileOpen::Internal);
    }

    #[test]
    fn sidebar_diff_preview_defaults_on_and_round_trips() {
        assert!(Config::default().sidebar_diff_preview);

        let old: Config = serde_json::from_str(r#"{"font_size": 15.0}"#).unwrap();
        assert!(
            old.sidebar_diff_preview,
            "absent key means today's behaviour"
        );

        let off: Config = serde_json::from_str(r#"{"sidebar_diff_preview": false}"#).unwrap();
        assert!(!off.sidebar_diff_preview);
        let json = serde_json::to_string(&off).unwrap();
        assert!(json.contains("\"sidebar_diff_preview\":false"), "persisted");
        let back: Config = serde_json::from_str(&json).unwrap();
        assert!(!back.sidebar_diff_preview);
    }

    #[test]
    fn show_agent_pane_titles_defaults_on_and_round_trips() {
        assert!(Config::default().show_agent_pane_titles);

        let old: Config = serde_json::from_str(r#"{"font_size": 15.0}"#).unwrap();
        assert!(old.show_agent_pane_titles, "absent key means titles on");

        let off: Config = serde_json::from_str(r#"{"show_agent_pane_titles": false}"#).unwrap();
        assert!(!off.show_agent_pane_titles);
        let json = serde_json::to_string(&off).unwrap();
        assert!(
            json.contains("\"show_agent_pane_titles\":false"),
            "persisted"
        );
    }

    #[test]
    fn show_agent_pane_task_titles_defaults_off_and_round_trips() {
        assert!(!Config::default().show_agent_pane_task_titles);

        let old: Config = serde_json::from_str(r#"{"font_size": 15.0}"#).unwrap();
        assert!(!old.show_agent_pane_task_titles, "absent key means off");

        let on: Config = serde_json::from_str(r#"{"show_agent_pane_task_titles": true}"#).unwrap();
        assert!(on.show_agent_pane_task_titles);
        let json = serde_json::to_string(&on).unwrap();
        assert!(
            json.contains("\"show_agent_pane_task_titles\":true"),
            "persisted"
        );
    }

    #[test]
    fn sidebar_agent_status_text_defaults_on_and_round_trips() {
        assert!(Config::default().sidebar_agent_status_text);

        let old: Config = serde_json::from_str(r#"{"font_size": 15.0}"#).unwrap();
        assert!(
            old.sidebar_agent_status_text,
            "absent key means today's behaviour"
        );

        let off: Config = serde_json::from_str(r#"{"sidebar_agent_status_text": false}"#).unwrap();
        assert!(!off.sidebar_agent_status_text);
        let json = serde_json::to_string(&off).unwrap();
        assert!(
            json.contains("\"sidebar_agent_status_text\":false"),
            "persisted"
        );
        let back: Config = serde_json::from_str(&json).unwrap();
        assert!(!back.sidebar_agent_status_text);
    }

    #[test]
    fn sidebar_agent_names_migrate_and_icons_round_trip_independently() {
        assert!(!Config::default().sidebar_agent_names);
        let old: Config = serde_json::from_str("{}").unwrap();
        assert!(!old.sidebar_agent_names);
        assert!(old.sidebar_agent_custom_icons.is_empty());

        let legacy: Config =
            serde_json::from_str(r#"{"sidebar_agent_standard_icons":["claude"]}"#).unwrap();
        assert!(legacy.sidebar_agent_custom_icons.is_empty());

        let mut config: Config =
            serde_json::from_str(r#"{"sidebar_agent_product_icons":true}"#).unwrap();
        assert!(config.sidebar_agent_names);
        config.sidebar_agent_custom_icons.insert("claude".into());
        config.sidebar_agent_names = false;
        let back: Config = serde_json::from_str(&serde_json::to_string(&config).unwrap()).unwrap();
        assert!(!back.sidebar_agent_names);
        assert!(back.sidebar_agent_custom_icons.contains("claude"));
        assert!(!back.sidebar_agent_custom_icons.contains("codex"));
    }

    #[test]
    fn sidebar_font_offsets_are_independent_bounded_and_persistent() {
        let mut config: Config = serde_json::from_str("{}").unwrap();
        assert_eq!(
            (
                config.sidebar_group_font_offset,
                config.sidebar_session_font_offset
            ),
            (0, 0)
        );
        config.sidebar_group_font_offset = -10;
        config.sidebar_session_font_offset = 10;
        config.sanitize();
        let saved: Config = serde_json::from_str(&serde_json::to_string(&config).unwrap()).unwrap();
        assert_eq!(
            (
                saved.sidebar_group_font_offset,
                saved.sidebar_session_font_offset
            ),
            (-2, 6)
        );
    }

    #[test]
    fn sidebar_project_icons_default_to_auto_and_round_trip_independently_of_arrows() {
        let old: Config = serde_json::from_str(r#"{"font_size": 15.0}"#).unwrap();
        assert!(old.sidebar_group_arrows);
        assert_eq!(
            serde_json::to_value(&old).unwrap()["sidebar_project_icons"],
            "auto"
        );

        for arrows in [false, true] {
            for mode in ["auto", "folder"] {
                let config: Config = serde_json::from_value(serde_json::json!({
                    "sidebar_group_arrows": arrows,
                    "sidebar_project_icons": mode,
                }))
                .unwrap();
                let saved = serde_json::to_value(&config).unwrap();
                assert_eq!(saved["sidebar_group_arrows"], arrows);
                assert_eq!(saved["sidebar_project_icons"], mode);
                assert!(saved.get("sidebar_group_folders").is_none());
            }
        }
    }

    #[test]
    fn sidebar_project_icons_migrate_old_preferences_without_resetting_other_settings() {
        for (legacy, mode) in [(true, "folder"), (false, "auto")] {
            let config: Config = serde_json::from_value(serde_json::json!({
                "sidebar_group_folders": legacy,
                "sidebar_group_arrows": false,
                "font_size": 19.0,
            }))
            .unwrap();
            let saved = serde_json::to_value(&config).unwrap();
            assert_eq!(saved["sidebar_project_icons"], mode);
            assert!(saved.get("sidebar_group_folders").is_none());
            assert!(!config.sidebar_group_arrows);
            assert_eq!(config.font_size, 19.0);
        }
    }

    #[test]
    fn sidebar_project_icons_accept_mixed_versions_and_ignore_unknown_modes() {
        let hidden: Config = serde_json::from_str(
            r#"{"sidebar_project_icons":"hidden","sidebar_group_folders":true}"#,
        )
        .unwrap();
        assert_eq!(
            serde_json::to_value(hidden).unwrap()["sidebar_project_icons"],
            "auto"
        );
        let mixed: Config = serde_json::from_str(
            r#"{"sidebar_group_folders":false,"sidebar_project_icons":"folder"}"#,
        )
        .unwrap();
        assert_eq!(mixed.sidebar_project_icons, SidebarProjectIcons::Folder);

        let unknown: Config = serde_json::from_str(
            r#"{"sidebar_project_icons":"future-mode","sidebar_group_arrows":false,"font_size":19.0}"#,
        ).unwrap();
        assert_eq!(unknown.sidebar_project_icons, SidebarProjectIcons::Auto);
        assert!(!unknown.sidebar_group_arrows);
        assert_eq!(unknown.font_size, 19.0);
    }

    #[test]
    fn sidebar_group_names_round_trip_and_default_empty() {
        let mut cfg = Config::default();
        assert!(cfg.sidebar_group_names.is_empty());

        // A Windows group key is the shape this actually stores on the
        // platform the sidebar groups are keyed by path on, and its
        // backslashes are the one part of the key that JSON has to escape.
        let win = r"D:\gh-prj\hitty";
        cfg.sidebar_group_names.insert(win.into(), "mine".into());
        cfg.sidebar_group_names
            .insert(String::new(), "inbox".into());
        let text = serde_json::to_string(&cfg).unwrap();
        assert!(
            text.contains(r#""D:\\gh-prj\\hitty":"mine""#),
            "the backslashes are escaped, not dropped: {text}"
        );
        // The map is ordered, so the file keeps the same key order on every
        // save. A hashed map orders by a per-process seed instead, which
        // rewrites this whole object the next time the config is written.
        assert!(
            text.contains(r#""sidebar_group_names":{"":"inbox","D:\\gh-prj\\hitty":"mine"}"#),
            "the keys serialize in sorted order, not hash order: {text}"
        );
        let back: Config = serde_json::from_str(&text).unwrap();
        assert_eq!(
            back.sidebar_group_names.get(win).map(String::as_str),
            Some("mine")
        );
        assert_eq!(
            back.sidebar_group_names.get("").map(String::as_str),
            Some("inbox"),
            "the scratch group's custom title persists under the \"\" key"
        );

        // A config predating the key parses to the default empty map.
        let old: Config = serde_json::from_str("{}").unwrap();
        assert!(old.sidebar_group_names.is_empty());
    }

    #[test]
    fn sidebar_collapsed_and_pinned_groups_round_trip_and_default_empty() {
        let mut cfg = Config::default();
        assert!(cfg.sidebar_collapsed_groups.is_empty());
        assert!(cfg.sidebar_pinned_groups.is_empty());

        let alpha = r"D:\gh-prj\alpha";
        let beta = r"D:\gh-prj\beta";
        cfg.sidebar_collapsed_groups.insert(beta.into());
        cfg.sidebar_collapsed_groups.insert(String::new());
        cfg.sidebar_collapsed_groups.insert(alpha.into());
        cfg.sidebar_pinned_groups = vec![beta.into(), alpha.into()];

        let text = serde_json::to_string(&cfg).unwrap();
        assert!(
            text.contains(
                r#""sidebar_collapsed_groups":["","D:\\gh-prj\\alpha","D:\\gh-prj\\beta"]"#
            ),
            "collapsed groups serialize in sorted order: {text}"
        );
        assert!(
            text.contains(r#""sidebar_pinned_groups":["D:\\gh-prj\\beta","D:\\gh-prj\\alpha"]"#),
            "pinned groups preserve user order: {text}"
        );

        let back: Config = serde_json::from_str(&text).unwrap();
        assert!(back.sidebar_collapsed_groups.contains(alpha));
        assert!(back.sidebar_collapsed_groups.contains(beta));
        assert!(back.sidebar_collapsed_groups.contains(""));
        assert_eq!(
            back.sidebar_pinned_groups,
            vec![beta.to_string(), alpha.to_string()]
        );

        let old: Config = serde_json::from_str("{}").unwrap();
        assert!(old.sidebar_collapsed_groups.is_empty());
        assert!(old.sidebar_pinned_groups.is_empty());
    }

    #[test]
    fn sidebar_grouping_defaults_and_round_trips_leniently() {
        assert_eq!(Config::default().sidebar_grouping, SidebarGrouping::Repo);

        let text = serde_json::to_string(&Config {
            sidebar_grouping: SidebarGrouping::RepoOrDirectory,
            ..Config::default()
        })
        .unwrap();
        assert!(text.contains("\"sidebar_grouping\":\"repo-or-directory\""));
        let back: Config = serde_json::from_str(&text).unwrap();
        assert_eq!(back.sidebar_grouping, SidebarGrouping::RepoOrDirectory);

        let flat: Config = serde_json::from_str(r#"{"sidebar_grouping":"none"}"#).unwrap();
        assert_eq!(flat.sidebar_grouping, SidebarGrouping::None);

        // Unknown values fall back to Repo instead of rejecting the whole config.
        let lenient: Config = serde_json::from_str(r#"{"sidebar_grouping":"folders"}"#).unwrap();
        assert_eq!(lenient.sidebar_grouping, SidebarGrouping::Repo);
    }

    #[test]
    fn dim_inactive_panes_defaults_on_and_round_trips() {
        assert!(Config::default().dim_inactive_panes);

        let old: Config = serde_json::from_str(r#"{"font_size": 15.0}"#).unwrap();
        assert!(old.dim_inactive_panes);

        let off: Config = serde_json::from_str(r#"{"dim_inactive_panes": false}"#).unwrap();
        assert!(!off.dim_inactive_panes);
        let json = serde_json::to_string(&off).unwrap();
        let back: Config = serde_json::from_str(&json).unwrap();
        assert!(!back.dim_inactive_panes);
    }

    #[test]
    fn retired_editor_theme_does_not_override_or_discard_preferences() {
        for legacy in [
            serde_json::Value::Null,
            serde_json::json!("auto"),
            serde_json::json!("atom_one_dark"),
            serde_json::json!("atom_one_light"),
            serde_json::json!("one_dark_pro"),
            serde_json::json!("future-theme"),
            serde_json::json!({"wrong": "type"}),
            serde_json::json!(42),
        ] {
            let config: Config = serde_json::from_value(serde_json::json!({
                "editor_theme": legacy,
                "theme_preset": "dracula",
                "font_size": 19,
                "editor_font_family": "Hack",
                "editor_font_size": 16,
                "editor_line_height": 1.8
            }))
            .unwrap();
            let saved = serde_json::to_value(&config).unwrap();
            assert!(
                saved.get("editor_theme").is_none(),
                "retired editor preference must not be saved"
            );
            assert_eq!(saved["theme_preset"], "dracula");
            assert_eq!(saved["font_size"], 19.0);
            assert_eq!(saved["editor_font_family"], "Hack");
            assert_eq!(saved["editor_font_size"], 16.0);
            assert_eq!(saved["editor_line_height"], serde_json::json!(1.8_f32));
        }
        let old: Config = serde_json::from_str(r#"{"font_size":19}"#).unwrap();
        assert_eq!(old.font_size, 19.0);
        assert!(
            serde_json::to_value(old)
                .unwrap()
                .get("editor_theme")
                .is_none()
        );
    }

    #[test]
    fn theme_follow_system_defaults_and_round_trips() {
        let cfg: Config = serde_json::from_str(r#"{"theme_preset":"dracula"}"#).unwrap();
        assert!(!cfg.theme_follow_system);
        assert_eq!(cfg.theme_preset_light, "light");
        assert_eq!(cfg.theme_preset_dark, "dark");
        assert_eq!(cfg.theme_preset, "dracula");
        // The palette rescue defaults on, and survives a round trip either way.
        assert!(cfg.theme_legible_palette);

        let mut cfg = Config::default();
        cfg.theme_follow_system = true;
        cfg.theme_preset_light = "one_light".to_string();
        cfg.theme_preset_dark = "dracula".to_string();
        let json = serde_json::to_string(&cfg).unwrap();
        let back: Config = serde_json::from_str(&json).unwrap();
        assert!(back.theme_follow_system);
        assert_eq!(back.theme_preset_light, "one_light");
        assert_eq!(back.theme_preset_dark, "dracula");

        let off: Config = serde_json::from_str(r#"{"theme_legible_palette":false}"#).unwrap();
        assert!(!off.theme_legible_palette);
        let json = serde_json::to_string(&off).unwrap();
        let back: Config = serde_json::from_str(&json).unwrap();
        assert!(!back.theme_legible_palette);
    }

    #[test]
    fn editor_typography_survives_old_and_malformed_configs() {
        let old: Config = serde_json::from_str(r#"{"font_size":19,"font_family":"Hack"}"#).unwrap();
        assert_eq!(old.editor_font_size, 13.0);
        assert_eq!(old.editor_font_family, "default");
        let mut malformed: Config = serde_json::from_str(
            r#"{
            "font_size":19,"editor_font_size":"large","editor_line_height":null,
            "editor_font_family":[],"editor_theme":"one_dark_pro"
        }"#,
        )
        .unwrap();
        malformed.sanitize();
        assert_eq!(malformed.editor_font_size, EDITOR_FONT_SIZE_DEFAULT);
        assert_eq!(malformed.editor_line_height, EDITOR_LINE_HEIGHT_DEFAULT);
        assert_eq!(malformed.font_size, 19.0);
        for (size, height, expected_size, expected_height) in [
            (
                0.0,
                -1.0,
                EDITOR_FONT_SIZE_DEFAULT,
                EDITOR_LINE_HEIGHT_DEFAULT,
            ),
            (
                f32::NAN,
                f32::INFINITY,
                EDITOR_FONT_SIZE_DEFAULT,
                EDITOR_LINE_HEIGHT_DEFAULT,
            ),
            (500.0, 10.0, EDITOR_FONT_SIZE_MAX, EDITOR_LINE_HEIGHT_MAX),
            (1.0, 0.1, EDITOR_FONT_SIZE_MIN, EDITOR_LINE_HEIGHT_MIN),
        ] {
            let mut cfg = Config {
                editor_font_size: size,
                editor_line_height: height,
                ..old.clone()
            };
            cfg.sanitize();
            assert_eq!(
                (cfg.editor_font_size, cfg.editor_line_height),
                (expected_size, expected_height)
            );
        }
        let custom: Config = serde_json::from_str(r#"{"editor_font_family":"JetBrains Mono","editor_font_size":16.5,"editor_line_height":1.8}"#).unwrap();
        let restored: Config =
            serde_json::from_str(&serde_json::to_string(&custom).unwrap()).unwrap();
        assert_eq!(
            (restored.editor_font_size, restored.editor_line_height),
            (16.5, 1.8)
        );
        assert_eq!(restored.editor_font_family, "JetBrains Mono");
    }

    #[test]
    fn font_features_are_optional_and_parse_as_gpui_features() {
        let cfg: Config =
            serde_json::from_str(r#"{"font_features":{"calt":true,"liga":1}}"#).unwrap();
        let features = cfg.font_features.expect("font features should parse");
        assert_eq!(features.is_calt_enabled(), Some(true));
        assert!(
            features
                .tag_value_list()
                .iter()
                .any(|(tag, value)| tag == "liga" && *value == 1)
        );

        let default_cfg = Config::default();
        assert!(default_cfg.font_features.is_none());
    }

    #[test]
    fn font_features_round_trip_to_integer_valued_json() {
        let features: FontFeatures =
            serde_json::from_str(r#"{"calt":true,"liga":1,"ss01":0,"zero":false}"#).unwrap();
        assert_eq!(
            features.tag_value_list(),
            &[
                ("calt".to_string(), 1),
                ("liga".to_string(), 1),
                ("ss01".to_string(), 0),
                ("zero".to_string(), 0),
            ]
        );

        let json = serde_json::to_string(&features).unwrap();
        assert_eq!(json, r#"{"calt":1,"liga":1,"ss01":0,"zero":0}"#);
        let back: FontFeatures = serde_json::from_str(&json).unwrap();
        assert_eq!(back, features);
        assert_eq!(serde_json::to_string(&back).unwrap(), json);
    }

    #[test]
    fn font_features_skip_bad_tags_and_values_instead_of_failing() {
        let features: FontFeatures = serde_json::from_str(
            r#"{"toolong":1,"ss":1,"calt":true,"liga":null,"kern":-1,"dlig":1.5}"#,
        )
        .unwrap();
        assert_eq!(features.tag_value_list(), &[("calt".to_string(), 1)]);
    }

    #[test]
    fn font_features_survive_a_config_round_trip() {
        let cfg: Config =
            serde_json::from_str(r#"{"font_features":{"calt":true,"liga":1}}"#).unwrap();
        let json = serde_json::to_string(&cfg).unwrap();
        let back: Config = serde_json::from_str(&json).unwrap();
        assert_eq!(back.font_features, cfg.font_features);
        assert_eq!(
            back.font_features.as_ref().map(|f| f.tag_value_list()),
            Some(&[("calt".to_string(), 1), ("liga".to_string(), 1)][..])
        );
    }

    #[test]
    fn stale_override_keys_are_ignored() {
        let cfg: Config = serde_json::from_str(
            r##"{"font_size": 20.0, "colors": {"border": "#fff"}, "ansi_colors": {"color1": "#f00"}}"##,
        )
        .expect("stale override keys must be ignored");
        assert_eq!(cfg.font_size, 20.0);
        assert_eq!(cfg.theme_preset, "light");
    }

    #[test]
    fn sanitize_clamps_degenerate_font_metrics() {
        let sanitized = |font_size: f32, line_height: f32| {
            let mut cfg = Config {
                font_size,
                line_height,
                ..Config::default()
            };
            cfg.sanitize();
            (cfg.font_size, cfg.line_height)
        };

        let (fs, lh) = sanitized(0.0, 0.0);
        assert!(fs >= 4.0, "font_size clamped above zero");
        assert!(lh >= 0.5, "line_height clamped above zero");

        let (fs, lh) = sanitized(f32::NAN, f32::INFINITY);
        assert!(fs.is_finite() && fs > 0.0);
        assert!(lh.is_finite() && lh > 0.0);

        assert_eq!(sanitized(15.0, 1.4), (15.0, 1.4));
    }

    #[test]
    fn sanitize_clamps_to_the_same_bounds_the_gui_steps_within() {
        // The GUI used to clamp to its own, narrower pair, so a config-legal
        // value landed outside the stepper's range and one click pushed it the
        // wrong way. The bounds are one shared set now: `HittyApp::set_font_size`
        // and `set_line_height` clamp to these very constants, which is what
        // makes the steppers and the Ctrl+=/Ctrl+- keys agree with the file
        // (#550).
        //
        // The numbers themselves are the support surface
        // `docs/reference/configuration.mdx` publishes, so pin them: narrowing
        // either side is a documented behaviour change, not a refactor.
        assert_eq!((FONT_SIZE_MIN, FONT_SIZE_MAX), (4.0, 256.0));
        assert_eq!((LINE_HEIGHT_MIN, LINE_HEIGHT_MAX), (0.5, 4.0));

        // A value at either edge survives sanitize unchanged, so the stepper
        // has somewhere to stop rather than a value that keeps being rewritten.
        let mut cfg = Config {
            font_size: FONT_SIZE_MIN,
            line_height: LINE_HEIGHT_MAX,
            ..Config::default()
        };
        cfg.sanitize();
        assert_eq!(cfg.font_size, FONT_SIZE_MIN);
        assert_eq!(cfg.line_height, LINE_HEIGHT_MAX);

        // And a value past an edge lands *on* that edge — the direction the
        // step was going — rather than anywhere else.
        let mut cfg = Config {
            font_size: 1_000.0,
            line_height: 0.1,
            ..Config::default()
        };
        cfg.sanitize();
        assert_eq!(cfg.font_size, FONT_SIZE_MAX, "over the top clamps down");
        assert_eq!(
            cfg.line_height, LINE_HEIGHT_MIN,
            "under the floor clamps up"
        );

        // The values the issue was reported with: both are legal, so sanitize
        // leaves them alone, and the steppers now step from where they are.
        let mut cfg = Config {
            font_size: 50.0,
            line_height: 3.0,
            ..Config::default()
        };
        cfg.sanitize();
        assert_eq!((cfg.font_size, cfg.line_height), (50.0, 3.0));
        // Both are inside the range the steppers clamp to, which is the whole
        // point: `50 + 1` and `3.0 - 0.05` are legal, so neither click can be
        // turned around by a clamp.
        assert!(50.0 + 1.0 <= FONT_SIZE_MAX && 3.0 - 0.05 >= LINE_HEIGHT_MIN);
    }

    #[test]
    fn a_config_written_before_ui_font_size_existed_keeps_the_chrome_it_had() {
        // The whole interface is laid out against this, so a missing field
        // must not resolve to serde's 0.0 — that collapses every window the
        // user already has, on upgrade, without them touching a setting.
        let cfg: Config = serde_json::from_str(r#"{"font_size": 15.0}"#).unwrap();
        assert_eq!(cfg.ui_font_size, UI_FONT_SIZE_DEFAULT);
    }

    #[test]
    fn sanitize_holds_ui_font_size_to_sizes_the_layout_survives() {
        let sanitized = |ui_font_size: f32| {
            let mut cfg = Config {
                ui_font_size,
                ..Config::default()
            };
            cfg.sanitize();
            cfg.ui_font_size
        };

        assert_eq!(sanitized(0.0), UI_FONT_SIZE_DEFAULT);
        assert_eq!(sanitized(f32::NAN), UI_FONT_SIZE_DEFAULT);
        assert_eq!(sanitized(-3.0), UI_FONT_SIZE_DEFAULT);
        assert_eq!(sanitized(1000.0), UI_FONT_SIZE_MAX);
        assert_eq!(sanitized(2.0), UI_FONT_SIZE_MIN);
        // A size the user actually picked comes back untouched.
        assert_eq!(sanitized(18.0), 18.0);
    }

    struct TestDir(std::path::PathBuf);

    impl TestDir {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("hitty-test-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn path(&self) -> &std::path::Path {
            &self.0
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn write_atomic_replaces_contents_and_leaves_no_temp() {
        let dir = TestDir::new("atomic");
        let target = dir.path().join("data.json");
        write_atomic(&target, b"first").unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "first");
        write_atomic(&target, b"second-longer-and-then-short").unwrap();
        write_atomic(&target, b"3rd").unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "3rd");
        let leftover: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp."))
            .collect();
        assert!(leftover.is_empty(), "temp file should be renamed away");
    }

    #[test]
    fn attention_badge_sizes_round_trip_and_default_leniently() {
        for (value, expected) in [
            ("small", AttentionBadgeSize::Small),
            ("medium", AttentionBadgeSize::Medium),
            ("large", AttentionBadgeSize::Large),
        ] {
            let json = format!(r#"{{"attention_badge_size":"{value}"}}"#);
            let cfg: Config = serde_json::from_str(&json).unwrap();
            assert_eq!(cfg.attention_badge_size, expected);
            assert_eq!(
                serde_json::to_value(&cfg).unwrap()["attention_badge_size"],
                value
            );
        }
        for json in [
            "{}",
            r#"{"attention_badge_size":"invalid"}"#,
            r#"{"attention_badge_size":null}"#,
        ] {
            let cfg: Config = serde_json::from_str(json).unwrap();
            assert_eq!(cfg.attention_badge_size, AttentionBadgeSize::Medium);
        }
    }

    #[test]
    fn behavior_enums_fall_back_leniently_on_bad_values() {
        let cfg: Config = serde_json::from_str(
            r#"{"font_size": 20.0, "new_tab_position": "middle", "notify_on_command_finish": "sometimes", "tab_bar_position": "diagonal"}"#,
        )
        .expect("a bad enum value must not fail the whole parse");
        assert_eq!(cfg.font_size, 20.0);
        assert_eq!(cfg.new_tab_position, NewTabPosition::AfterCurrent);
        assert_eq!(cfg.notify_on_command_finish, NotifyMode::Unfocused);
        assert_eq!(cfg.tab_bar_position, TabBarPosition::Left);

        let cfg: Config = serde_json::from_str(
            r#"{"new_tab_position": "end", "notify_on_command_finish": "always", "tab_bar_position": "top"}"#,
        )
        .unwrap();
        assert_eq!(cfg.new_tab_position, NewTabPosition::End);
        assert_eq!(cfg.notify_on_command_finish, NotifyMode::Always);
        assert_eq!(cfg.tab_bar_position, TabBarPosition::Top);
    }

    #[test]
    fn working_directory_defaults_to_inherit_and_parses_kebab() {
        let cfg = Config::default();
        assert_eq!(cfg.working_directory.strategy, WdStrategy::Inherit);
        assert!(cfg.working_directory.path.is_empty());

        let cfg: Config = serde_json::from_str(
            r#"{"working_directory": {"strategy": "custom", "path": "/tmp/x"}}"#,
        )
        .unwrap();
        assert_eq!(cfg.working_directory.strategy, WdStrategy::Custom);
        assert_eq!(cfg.working_directory.path, "/tmp/x");

        let cfg: Config =
            serde_json::from_str(r#"{"working_directory": {"strategy": "elsewhere"}}"#).unwrap();
        assert_eq!(cfg.working_directory.strategy, WdStrategy::Inherit);
    }

    #[test]
    fn sanitize_clamps_scroll_multiplier_into_band() {
        let clamp = |m: f32| {
            let mut cfg = Config {
                mouse_scroll_multiplier: m,
                ..Config::default()
            };
            cfg.sanitize();
            cfg.mouse_scroll_multiplier
        };
        assert_eq!(clamp(1.0), 1.0);
        assert_eq!(clamp(0.0), 1.0);
        assert_eq!(clamp(-3.0), 1.0);
        assert_eq!(clamp(100.0), 10.0);
        assert_eq!(clamp(0.01), 0.1);
    }

    /// A width the user dropped the divider at has to come back where they left
    /// it. `sanitize` holds `document_ratio` to a band; the divider clamps to
    /// the same one, through these constants, so nothing it can write is
    /// something the next launch moves. The regression this pins: the drag used
    /// to clamp in pixels alone, so a column pushed against either edge of a
    /// wide window was saved outside the band and reopened hundreds of points
    /// from where it was dropped.
    #[test]
    fn sanitize_holds_document_ratio_to_the_band_the_divider_clamps_to() {
        let clamp = |r: f32| {
            let mut cfg = Config {
                document_ratio: r,
                ..Config::default()
            };
            cfg.sanitize();
            cfg.document_ratio
        };
        // Both edges are legal, so a divider dropped on one has somewhere to
        // stop rather than a value that keeps being rewritten.
        assert_eq!(clamp(DOCUMENT_RATIO_MIN), DOCUMENT_RATIO_MIN);
        assert_eq!(clamp(DOCUMENT_RATIO_MAX), DOCUMENT_RATIO_MAX);
        for stop in DOCUMENT_RATIO_STOPS {
            assert_eq!(clamp(stop), stop, "a named width must survive the file");
        }
        assert_eq!(clamp(0.05), DOCUMENT_RATIO_MIN);
        assert_eq!(clamp(0.95), DOCUMENT_RATIO_MAX);
        assert_eq!(clamp(0.0), default_document_ratio());
        assert_eq!(clamp(-1.0), default_document_ratio());
        assert_eq!(clamp(f32::NAN), default_document_ratio());
    }

    #[test]
    fn sanitize_clamps_window_opacity_override() {
        let clamp = |o: Option<f32>| {
            let mut cfg = Config {
                window_opacity: o,
                ..Config::default()
            };
            cfg.sanitize();
            cfg.window_opacity
        };
        assert_eq!(clamp(None), None);
        assert_eq!(clamp(Some(0.8)), Some(0.8));
        assert_eq!(clamp(Some(0.0)), Some(0.2));
        assert_eq!(clamp(Some(2.0)), Some(1.0));
        assert_eq!(clamp(Some(f32::NAN)), None);
    }

    #[test]
    fn window_backdrop_defaults_and_round_trips_leniently() {
        let cfg = Config::default();
        assert_eq!(cfg.window_backdrop, WindowBackdrop::Auto);

        let text = serde_json::to_string(&Config {
            window_backdrop: WindowBackdrop::MicaAlt,
            ..Config::default()
        })
        .unwrap();
        assert!(text.contains("\"window_backdrop\":\"mica-alt\""));

        let restored: Config = serde_json::from_str(&text).unwrap();
        assert_eq!(restored.window_backdrop, WindowBackdrop::MicaAlt);

        let blur: Config = serde_json::from_str(r#"{"window_backdrop":"blur"}"#).unwrap();
        assert_eq!(blur.window_backdrop, WindowBackdrop::Blur);

        // Unknown values fall back to Auto instead of rejecting the whole config.
        let lenient: Config = serde_json::from_str(r#"{"window_backdrop":"nope"}"#).unwrap();
        assert_eq!(lenient.window_backdrop, WindowBackdrop::Auto);
    }

    #[test]
    fn sanitize_clamps_scrollback_into_band() {
        let clamp = |n: usize| {
            let mut cfg = Config {
                scrollback_limit: n,
                ..Config::default()
            };
            cfg.sanitize();
            cfg.scrollback_limit
        };
        assert_eq!(clamp(0), 100);
        assert_eq!(clamp(10_000), 10_000);
        assert_eq!(clamp(usize::MAX), MAX_SCROLLBACK);
    }

    #[test]
    fn new_terminal_prefs_default_and_parse_leniently() {
        let cfg = Config::default();
        assert!(cfg.restore_session);
        assert!(cfg.mouse_reporting);
        assert!(cfg.prompt_editor);
        assert!(cfg.tab_completion);
        assert!(cfg.history_search);
        assert_eq!(cfg.notify_threshold_secs, 10);
        assert_eq!(cfg.bell, BellMode::None);

        let cfg: Config = serde_json::from_str(r#"{"font_size": 15.0}"#).unwrap();
        assert!(cfg.restore_session);
        assert!(cfg.mouse_reporting);
        assert!(cfg.prompt_editor);
        assert!(cfg.tab_completion);
        assert!(cfg.history_search);
        assert_eq!(cfg.notify_threshold_secs, 10);
        assert_eq!(cfg.bell, BellMode::None);

        let cfg: Config = serde_json::from_str(r#"{"tab_completion": false}"#).unwrap();
        assert!(!cfg.tab_completion);
        let cfg: Config = serde_json::from_str(r#"{"history_search": false}"#).unwrap();
        assert!(!cfg.history_search);
        let cfg: Config = serde_json::from_str(r#"{"prompt_editor": false}"#).unwrap();
        assert!(!cfg.prompt_editor);

        let cfg: Config = serde_json::from_str(
            r#"{"restore_session": false, "mouse_reporting": false, "bell": "audible"}"#,
        )
        .unwrap();
        assert!(!cfg.restore_session);
        assert!(!cfg.mouse_reporting);
        assert_eq!(cfg.bell, BellMode::Audible);

        let cfg: Config = serde_json::from_str(r#"{"bell": "both"}"#).unwrap();
        assert_eq!(cfg.bell, BellMode::Both);

        let cfg: Config = serde_json::from_str(r#"{"bell": "loud"}"#).unwrap();
        assert_eq!(cfg.bell, BellMode::None);

        assert_eq!(serde_json::to_string(&BellMode::Both).unwrap(), "\"both\"");
    }

    /// #668: a config written on a Mac travels to a Linux box, where the
    /// platform modifier is a different key — so the *choice* is stored, not
    /// the key it resolves to. An unknown value must not silently disable
    /// zooming either.
    #[test]
    fn the_zoom_modifier_round_trips_and_falls_back() {
        let cfg: Config = serde_json::from_str(r#"{"mouse_zoom_modifier": "none"}"#).unwrap();
        assert_eq!(cfg.mouse_zoom_modifier, MouseZoomModifier::None);

        let cfg: Config = serde_json::from_str(r#"{"mouse_zoom_modifier": "alt"}"#).unwrap();
        assert_eq!(cfg.mouse_zoom_modifier, MouseZoomModifier::Alt);

        let cfg: Config = serde_json::from_str(r#"{"font_size": 15.0}"#).unwrap();
        assert_eq!(cfg.mouse_zoom_modifier, MouseZoomModifier::Platform);

        let cfg: Config = serde_json::from_str(r#"{"mouse_zoom_modifier": "meta"}"#).unwrap();
        assert_eq!(cfg.mouse_zoom_modifier, MouseZoomModifier::Platform);

        assert_eq!(
            serde_json::to_string(&MouseZoomModifier::None).unwrap(),
            "\"none\""
        );
    }

    #[test]
    fn sanitize_clamps_notify_threshold_into_band() {
        let clamp = |n: u64| {
            let mut cfg = Config {
                notify_threshold_secs: n,
                ..Config::default()
            };
            cfg.sanitize();
            cfg.notify_threshold_secs
        };
        assert_eq!(clamp(0), 1);
        assert_eq!(clamp(10), 10);
        assert_eq!(clamp(100_000), 3600);
    }

    #[test]
    fn sanitize_normalizes_blank_http_proxy_to_none() {
        let normalize = |proxy: Option<&str>| {
            let mut cfg = Config {
                http_proxy: proxy.map(String::from),
                ..Config::default()
            };
            cfg.sanitize();
            cfg.http_proxy
        };
        assert_eq!(normalize(None), None);
        assert_eq!(normalize(Some("")), None);
        assert_eq!(normalize(Some("   ")), None);
        assert_eq!(
            normalize(Some("  http://127.0.0.1:7890 ")),
            Some("http://127.0.0.1:7890".to_string())
        );
    }

    #[test]
    fn gui_language_defaults_to_english_and_rejects_unsupported_values() {
        let cfg = Config::default();
        assert_eq!(cfg.gui_language, "en");

        let cfg: Config = serde_json::from_str(r#"{"gui_language": "zh-CN"}"#).unwrap();
        assert_eq!(cfg.gui_language, "zh-CN");

        let cfg: Config = serde_json::from_str(r#"{"gui_language": "ja-JP"}"#).unwrap();
        assert_eq!(cfg.gui_language, "ja-JP");

        let mut cfg: Config = serde_json::from_str(r#"{"gui_language": "ko"}"#).unwrap();
        cfg.sanitize();
        assert_eq!(cfg.gui_language, "en");
    }

    #[test]
    fn keybinding_preset_and_prefix_default_and_round_trip() {
        let cfg = Config::default();
        assert_eq!(cfg.keybinding_preset, "default");
        assert_eq!(cfg.prefix, "ctrl-b");

        let cfg: Config = serde_json::from_str(r#"{"font_size": 15.0}"#).unwrap();
        assert_eq!(cfg.keybinding_preset, "default");
        assert_eq!(cfg.prefix, "ctrl-b");

        let cfg: Config =
            serde_json::from_str(r#"{"keybinding_preset": "tmux", "prefix": "ctrl-a"}"#).unwrap();
        assert_eq!(cfg.keybinding_preset, "tmux");
        assert_eq!(cfg.prefix, "ctrl-a");
    }

    #[test]
    fn default_font_fallbacks_are_platform_appropriate() {
        let defaults = default_font_fallbacks();
        assert!(!defaults.is_empty());

        for name in platform_last_resort_fallbacks() {
            assert!(
                defaults.iter().any(|f| f == name),
                "default chain {defaults:?} omits stock face {name}"
            );
        }

        let maple = defaults.iter().position(|f| f == "Maple Mono NF CN");
        let maple = maple.expect("the exact-fit CJK face must stay in the chain");
        for name in platform_last_resort_fallbacks() {
            let stock = defaults.iter().position(|f| f == name).unwrap();
            assert!(maple < stock, "{name} must not preempt Maple Mono NF CN");
        }

        if !cfg!(target_os = "macos") {
            for name in ["Menlo", "Apple Color Emoji"] {
                assert!(
                    !defaults.iter().any(|f| f == name),
                    "{name} ships only with macOS"
                );
            }
        }
    }

    #[test]
    fn config_deserialize_fills_missing_fields_from_defaults() {
        let cfg: Config = serde_json::from_str(r#"{"font_size": 20.0}"#).unwrap();
        assert_eq!(cfg.font_size, 20.0);
        assert_eq!(cfg.line_height, 1.4);
        assert_eq!(cfg.font_family, "Hack");
        assert_eq!(cfg.theme_preset, "light");
        assert!(cfg.keybindings.is_empty());
    }

    fn pin_config_dir() {
        let dir = std::env::temp_dir().join(format!("hitty-covtest-{}", std::process::id()));
        std::fs::create_dir_all(&dir).ok();
        set_config_dir(dir);
    }

    static CONFIG_FILE: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn lock_config_file() -> std::sync::MutexGuard<'static, ()> {
        CONFIG_FILE.lock().unwrap_or_else(|e| e.into_inner())
    }

    #[test]
    fn markdown_selected_id_is_retained_without_rewriting_configuration() {
        let _guard = lock_config_file();
        pin_config_dir();
        let path = Config::path().unwrap();
        let original = serde_json::json!({
            "markdown_theme": "paperglow",
            "font_size": 21.0,
            "theme": "my-theme",
            "future_setting": {"keep": true}
        });
        let original = original.to_string();
        std::fs::write(&path, &original).unwrap();
        let (loaded, outcome) = Config::load_with_outcome();
        assert_eq!(loaded.markdown_theme, "paperglow");
        assert_eq!(loaded.font_size, 21.0);
        assert_eq!(loaded.theme, "my-theme");
        assert_eq!(outcome, LoadOutcome::Parsed);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        assert_eq!(Config::load().markdown_theme, "paperglow");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn markdown_theme_loading_does_not_rewrite_other_selections() {
        let _guard = lock_config_file();
        pin_config_dir();
        let path = Config::path().unwrap();
        for id in ["github", "study", "missing-theme"] {
            let original = serde_json::json!({"markdown_theme": id}).to_string();
            std::fs::write(&path, &original).unwrap();
            assert_eq!(Config::load().markdown_theme, id);
            assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        }
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn save_load_and_shell_command_round_trip_through_disk() {
        let _guard = lock_config_file();
        pin_config_dir();
        let mut cfg = Config {
            font_size: 18.0,
            ..Config::default()
        };
        cfg.shell = Some(ShellConfig {
            program: "fish".to_string(),
            args: vec!["-l".to_string()],
        });
        let mut profile = crate::core::ssh_profile::SshProfile::new("prod-web");
        profile.host = "10.0.0.5".to_string();
        profile.user = "deploy".to_string();
        profile.port = 2222;
        profile.auth = crate::core::ssh_profile::AuthMode::PublicKey;
        profile.credential_ref = Some(crate::core::keychain::CredentialRef::password(
            "deploy", "10.0.0.5", 2222,
        ));
        cfg.ssh_profiles = vec![profile.clone()];
        cfg.save();

        let loaded = Config::load();
        assert_eq!(loaded.font_size, 18.0);
        assert_eq!(
            loaded.shell.as_ref().map(|s| s.program.as_str()),
            Some("fish")
        );
        assert_eq!(loaded.ssh_profiles, vec![profile]);

        let (program, args) = shell_command().expect("shell override present");
        assert_eq!(program, "fish");
        assert_eq!(args, vec!["-l".to_string()]);
    }

    #[test]
    fn a_utf8_bom_does_not_silently_reset_the_config() {
        let _guard = lock_config_file();
        pin_config_dir();
        let path = Config::path().expect("pinned config dir");
        let text = "\u{FEFF}{\"font_size\": 21.0, \"restore_session\": false}";
        write_atomic(&path, text.as_bytes()).unwrap();

        let loaded = Config::load();
        assert_eq!(loaded.font_size, 21.0);
        assert!(!loaded.restore_session);

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_corrupt_config_is_kept_aside_and_never_overwritten() {
        let _guard = lock_config_file();
        pin_config_dir();
        let path = Config::path().expect("pinned config dir");
        let aside = path.with_extension("json.corrupt");
        clear_quarantines(&path);
        std::fs::write(&path, "{ not json").unwrap();

        let (loaded, outcome) = Config::load_with_outcome();
        assert_eq!(outcome, LoadOutcome::Quarantined);
        assert!(loaded.quarantined, "the stand-in must say what it is");
        assert_eq!(
            std::fs::read_to_string(&aside).as_deref().ok(),
            Some("{ not json"),
            "the next save overwrites config.json wholesale, so the old \
             contents must already be parked beside it"
        );

        // The save every sidebar drag issues must not turn one typo into
        // permanent loss: a quarantined config refuses to write, and the file
        // on disk stays exactly the user's own.
        loaded.save();
        assert_eq!(
            std::fs::read_to_string(&path).as_deref().ok(),
            Some("{ not json"),
            "a quarantined config must never overwrite the file it stood in for"
        );

        // Fixing the file is what re-arms writes.
        std::fs::write(&path, r#"{"font_size": 19.0}"#).unwrap();
        let (fixed, outcome) = Config::load_with_outcome();
        assert_eq!(outcome, LoadOutcome::Parsed);
        assert!(!fixed.quarantined);
        fixed.save();
        assert!(std::fs::read_to_string(&path).unwrap().contains("19.0"));

        std::fs::remove_file(&path).ok();
        clear_quarantines(&path);
    }

    #[test]
    fn a_config_that_stays_broken_is_parked_once_not_once_per_read() {
        let _guard = lock_config_file();
        pin_config_dir();
        let path = Config::path().expect("pinned config dir");
        clear_quarantines(&path);
        std::fs::write(&path, "{ not json").unwrap();

        // `Config::load` runs on every pane spawn and every palette command,
        // so a file left broken is read dozens of times a session. Each read
        // used to leave another copy, filling the config directory and then
        // overwriting the oldest one.
        for _ in 0..12 {
            let _ = Config::load();
        }
        let parked: Vec<_> = quarantine_candidates(&path)
            .filter(|candidate| candidate.exists())
            .collect();
        assert_eq!(
            parked.len(),
            1,
            "one broken file, one copy — found {parked:?}"
        );

        // A *different* broken version is still worth keeping.
        std::fs::write(&path, "{ also not json").unwrap();
        let _ = Config::load();
        let parked: Vec<_> = quarantine_candidates(&path)
            .filter(|candidate| candidate.exists())
            .collect();
        assert_eq!(parked.len(), 2, "found {parked:?}");
        assert_eq!(
            std::fs::read_to_string(&parked[0]).unwrap(),
            "{ not json",
            "the first rescue copy is still the first one"
        );

        std::fs::remove_file(&path).ok();
        clear_quarantines(&path);
    }

    #[cfg(unix)]
    #[test]
    fn an_unreadable_config_suppresses_writes_without_parking_a_copy() {
        use std::os::unix::fs::PermissionsExt as _;

        let _guard = lock_config_file();
        pin_config_dir();
        let path = Config::path().expect("pinned config dir");
        clear_quarantines(&path);
        std::fs::write(&path, r#"{"font_size": 21.0}"#).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::read_to_string(&path).is_ok() {
            std::fs::remove_file(&path).ok();
            return;
        }

        let (loaded, outcome) = Config::load_with_outcome();
        // Not `Quarantined`: nothing was parked, so the notification must not
        // point at a `config.json.corrupt` that was never written.
        assert_eq!(outcome, LoadOutcome::Unreadable);
        assert!(outcome.failed());
        assert!(
            loaded.quarantined,
            "what cannot be read must not be written"
        );
        assert!(
            quarantine_candidates(&path).all(|candidate| !candidate.exists()),
            "there was nothing readable to copy"
        );

        loaded.save();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            r#"{"font_size": 21.0}"#,
            "the file the app could not read is the file the user still has"
        );
        std::fs::remove_file(&path).ok();
    }

    fn clear_quarantines(path: &std::path::Path) {
        for candidate in quarantine_candidates(path) {
            std::fs::remove_file(candidate).ok();
        }
    }

    #[test]
    fn a_missing_config_file_is_absent_not_quarantined() {
        let _guard = lock_config_file();
        pin_config_dir();
        let path = Config::path().expect("pinned config dir");
        std::fs::remove_file(&path).ok();

        let (loaded, outcome) = Config::load_with_outcome();
        assert_eq!(outcome, LoadOutcome::Absent);
        // A first run saves its defaults without anyone calling that loss.
        assert!(!loaded.quarantined);
    }

    #[test]
    fn the_quarantined_flag_never_reaches_disk() {
        let cfg = Config {
            quarantined: true,
            ..Config::default()
        };
        let text = serde_json::to_string(&cfg).unwrap();
        assert!(!text.contains("quarantined"));
        // And a hand-written `"quarantined": true` in the file does not
        // suppress saves either — the flag belongs to the loader, not the file.
        let parsed: Config =
            serde_json::from_str(r#"{"quarantined": true, "font_size": 20.0}"#).unwrap();
        assert!(!parsed.quarantined);
        assert_eq!(parsed.font_size, 20.0);
    }

    #[test]
    fn strip_bom_only_removes_a_leading_marker() {
        assert_eq!(strip_bom("{}"), "{}");
        assert_eq!(strip_bom("\u{FEFF}{}"), "{}");
        assert_eq!(strip_bom("\u{FEFF}\u{FEFF}{}"), "\u{FEFF}{}");
        let inner = "{\"tab_title\":\"\u{FEFF}\"}";
        assert_eq!(strip_bom(inner), inner);
        assert_eq!(strip_bom(""), "");
    }

    #[test]
    fn ssh_profiles_default_empty_and_parse_from_json() {
        let cfg = Config::default();
        assert!(cfg.ssh_profiles.is_empty());
        let cfg: Config = serde_json::from_str(r#"{"font_size": 15.0}"#).unwrap();
        assert!(cfg.ssh_profiles.is_empty());

        let cfg: Config = serde_json::from_str(
            r#"{"ssh_profiles":[{"name":"a","host":"h","auth":"bogus","port":2200}]}"#,
        )
        .expect("a bad per-profile enum must not fail the whole config parse");
        assert_eq!(cfg.ssh_profiles.len(), 1);
        assert_eq!(cfg.ssh_profiles[0].name, "a");
        assert_eq!(cfg.ssh_profiles[0].port, 2200);
        assert_eq!(
            cfg.ssh_profiles[0].auth,
            crate::core::ssh_profile::AuthMode::Auto
        );
    }

    #[test]
    fn a_mistyped_custom_shell_does_not_cost_the_user_the_rest_of_the_config() {
        let cfg = Config::default();
        assert!(cfg.custom_shells.is_empty());

        let cfg: Config =
            serde_json::from_str(r#"{"font_size": 15.0, "custom_shells": {"Ubuntu": "wsl.exe"}}"#)
                .expect("a bad custom_shells must not fail the whole config parse");
        assert!(cfg.custom_shells.is_empty());
        // The point of the leniency: `Config::load` hands back defaults for a
        // config that fails to parse, and the next settings write persists them
        // over the file. Everything the user wrote beside the typo survives.
        assert_eq!(cfg.font_size, 15.0);

        let cfg: Config = serde_json::from_str(
            r#"{"custom_shells":[{"label":"Ubuntu","program":"wsl.exe","args":["-d","Ubuntu"]}]}"#,
        )
        .expect("a well-formed list parses");
        assert_eq!(cfg.custom_shells.len(), 1);
        assert_eq!(cfg.custom_shells[0].program, "wsl.exe");
        assert_eq!(cfg.custom_shells[0].args, ["-d", "Ubuntu"]);
    }

    #[test]
    fn open_in_editor_and_info_conversation_collapsed_round_trip_leniently() {
        let defaults = Config::default();
        assert_eq!(defaults.open_in_editor, None);
        assert!(!defaults.info_conversation_collapsed);

        let mut cfg = Config::default();
        cfg.open_in_editor = Some("cursor".into());
        cfg.info_conversation_collapsed = true;
        let json = serde_json::to_string(&cfg).unwrap();
        let back: Config = serde_json::from_str(&json).unwrap();
        assert_eq!(back.open_in_editor.as_deref(), Some("cursor"));
        assert!(back.info_conversation_collapsed);

        // Wrong types fall back to defaults instead of rejecting the whole file.
        let bad: Config = serde_json::from_str(
            r#"{"font_size": 16.0, "open_in_editor": 42, "info_conversation_collapsed": "yes"}"#,
        )
        .expect("bad open-in/fold types must fall back leniently");
        assert_eq!(bad.font_size, 16.0);
        assert_eq!(bad.open_in_editor, None);
        assert!(!bad.info_conversation_collapsed);
    }

    #[test]
    fn config_path_resolves_under_the_pinned_dir() {
        pin_config_dir();
        let p = config_path("config.json").expect("config path resolves");
        assert!(p.ends_with("config.json"));
        assert_eq!(p.parent(), config_dir_path().as_deref());
    }

    #[test]
    fn agent_launch_commands_default_empty_skip_serialization_and_sanitize() {
        let cfg = Config::default();
        assert!(cfg.agent_launch_commands.is_empty());
        let json = serde_json::to_string(&cfg).unwrap();
        assert!(!json.contains("agent_launch_commands"));

        let mut parsed: Config = serde_json::from_str(
            r#"{"agent_launch_commands":{" Codex ":" codex --yolo ","claude":"   ","":"ignored"}}"#,
        )
        .unwrap();
        parsed.sanitize();
        assert_eq!(parsed.agent_launch_commands.len(), 1);
        assert_eq!(
            parsed
                .agent_launch_commands
                .get("codex")
                .map(String::as_str),
            Some("codex --yolo")
        );

        let lenient: Config =
            serde_json::from_str(r#"{"font_size": 16.0, "agent_launch_commands": ["not-a-map"]}"#)
                .expect("a mistyped agent_launch_commands must not break the rest of config.json");
        assert!(lenient.agent_launch_commands.is_empty());
        assert_eq!(lenient.font_size, 16.0);
    }

    #[test]
    fn launchers_default_none_round_trip_empty_and_sanitize() {
        let cfg = Config::default();
        assert_eq!(cfg.launchers, None);
        let json = serde_json::to_string(&cfg).unwrap();
        assert!(!json.contains("launchers"));

        let empty = Config {
            launchers: Some(Vec::new()),
            ..Config::default()
        };
        let empty_json = serde_json::to_string(&empty).unwrap();
        assert!(empty_json.contains("\"launchers\":[]"));
        let empty_back: Config = serde_json::from_str(&empty_json).unwrap();
        assert_eq!(empty_back.launchers, Some(Vec::new()));

        let mut dirty: Config = serde_json::from_str(
            r#"{
                "launchers": [
                    {"id": " claude ", "name": "  Claude Code ", "command": " claude ", "agent": " Claude "},
                    {"id": "claude", "name": "", "command": " claude --dangerously-skip-permissions ", "agent": "CLAUDE"},
                    {"id": "", "name": "Herdr", "command": "  herdr  "},
                    {"id": "blank", "name": "Ignored", "command": "   "}
                ]
            }"#,
        )
        .unwrap();
        dirty.sanitize();
        let list = dirty.launchers.as_ref().expect("Some launchers preserved");
        assert_eq!(list.len(), 3);
        assert_eq!(list[0].id, "claude");
        assert_eq!(list[0].name, "Claude Code");
        assert_eq!(list[0].command, "claude");
        assert_eq!(list[0].agent.as_deref(), Some("claude"));
        assert_eq!(list[0].display_name(), "Claude Code");

        assert_eq!(list[1].id, "claude-2");
        assert_eq!(list[1].name, "");
        assert_eq!(list[1].command, "claude --dangerously-skip-permissions");
        assert_eq!(list[1].agent.as_deref(), Some("claude"));
        assert_eq!(
            list[1].display_name(),
            "claude --dangerously-skip-permissions"
        );

        assert_eq!(list[2].id, "herdr");
        assert_eq!(list[2].name, "Herdr");
        assert_eq!(list[2].command, "herdr");
        assert_eq!(list[2].agent, None);

        let lenient: Config = serde_json::from_str(r#"{"font_size": 15.0, "launchers": "bad"}"#)
            .expect("a mistyped launchers field must not break the rest of config.json");
        assert_eq!(lenient.launchers, None);
        assert_eq!(lenient.font_size, 15.0);
    }
}
