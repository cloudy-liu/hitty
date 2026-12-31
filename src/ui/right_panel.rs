use gpui::{AnyElement, Context, Window, div, prelude::*, px, rems};
use gpui_component::button::{Button, ButtonCustomVariant, ButtonVariants as _};
use gpui_component::input::Input;
use gpui_component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, InteractiveElementExt as _, Sizable as _,
    WindowExt as _, h_flex, v_flex,
};
use std::path::PathBuf;

use crate::core::config::{Config, RightPanelTab};
use crate::core::open_in::{
    DetectedApp, OpenInApp, OpenInError, OpenLocation, clean_local_path, detect_installed,
    format_ssh_authority, normalize_ssh_authority, resolve_primary,
};
use crate::daemon::protocol::{NativeSshSpec, PaneProcs, RemoteKind};
use crate::ui::app::{
    CONTENT_INSET, HittyApp, SECONDARY_BAR_HEIGHT, TILE_GLYPH_XS, TILE_SIZE_SM, TILE_SIZE_XS,
    tile_trailing_inset,
};
use crate::ui::home::key_hint;
use crate::ui::i18n::{L10nKey, t, t_fmt};
use crate::ui::open_in_icons;
use crate::ui::rounding::{CARD_RADIUS, HAIRLINE, RoundedCorners as _, segment_corners};
use crate::ui::scrollbar::with_vertical_scrollbar;
use crate::ui::tab_strip::{BUTTON_ICON_SCALE, chord_hint};

pub(crate) const MIN_WIDTH: f32 = 216.;

/// How wide a panel edge is to grab. Both edges a window can drag — the tab
/// sidebar's and this panel's — are the same target, so they are one number.
pub(crate) const RESIZE_HANDLE_WIDTH: f32 = 8.;

/// The panel's type scale, in rems, on the same ladder as the rest of the
/// window.
///
/// This panel used to carry its own run of pixel sizes — 12 for body, 11.5/11
/// under it — which put its *primary* text at the size everything else uses
/// for *secondary* text, so the panel read a step smaller than the sidebar
/// beside it, and stayed that size when `ui_font_size` moved. In rems `TEXT`
/// and `META` are exactly `text_sm()` and `text_xs()`; they are spelled out
/// only because the mono variants have to be derived from them.
///
/// Mono sits a notch under the sans it pairs with: at an equal size its
/// x-height and stems read a size larger, which turns a label and its value
/// into two sizes instead of one line. The notch is a rem fraction rather than
/// a fixed pixel, so the correction scales with the text it is correcting.
const STEP: f32 = 1. / 16.;
pub(crate) const TEXT: f32 = 14. * STEP;
pub(crate) const TEXT_MONO: f32 = TEXT - STEP;
pub(crate) const META: f32 = 12. * STEP;
pub(crate) const META_MONO: f32 = META - STEP;

/// Uppercase section headings. Deliberately below `META` — it matches the tab
/// sidebar's group headings, which are the same thing one panel over.
pub(crate) const HEADING: f32 = 11. * STEP;

// All tabs use this rem scale and follow `ui_font_size`. File names in Files
// and Source Control share the 13px `TEXT_MONO` step for denser lists, even
// though Files uses the interface font. Info body text remains on `TEXT`.

/// File rows and section headings in Files and Source Control share this pitch.
pub(crate) const FILE_ROW_H: f32 = 24.;

/// Rows are laid out inside this inset and then pad themselves back out, so a
/// hovered row's background is wider than its text on both sides.
///
/// The text lands on `CONTENT_INSET` whatever this is — a list subtracts it
/// outside the row and the row adds it back inside — so all this number sets
/// is how far the hover fill bleeds past the text. It lives here rather than
/// in one tab because every tab of this panel is the same list of rows seen
/// from a different angle, and a fill that bleeds 4px under Source Control and
/// 6px under Info is a panel whose rows visibly do not belong to each other.
pub(crate) const ROW_INSET: f32 = 4.;

/// The strip the row and group action buttons live in, revealed by hovering
/// `row`.
///
/// Absolutely positioned and opaque, so it covers the tail of the row's text
/// rather than pushing it aside: hovering a row must not move a single pixel
/// of it, or the list crawls under the pointer.
///
/// It stops the mouse-down by hand instead of calling `occlude()`, which is
/// the obvious way to keep a click off the row underneath and was what made
/// the buttons vanish the moment the pointer reached them. `occlude()` is a
/// *hitbox* behaviour, and gpui inserts hitboxes in prepaint, which never
/// looks at `visibility` — so the strip blocked the mouse even while it was
/// invisible. Blocking cuts the hit test short at the blocking hitbox, and the
/// row's hitbox is behind this one because a parent prepaints before its
/// children; `group_hover` is nothing more than "is the group's hitbox
/// hovered", so the row stopped counting as hovered and the strip hid itself
/// — background, buttons and all — with the pointer sitting right on it. The
/// buttons' own hitboxes came from prepaint and outlived the paint, so they
/// went on answering tooltips for glyphs that were no longer drawn.
///
/// Stopping propagation buys the same "this click is ours, not the row's"
/// without lying to the hit test: children register their handlers after this
/// one and gpui bubbles back to front, so a button still gets its click first.
pub(crate) fn action_strip(row: &gpui::SharedString, backing: u32) -> gpui::Div {
    h_flex()
        .absolute()
        .right(px(ROW_INSET))
        .top_0()
        .bottom_0()
        .items_center()
        .gap(px(1.))
        .bg(gpui::rgb(backing))
        .invisible()
        .group_hover(row.clone(), |s| s.visible())
        .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
}

/// Height of the search strip.
///
/// gpui-component sizes an `Input` border-box, and `.xsmall()` is
/// `input_h(Size::XSmall)` = `h_5()` = 20px: one `LINE_HEIGHT` of `Rems(1.25)`
/// = 20px with `input_py(Size::XSmall)` = 0 above and below. (`.appearance(false)`
/// only drops the background, border and radius; the padding and the height
/// stay.) Thirty leaves that field 5px of slack top and bottom.
///
/// Load-bearing beyond this file: `scm/panel.rs` pins its commit box to the
/// same height with a `const _: () = assert!(…)`, so the two tabs' top strips
/// line up.
pub(crate) const SEARCH_H: f32 = 30.;

#[derive(Default)]
pub(crate) struct RightPanelState {
    pub(crate) outline: crate::ui::outline::OutlineState,
    pub(crate) procs_pane: Option<u64>,
    pub(crate) procs: Option<PaneProcs>,
    pub(crate) procs_loading: bool,
    pub(crate) procs_gen: u64,
    pub(crate) procs_forwards: Option<crate::ui::app::ForwardRoute>,
    pub(crate) scroll: gpui::ScrollHandle,
    pub(crate) tree_scroll: gpui::ScrollHandle,
    /// A path the tree should scroll onto, and how many more renders it may
    /// take to get there. The row is usually not drawn yet when the request is
    /// made — its parents were only just expanded and their listings are still
    /// on their way — so the index has to be recomputed until it appears. The
    /// countdown is what stops a path that never arrives from being compared
    /// against every row forever.
    pub(crate) tree_reveal: Option<(PathBuf, u8)>,
    /// Locally installed external editors detected on a background thread.
    pub(crate) open_in_apps: Vec<DetectedApp>,
    /// Whether the startup background detection has already been scheduled.
    pub(crate) open_in_loaded: bool,
}

const OPEN_IN_BAR_H: f32 = 28.;
const OPEN_IN_ICON_SIZE: f32 = 15.;
const OPEN_IN_CHEVRON_W: f32 = 24.;
const OPEN_IN_CHEVRON_GLYPH: f32 = 11.;

/// Where the "Open in New Tab" shortcut button should spawn a new tab.
#[derive(Clone)]
enum NewTabTarget {
    /// Local or remote-daemon workspace directory spawned via `new_tab_at`.
    WorkspaceCwd(PathBuf),
    /// Native SSH pane preserving both the SSH profile and its remote cwd.
    NativeSsh {
        cwd: PathBuf,
        spec: Box<NativeSshSpec>,
    },
}

/// Working-directory snapshot extracted from the active pane for the Info
/// panel's top action block.
struct InfoCwd {
    /// Home-abbreviated path shown in the panel.
    display: String,
    /// Path copied to the clipboard (native separators on local panes).
    copy_text: String,
    /// Where external editors and the file manager should point.
    location: OpenLocation,
    /// Target for the "Open in New Tab" button when a tab can inherit this cwd.
    new_tab: Option<NewTabTarget>,
}

/// Shared tonal surface fill used by right-panel split controls and message
/// inputs (half of the ramp's first hover rung so idle chrome stays quiet).
pub(crate) fn field_fill(sf: crate::ui::presets::Surface) -> u32 {
    crate::ui::presets::mix(sf.base, sf.hover, 0.5)
}

fn open_in_menu_half(cx: &gpui::App) -> ButtonCustomVariant {
    let sf = cx.global::<crate::ui::presets::Surfaces>().sidebar;
    let clear = gpui::transparent_black();
    ButtonCustomVariant::new(cx)
        .color(clear)
        .foreground(cx.theme().sidebar_foreground)
        .hover(gpui::rgb(sf.hover).into())
        .active(gpui::rgb(sf.hover).into())
}

fn open_in_square_variant(cx: &gpui::App) -> ButtonCustomVariant {
    let sf = cx.global::<crate::ui::presets::Surfaces>().sidebar;
    ButtonCustomVariant::new(cx)
        .color(gpui::rgb(field_fill(sf)).into())
        .foreground(cx.theme().sidebar_foreground)
        .hover(gpui::rgb(sf.hover).into())
        .active(gpui::rgb(sf.pressed).into())
}

fn open_in_square_button(
    id: &'static str,
    icon: Icon,
    tooltip: &'static str,
    cx: &gpui::App,
) -> Button {
    Button::new(id)
        .custom(open_in_square_variant(cx))
        .icon(icon)
        .with_size(px(14. / BUTTON_ICON_SCALE))
        .w(px(OPEN_IN_BAR_H))
        .h(px(OPEN_IN_BAR_H))
        .rounded(CARD_RADIUS)
        .tooltip(tooltip)
}

fn open_in_location_error_label(err: &OpenInError) -> Option<&'static str> {
    match err {
        OpenInError::LocalOnly(_) => Some(t(L10nKey::PanelOpenInLocalOnly)),
        OpenInError::MissingMacosCli(_) => Some(t(L10nKey::PanelOpenInNeedsCli)),
        OpenInError::UnsupportedLocation(_) => Some(t(L10nKey::PanelOpenInUnsupported)),
        OpenInError::NotInstalled(_) | OpenInError::SpawnFailed { .. } => None,
    }
}

fn format_open_in_error(err: &OpenInError) -> String {
    if let Some(label) = open_in_location_error_label(err) {
        return label.to_string();
    }
    match err {
        OpenInError::NotInstalled(app) => open_in_app_name(*app).to_string(),
        OpenInError::SpawnFailed { program, reason } => format!("{}: {reason}", program.display()),
        OpenInError::LocalOnly(_)
        | OpenInError::MissingMacosCli(_)
        | OpenInError::UnsupportedLocation(_) => String::new(),
    }
}

fn open_in_menu_item(
    app: OpenInApp,
    checked: bool,
    supported: bool,
    hint: Option<String>,
    location: OpenLocation,
    app_weak: gpui::WeakEntity<HittyApp>,
) -> PopupMenuItem {
    let mut item = PopupMenuItem::element(move |window, cx| {
        let dark = crate::ui::presets::surface_is_dark(cx.theme().popover);
        let icon = open_in_icons::render(app, px(OPEN_IN_ICON_SIZE), dark, window);
        h_flex()
            .items_center()
            .gap(px(8.))
            .w_full()
            .child(icon)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(open_in_app_name(app)),
            )
            .when_some(hint.clone(), |row, h| {
                row.child(
                    div()
                        .flex_none()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(h),
                )
            })
    })
    .checked(checked)
    .disabled(!supported);
    if supported {
        item = item.on_click(move |_, window, cx| {
            let _ = app_weak.update(cx, |this, cx| {
                this.open_cwd_with_app(app, &location, true, window, cx);
            });
        });
    }
    item
}

fn file_manager_name() -> &'static str {
    if cfg!(target_os = "macos") {
        t(L10nKey::PanelFileManagerMac)
    } else if cfg!(target_os = "windows") {
        t(L10nKey::PanelFileManagerWindows)
    } else {
        t(L10nKey::PanelFileManagerLinux)
    }
}

fn open_in_app_name(app: OpenInApp) -> &'static str {
    app.brand_name().unwrap_or_else(file_manager_name)
}

fn open_in_primary_label(app: OpenInApp) -> String {
    t_fmt(L10nKey::PanelOpenInApp, &[("app", open_in_app_name(app))])
}

/// How many renders a reveal waits for its row to show up. Generous: it costs
/// one path comparison per row, and a cold directory listing over SSH can take
/// a moment.
pub(crate) const TREE_REVEAL_RENDERS: u8 = 60;

const PROCS_POLL: std::time::Duration = std::time::Duration::from_millis(2000);

/// What a session row draws in its value column.
///
/// Every row used to be a `(&str, String)` pair rendered identically, and the
/// column paid for it twice: `changes` came out as an inert mono `+0 −0` —
/// the same fact the sidebar draws in green and red and opens the diff overlay
/// from — and the agent's state came out as a word where the sidebar has a
/// coloured dot. A row carries its own shape now, so one pane's facts read the
/// same whichever surface is showing them.
enum InfoValue {
    /// Mono text, truncated from the tail.
    Text(String),
    /// `+N −M` in the sidebar's two colours, and a click into the diff
    /// overlay when the setting that governs the sidebar's counts allows it.
    Diff {
        added: u32,
        removed: u32,
        open: Option<(crate::ui::host_ops::HostId, PathBuf)>,
    },
}

/// One label/value line of the Session section.
struct InfoRow {
    label: &'static str,
    value: InfoValue,
    /// What this row's copy tile puts on the clipboard, where copying it is
    /// plausibly what someone wants — a host, a branch. `None` on the rows
    /// where it is not ("zsh"), because a hover affordance that appears on
    /// every row teaches nothing about which rows can do something.
    copy: Option<String>,
}

impl InfoRow {
    fn text(label: &'static str, value: String) -> Self {
        Self {
            label,
            value: InfoValue::Text(value),
            copy: None,
        }
    }

    fn copyable(mut self) -> Self {
        self.copy = match &self.value {
            InfoValue::Text(v) => Some(v.clone()),
            _ => None,
        };
        self
    }

    /// Whether the row does anything if you click or hover it. It is what
    /// decides the hover fill, so the fill never promises an action the row
    /// does not have.
    fn interactive(&self) -> bool {
        self.copy.is_some() || matches!(self.value, InfoValue::Diff { open: Some(_), .. })
    }
}

/// Widest of the labels actually on screen, so the values line up without a
/// fixed width guessing at them.
///
/// A hardcoded 46px fitted "cwd" and "shell" and nothing else: English
/// "changes" wrapped mid-word to "change / s", and in Chinese and Japanese
/// almost every label wrapped — ja "作業ディレクトリ" is eight glyphs. The
/// clamp keeps the longest of those from eating the panel; anything past it
/// runs into the gap rather than folding, which `whitespace_nowrap` on the
/// label guarantees.
fn info_label_column(rows: &[InfoRow], window: &mut Window, cx: &gpui::App) -> gpui::Pixels {
    // Shaping needs real pixels, so this is the one place the rem has to be
    // resolved by hand. Both bounds were measured against a 12px label, so
    // they are carried as multiples of it rather than as pixels — otherwise
    // raising `ui_font_size` grows the labels into a clamp fitted to a
    // smaller face, and every one of them wraps.
    let label_px = TEXT * window.rem_size().as_f32();
    let min = 46. / 12. * label_px;
    let max = 108. / 12. * label_px;
    let font = gpui::Font {
        family: cx.theme().font_family.clone(),
        features: Default::default(),
        fallbacks: None,
        weight: Default::default(),
        style: Default::default(),
    };
    let widest = rows
        .iter()
        .map(|row| {
            let k = row.label;
            window
                .text_system()
                .shape_line(
                    gpui::SharedString::from(k),
                    px(label_px),
                    &[gpui::TextRun {
                        len: k.len(),
                        font: font.clone(),
                        color: gpui::Hsla::default(),
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    }],
                    None,
                )
                .width
                .as_f32()
        })
        .fold(min, f32::max);
    px(widest.clamp(min, max).ceil())
}

impl HittyApp {
    pub(crate) fn right_panel_open(&self, _cx: &gpui::App) -> bool {
        self.right_panel_visible && !self.tabs.is_empty()
    }

    /// What the sidebar has reserved, from this panel's point of view.
    pub(crate) fn sidebar_floor(&self, cx: &gpui::App) -> f32 {
        if self.sidebar_open(cx) {
            crate::ui::tab_sidebar::MIN_SIDEBAR_WIDTH
        } else {
            0.
        }
    }

    pub(crate) fn right_panel_max_px(&self, window: &Window, cx: &gpui::App) -> f32 {
        crate::ui::app::side_panel_max(
            window.viewport_size().width.as_f32(),
            MIN_WIDTH,
            self.sidebar_floor(cx) + self.document_floor(cx),
        )
    }

    pub(crate) fn right_panel_px(&self, window: &Window, cx: &gpui::App) -> f32 {
        self.right_panel_width
            .get()
            .clamp(MIN_WIDTH, self.right_panel_max_px(window, cx))
    }

    pub(crate) fn toggle_right_panel(&mut self, cx: &mut Context<Self>) {
        let next = !self.right_panel_visible;
        self.right_panel_visible = next;
        self.update_config(cx, |cfg| cfg.right_panel_visible = next);
        cx.notify();
    }

    /// The mode the right panel is showing.
    ///
    /// Usually the reader's own [`HittyApp::right_panel_tab`] — but while a
    /// Markdown preview is in front of them the Outline has the panel for that
    /// document, and this is the single answer the panel body, its mode tiles
    /// and every "is the file tree on screen?" check agree on.
    pub(crate) fn right_panel_shown_tab(&self) -> RightPanelTab {
        if self.right_panel.outline.follow_showing {
            RightPanelTab::Outline
        } else {
            self.right_panel_tab
        }
    }

    pub(crate) fn set_right_panel_tab(&mut self, tab: RightPanelTab, cx: &mut Context<Self>) {
        self.decline_outline_follow(cx);
        self.right_panel_tab = tab;
        self.right_panel_visible = true;
        self.update_config(cx, |cfg| {
            cfg.right_panel_tab = tab;
            cfg.right_panel_visible = true;
        });
        cx.notify();
    }

    pub(crate) fn render_right_panel(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let panel_open = self.right_panel_open(cx);
        if let Some(open) = self.sftp_panel.open_pane_id
            && (!panel_open || self.remote_files_pane(window, cx).map(|(id, _)| id) != Some(open))
        {
            self.sftp_close_browser(cx);
        }
        if !panel_open {
            return None;
        }
        let width = self.right_panel_px(window, cx);
        let tab = self.right_panel_shown_tab();

        let body = match tab {
            RightPanelTab::Info => self.render_panel_info(window, cx),
            RightPanelTab::Outline => self.render_panel_outline(window, cx),
            RightPanelTab::Scm => self.render_panel_scm(window, cx),
            RightPanelTab::Files => self.render_panel_files(window, cx),
        };
        let (backing, handle) = self.right_panel_resize(cx);

        Some(
            v_flex()
                .id("right-panel")
                .debug_selector(|| "right-panel".into())
                .relative()
                .flex_none()
                .w(px(width))
                .h_full()
                .child(backing)
                .bg(crate::ui::theme::workspace_surface_color(cx))
                .border_l_1()
                .border_color(cx.theme().sidebar_border)
                .children(cfg!(target_os = "macos").then(|| {
                    let row = h_flex()
                        .id("right-panel-titlebar-drag")
                        .flex_none()
                        .h(px(crate::ui::app::TITLE_BAR_HEIGHT))
                        .border_b_1()
                        .border_color(cx.theme().transparent);
                    crate::ui::app::window_move_gesture(
                        row,
                        "right-panel-titlebar-drag",
                        window,
                        cx,
                    )
                    .on_double_click(|_, window, _| window.titlebar_double_click())
                    .items_center()
                    .gap(px(2.))
                    .pl(px(tile_trailing_inset()))
                    .child(div().flex_1())
                    .child(self.window_chrome(window, cx))
                }))
                .child(body)
                .children(self.sftp_transfers_footer(cx))
                .child(handle)
                .into_any_element(),
        )
    }

    fn right_panel_resize(&self, cx: &mut Context<Self>) -> (AnyElement, AnyElement) {
        use gpui::{Bounds, MouseButton, MouseMoveEvent, MouseUpEvent, Pixels, canvas};
        use std::cell::Cell as StdCell;
        use std::rc::Rc;

        let container: Rc<StdCell<Option<Bounds<Pixels>>>> = Rc::new(StdCell::new(None));
        // Read while there is still a `cx` to read it from: the drag handler
        // below only ever sees a `Window`, and the cap it clamps against has to
        // be the same one the layout applies or the panel springs back from
        // wherever it was dropped.
        let others_floor = self.sidebar_floor(cx) + self.document_floor(cx);
        let backing = canvas(
            {
                let container = container.clone();
                move |bounds, _window, _cx| container.set(Some(bounds))
            },
            {
                let container = container.clone();
                let width_cell = self.right_panel_width.clone();
                let dragging = self.right_panel_dragging.clone();
                move |_bounds, _state, window, _cx| {
                    window.on_mouse_event({
                        let container = container.clone();
                        let width_cell = width_cell.clone();
                        let dragging = dragging.clone();
                        move |ev: &MouseMoveEvent, _phase, window, _cx| {
                            if !dragging.get() {
                                return;
                            }
                            let Some(b) = container.get() else {
                                return;
                            };
                            let right = b.origin.x + b.size.width;
                            let raw = (right - ev.position.x).as_f32();
                            let max = crate::ui::app::side_panel_max(
                                window.viewport_size().width.as_f32(),
                                MIN_WIDTH,
                                others_floor,
                            );
                            width_cell.set(raw.clamp(MIN_WIDTH, max));
                            window.refresh();
                        }
                    });
                    window.on_mouse_event({
                        let width_cell = width_cell.clone();
                        let dragging = dragging.clone();
                        move |_ev: &MouseUpEvent, _phase, window, cx| {
                            if !dragging.get() {
                                return;
                            }
                            dragging.set(false);
                            let w = width_cell.get();
                            let cfg = cx.global_mut::<Config>();
                            if cfg.right_panel_width != w {
                                cfg.right_panel_width = w;
                                cfg.save();
                            }
                            window.refresh();
                        }
                    });
                }
            },
        )
        .absolute()
        .size_full()
        .into_any_element();

        let active = self.right_panel_dragging.get();
        let handle = div()
            .group("right-panel-resize")
            .occlude()
            .absolute()
            .top_0()
            .left(px(-(RESIZE_HANDLE_WIDTH / 2.)))
            .w(px(RESIZE_HANDLE_WIDTH))
            .h_full()
            .flex()
            .items_center()
            .justify_center()
            .cursor_col_resize()
            .child(
                div()
                    .w(px(1.))
                    .h_full()
                    .when(active, |d| d.bg(cx.theme().drag_border))
                    .group_hover("right-panel-resize", |s| s.bg(cx.theme().drag_border)),
            )
            .on_mouse_down(MouseButton::Left, {
                let dragging = self.right_panel_dragging.clone();
                move |_ev, window, _cx| {
                    dragging.set(true);
                    window.refresh();
                }
            })
            .into_any_element();

        (backing, handle)
    }

    pub(crate) fn panel_title(
        &self,
        _text: &str,
        _count: Option<String>,
        trailing: Option<AnyElement>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let modes = crate::ui::app::window_move_gesture(
            h_flex().id("panel-title"),
            "panel-title-drag",
            window,
            cx,
        )
        .flex_none()
        .h(px(SECONDARY_BAR_HEIGHT))
        .items_center()
        .justify_center()
        .gap(px(6.))
        .children(self.right_panel_tabs(TILE_SIZE_SM, cx));
        v_flex()
            .flex_none()
            .child(modes)
            .when_some(trailing, |row, actions| {
                row.child(h_flex().justify_end().px(px(CONTENT_INSET)).child(actions))
            })
            .into_any_element()
    }

    pub(crate) fn panel_search(
        &self,
        input: &gpui::Entity<gpui_component::input::InputState>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        h_flex()
            .flex_none()
            .items_center()
            // 8 here plus the `.xsmall()` field's own 4px of leading padding
            // is 12px of daylight between the glyph and the first character.
            .gap(px(8.))
            .h(px(SEARCH_H))
            .px(px(CONTENT_INSET))
            .child(
                Icon::new(IconName::Search)
                    .small()
                    .text_color(cx.theme().muted_foreground),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    // A filter with no way out of it but selecting the text
                    // and deleting it is a filter people leave on and then
                    // wonder where their files went. The button only exists
                    // while there is something to clear, so an empty field
                    // still reads as one line of chrome.
                    .child(Input::new(input).appearance(false).xsmall().cleanable(true)),
            )
            .into_any_element()
    }

    pub(crate) fn panel_scroll(&self, inner: AnyElement, title: AnyElement) -> AnyElement {
        let body = div()
            .id("right-panel-body")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.right_panel.scroll)
            .child(inner);
        v_flex()
            .flex_1()
            .min_h_0()
            .child(title)
            .child(with_vertical_scrollbar(
                "right-panel-body-scrollbar",
                body,
                &self.right_panel.scroll,
            ))
            .into_any_element()
    }

    pub(crate) fn panel_empty(
        &self,
        text: &str,
        hint: Option<&str>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        v_flex()
            .px(px(CONTENT_INSET))
            .py(px(4.))
            .gap(px(3.))
            .text_size(rems(TEXT))
            .text_color(muted)
            .child(text.to_string())
            .children(hint.map(|h| {
                div()
                    .text_size(rems(META))
                    .text_color(muted.opacity(0.75))
                    .child(h.to_string())
            }))
            .into_any_element()
    }

    pub(crate) fn refresh_open_in_apps(&mut self, cx: &mut Context<Self>) {
        if self.right_panel.open_in_loaded {
            return;
        }
        self.right_panel.open_in_loaded = true;
        cx.spawn(async move |this, cx| {
            let detected = cx
                .background_executor()
                .spawn(async move { detect_installed() })
                .await;
            let _ = this.update(cx, |app, cx| {
                app.right_panel.open_in_apps = detected;
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn open_active_cwd(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(cwd) = self.active_info_cwd(window, cx) else {
            return;
        };
        let preferred = cx
            .global::<Config>()
            .open_in_editor
            .as_deref()
            .and_then(OpenInApp::from_id);
        let primary = resolve_primary(&self.right_panel.open_in_apps, preferred, &cwd.location);
        match primary {
            Some(app) => self.open_cwd_with_app(app, &cwd.location, false, window, cx),
            None => window.push_notification(t(L10nKey::PanelOpenInNoRemoteEditor), cx),
        }
    }

    fn open_cwd_with_app(
        &mut self,
        app: OpenInApp,
        location: &OpenLocation,
        remember: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if remember {
            let id = app.id().to_string();
            self.update_config(cx, |cfg| {
                cfg.open_in_editor = Some(id);
            });
        }
        if let Err(err) =
            crate::core::open_in::launch(app, &self.right_panel.open_in_apps, location)
        {
            let msg = format_open_in_error(&err);
            log::warn!("open_in {app:?} failed: {err:?}");
            window.push_notification(t_fmt(L10nKey::PanelOpenInFailed, &[("error", &msg)]), cx);
        }
    }

    fn open_cwd_in_new_tab(
        &mut self,
        target: NewTabTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match target {
            NewTabTarget::WorkspaceCwd(path) => self.new_tab_at(path, window, cx),
            NewTabTarget::NativeSsh { cwd, spec } => {
                self.open_native_ssh_tab_at(Some(cwd), spec, window, cx)
            }
        }
    }

    fn active_info_cwd(&self, window: &Window, cx: &gpui::App) -> Option<InfoCwd> {
        let leaf = self.tabs.get(self.active)?.detail_pane(window, cx)?;
        let view = leaf.read(cx);
        let cwd = view.effective_cwd()?;
        let home = view.display_home(cx);

        if view.paths_are_local() {
            let cleaned = clean_local_path(&cwd);
            let display = compact_path(&cleaned, home.as_deref());
            let copy_text = crate::ui::path_display::native_separators(&cleaned)
                .display()
                .to_string();
            return Some(InfoCwd {
                display,
                copy_text,
                location: OpenLocation::Local(cleaned.clone()),
                new_tab: Some(NewTabTarget::WorkspaceCwd(cleaned)),
            });
        }

        let raw_path = cwd.display().to_string();
        let compact = compact_path(&cwd, home.as_deref());
        let ssh_spec = view.ssh_spec();
        let remote = view.remote_context();

        let (label_prefix, location, new_tab) = if let Some(spec) = ssh_spec {
            let authority = format_ssh_authority(&spec.user, &spec.host, spec.port);
            let location = match authority {
                Some(authority) => OpenLocation::RemoteSsh {
                    authority,
                    path: raw_path.clone(),
                },
                None => OpenLocation::RemoteUnsupported {
                    path: raw_path.clone(),
                },
            };
            (
                Some(spec.host.clone()),
                location,
                Some(NewTabTarget::NativeSsh {
                    cwd: cwd.clone(),
                    spec,
                }),
            )
        } else if let Some(ctx) = remote {
            let (label_prefix, location) = match ctx.kind {
                RemoteKind::Ssh | RemoteKind::NativeSsh => {
                    let display = ctx.display_target();
                    let authority = normalize_ssh_authority(&display);
                    let loc = match &authority {
                        Some(authority) => OpenLocation::RemoteSsh {
                            authority: authority.clone(),
                            path: raw_path.clone(),
                        },
                        None => OpenLocation::RemoteUnsupported {
                            path: raw_path.clone(),
                        },
                    };
                    (authority, loc)
                }
                RemoteKind::Wsl => {
                    let distro = ctx.target.trim().to_string();
                    if distro.is_empty() {
                        (
                            None,
                            OpenLocation::RemoteUnsupported {
                                path: raw_path.clone(),
                            },
                        )
                    } else {
                        (
                            Some(distro.clone()),
                            OpenLocation::Wsl {
                                distro,
                                path: raw_path.clone(),
                            },
                        )
                    }
                }
            };
            (
                label_prefix,
                location,
                // In-shell `ssh` / `wsl` sessions run inside a local shell;
                // opening a local tab with the inner remote path would fail.
                None,
            )
        } else {
            // Pane hosted on a remote workspace daemon without native SSH.
            (
                None,
                OpenLocation::RemoteUnsupported {
                    path: raw_path.clone(),
                },
                Some(NewTabTarget::WorkspaceCwd(cwd)),
            )
        };

        let display = match label_prefix.filter(|p| !p.is_empty()) {
            Some(prefix) => format!("{prefix}:{compact}"),
            None => compact,
        };
        Some(InfoCwd {
            display,
            copy_text: raw_path,
            location,
            new_tab,
        })
    }

    fn render_working_directory_section(
        &self,
        cwd: InfoCwd,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let sf = cx.global::<crate::ui::presets::Surfaces>().sidebar;
        let dark = crate::ui::presets::surface_is_dark(gpui::rgb(sf.base).into());
        let mono = cx.theme().mono_font_family.clone();
        let is_remote = cwd.location.is_remote();
        let preferred = cx
            .global::<Config>()
            .open_in_editor
            .as_deref()
            .and_then(OpenInApp::from_id);
        let primary = resolve_primary(&self.right_panel.open_in_apps, preferred, &cwd.location);
        let (head, leaf) = split_path_leaf(&cwd.display);

        let copy_text = cwd.copy_text.clone();
        let path_tip = cwd.copy_text.clone();
        let path_row = h_flex()
            .id("panel-info-cwd-row")
            .items_center()
            .gap(px(4.))
            .px(px(ROW_INSET))
            .py(px(2.))
            .rounded(px(5.))
            .hover(|s| s.bg(gpui::rgb(sf.hover)))
            .tooltip(move |window, cx| {
                gpui_component::tooltip::Tooltip::new(path_tip.clone()).build(window, cx)
            })
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .text_size(rems(TEXT_MONO))
                    .font_family(mono)
                    .text_color(cx.theme().foreground)
                    .child(div().min_w_0().flex_shrink(999.).truncate().child(head))
                    .child(div().min_w_0().flex_shrink(1.).truncate().child(leaf)),
            )
            .child(
                self.info_tile(
                    "panel-info-cwd-copy",
                    IconName::Copy,
                    t(L10nKey::FileTreeContextCopyPath),
                    cx,
                )
                .on_click(move |_, _window, cx| {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(copy_text.clone()));
                }),
            );

        let primary_label = primary
            .map(open_in_primary_label)
            .unwrap_or_else(|| t(L10nKey::PanelOpenInNoRemoteEditor).to_string());
        let primary_icon =
            primary.map(|app| open_in_icons::render(app, px(OPEN_IN_ICON_SIZE), dark, window));
        let primary_location = cwd.location.clone();
        let primary_live = primary.is_some();
        let primary_tip = primary_label.clone();

        let main_half = h_flex()
            .id("panel-info-open-primary")
            .debug_selector(|| "panel-info-open-primary".into())
            .flex_1()
            .min_w_0()
            .h_full()
            .items_center()
            .gap(px(7.))
            .px(px(8.))
            .rounded_corners(segment_corners(0, 2, CARD_RADIUS, HAIRLINE))
            .when(primary_live, |this| {
                this.cursor_pointer()
                    .hover(|s| s.bg(gpui::rgb(sf.hover)))
                    .tooltip(chord_hint(&primary_tip, "OpenWorkingDirectory", cx))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if let Some(app) = primary {
                            this.open_cwd_with_app(app, &primary_location, false, window, cx);
                        }
                    }))
            })
            .children(primary_icon)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(rems(META))
                    .text_color(if primary_live {
                        cx.theme().foreground
                    } else {
                        cx.theme().muted_foreground
                    })
                    .child(primary_label),
            );

        let menu_apps = self.right_panel.open_in_apps.clone();
        let menu_empty = is_remote && menu_apps.is_empty();
        let menu_location = cwd.location.clone();
        let shortcut_hint = key_hint("OpenWorkingDirectory", cx);
        let app_weak = cx.entity().downgrade();
        let chevron_button = Button::new("panel-info-open-menu")
            .custom(open_in_menu_half(cx))
            .icon(Icon::new(IconName::ChevronDown))
            .with_size(px(OPEN_IN_CHEVRON_GLYPH / BUTTON_ICON_SCALE))
            .w(px(OPEN_IN_CHEVRON_W))
            .h_full()
            .rounded_corners(segment_corners(1, 2, CARD_RADIUS, HAIRLINE))
            .disabled(menu_empty)
            .tooltip(t(L10nKey::PanelOpenInChoose));
        let chevron_half: AnyElement = if menu_empty {
            chevron_button.into_any_element()
        } else {
            chevron_button
                .dropdown_menu_with_anchor(gpui::Anchor::TopRight, move |menu, _window, _cx| {
                    let mut menu = menu.min_w(px(210.));
                    for detected in &menu_apps {
                        let app = detected.app;
                        let error = detected.location_error(&menu_location);
                        let supported = error.is_none();
                        let checked = primary == Some(app);
                        let hint = if checked {
                            shortcut_hint.clone()
                        } else if is_remote {
                            match &error {
                                None => app.location_hint(&menu_location).map(str::to_string),
                                Some(err) => open_in_location_error_label(err).map(str::to_string),
                            }
                        } else {
                            None
                        };
                        menu = menu.item(open_in_menu_item(
                            app,
                            checked,
                            supported,
                            hint,
                            menu_location.clone(),
                            app_weak.clone(),
                        ));
                    }
                    if !is_remote {
                        if !menu_apps.is_empty() {
                            menu = menu.separator();
                        }
                        let checked = primary == Some(OpenInApp::FileManager);
                        let hint = checked.then(|| shortcut_hint.clone()).flatten();
                        menu = menu.item(open_in_menu_item(
                            OpenInApp::FileManager,
                            checked,
                            true,
                            hint,
                            menu_location.clone(),
                            app_weak.clone(),
                        ));
                    }
                    menu
                })
                .into_any_element()
        };

        let split = h_flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .h(px(OPEN_IN_BAR_H))
            .rounded(CARD_RADIUS)
            .bg(gpui::rgb(field_fill(sf)))
            .child(main_half)
            .child(
                div()
                    .flex_none()
                    .w(HAIRLINE)
                    .h_full()
                    .bg(gpui::rgb(sf.base)),
            )
            .child(chevron_half);

        let folder_button = (!is_remote).then(|| {
            let loc = cwd.location.clone();
            div().flex_none().child(
                open_in_square_button(
                    "panel-info-open-folder",
                    Icon::new(IconName::FolderOpen),
                    reveal_label(),
                    cx,
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_cwd_with_app(OpenInApp::FileManager, &loc, false, window, cx);
                })),
            )
        });

        let new_tab_button = cwd.new_tab.map(|target| {
            div().flex_none().child(
                open_in_square_button(
                    "panel-info-open-new-tab",
                    Icon::empty().path("icons/terminal.svg"),
                    t(L10nKey::PanelOpenInNewTab),
                    cx,
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_cwd_in_new_tab(target.clone(), window, cx);
                })),
            )
        });

        let action_bar = h_flex()
            .items_center()
            .gap(px(4.))
            .px(px(CONTENT_INSET))
            .pt(px(4.))
            .pb(px(4.))
            .child(split)
            .children(folder_button)
            .children(new_tab_button);

        v_flex()
            .child(self.panel_subtitle(t(L10nKey::PanelWorkingDirectorySubtitle), false, None, cx))
            .child(v_flex().px(px(CONTENT_INSET - ROW_INSET)).child(path_row))
            .child(action_bar)
            .into_any_element()
    }

    fn render_panel_info(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if !cfg!(test) {
            self.refresh_open_in_apps(cx);
        }
        let title = self.panel_title(t(L10nKey::PanelInfoTitle), None, None, window, cx);
        let cwd_info = self.active_info_cwd(window, cx);
        let mut rows: Vec<InfoRow> = Vec::new();
        let mut pane_id: Option<u64> = None;
        let mut forwards_pane: Option<u64> = None;
        // Whether the ports below are this machine's. They are listed by the
        // daemon that owns the pane, so what decides it is which machine that
        // daemon runs on — not whether the shell has since ssh'd somewhere,
        // which would hide the browser tile on a `ssh -L` pane whose forwarded
        // listener is on this machine and reachable.
        let mut local_pane = false;
        // Where the `changes` row's counts lead. Same source as the sidebar's,
        // and gated on the same setting, so turning the preview off turns it
        // off in both places rather than in one of them.
        let mut diff_target: Option<(crate::ui::host_ops::HostId, PathBuf)> = None;
        let mut git: Option<crate::terminal::git_status::GitStatus> = None;
        // The leaf the CONVERSATION section reads its turns off — the same one
        // every row above describes.
        let mut detail_pane = None;

        if let Some(tab) = self.tabs.get(self.active) {
            if let Some(leaf) = tab.detail_pane(window, cx) {
                let view = leaf.read(cx);
                pane_id = Some(view.pane_id);
                local_pane = view.host_id().is_local();
                diff_target = crate::ui::tab_sidebar::diff_click_cwd(
                    cx.global::<Config>(),
                    view.git_status_cwd()
                        .map(|cwd| (view.git_host_id(), cwd.to_path_buf())),
                );
                let shell = match view.shell_spec().map(|s| s.program.clone()) {
                    Some(program) => crate::core::shells::default_shell_name(Some(&program)),
                    None => self.default_shell_label(cx),
                };
                rows.push(InfoRow::text(t(L10nKey::PanelShell), shell));
                if let Some(ssh) = view.ssh_spec() {
                    rows.push(InfoRow::text(t(L10nKey::PanelSsh), ssh.host).copyable());
                    let connection = if ssh.managed.is_some() {
                        Some("Hitty Server")
                    } else if matches!(
                        view.ssh_phase(),
                        Some(crate::daemon::protocol::SshPhase::Connected)
                    ) {
                        Some(t(L10nKey::PanelSshShell))
                    } else {
                        None
                    };
                    if let Some(connection) = connection {
                        rows.push(InfoRow::text(
                            t(L10nKey::PanelSshConnection),
                            connection.to_string(),
                        ));
                    }
                }
                let connected_ssh = view
                    .remote_context()
                    .is_some_and(|c| c.kind == crate::daemon::protocol::RemoteKind::NativeSsh)
                    && matches!(
                        view.ssh_phase(),
                        Some(crate::daemon::protocol::SshPhase::Connected)
                    );
                if connected_ssh || view.workspace().is_some() {
                    forwards_pane = Some(view.pane_id);
                }
                git = view.git_status(cx);
                detail_pane = Some(leaf);
            }
            // Read off the same pane the rows above describe, rather than off
            // `Tab::git_status`, which resolves a split tab to its *first* leaf
            // while `detail_pane` resolves it to the *last focused* one. The
            // two agreed while the row was inert text; now that the counts open
            // a diff, disagreeing means a click that opens a repository other
            // than the one whose numbers were clicked.
            if let Some(git) = git {
                rows.push(InfoRow::text(t(L10nKey::PanelBranch), git.branch.clone()).copyable());
                rows.push(InfoRow {
                    label: t(L10nKey::PanelChangesRow),
                    value: InfoValue::Diff {
                        added: git.added,
                        removed: git.removed,
                        // A clean tree has no diff to open, so the row keeps
                        // its place in the table but stops being a button.
                        open: (git.added > 0 || git.removed > 0)
                            .then_some(diff_target.clone())
                            .flatten(),
                    },
                    copy: None,
                });
            }
        }

        if cwd_info.is_none() && rows.is_empty() {
            return self.panel_scroll(
                self.panel_empty(
                    t(L10nKey::PanelNoSession),
                    Some(t(L10nKey::PanelNoSessionHint)),
                    cx,
                ),
                title,
            );
        }

        let route = forwards_pane.map(|id| self.forward_route(id, cx));
        self.sync_procs(pane_id, route, cx);

        let has_cwd = cwd_info.is_some();
        let cwd_section =
            cwd_info.map(|cwd| self.render_working_directory_section(cwd, window, cx));

        let label_w = info_label_column(&rows, window, cx);
        // Rows pad themselves back out to `CONTENT_INSET`, so their hover fill
        // bleeds past the text on both sides — the geometry the Source Control
        // tab's rows are on, one tab over.
        let mut list = v_flex().px(px(CONTENT_INSET - ROW_INSET)).py(px(2.));
        for (i, row) in rows.into_iter().enumerate() {
            list = list.child(self.info_row(i, row, label_w, cx));
        }

        let inner = v_flex()
            .children(cwd_section)
            .child(self.panel_subtitle(t(L10nKey::PanelSessionSubtitle), has_cwd, None, cx))
            .child(list)
            .children(self.turns_section(detail_pane.as_ref(), true, cx))
            .children(self.procs_section(pane_id, cx))
            .children(self.ports_section(pane_id, local_pane, cx))
            .children(self.forwards_section(forwards_pane, cx))
            .into_any_element();
        self.panel_scroll(inner, title)
    }

    /// One label/value line, with whatever it can do revealed on hover.
    ///
    /// The two cwd buttons used to sit in a strip of their own under the whole
    /// table, unlabelled, four rows below the path they acted on and closer to
    /// the Processes heading than to it — "copy" and "open" with no stated
    /// object. Hanging them off the row they belong to is what makes them
    /// answerable, and it buys the panel the hover feedback it had none of.
    fn info_row(
        &self,
        i: usize,
        row: InfoRow,
        label_w: gpui::Pixels,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let sf = cx.global::<crate::ui::presets::Surfaces>().sidebar;
        let mono = cx.theme().mono_font_family.clone();
        let id = gpui::SharedString::from(format!("panel-info-row-{i}"));
        let interactive = row.interactive();
        let tiles_wide = usize::from(row.copy.is_some());
        let copy_label = t(L10nKey::CmdCopy);

        let value = match row.value {
            InfoValue::Text(v) => div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(rems(TEXT_MONO))
                .font_family(mono.clone())
                .text_color(cx.theme().foreground)
                .child(v)
                .into_any_element(),
            InfoValue::Diff {
                added,
                removed,
                open,
            } => {
                let clean = added == 0 && removed == 0;
                // Sized to the two numbers, not to the row: `flex_1` here made
                // the whole rest of the line a button, so a click on the empty
                // half of the row opened the overlay and a pointer crossing it
                // underlined counts it was nowhere near. The slack belongs to
                // the value slot around this, which is what holds it.
                let counts = h_flex()
                    .flex_none()
                    .items_baseline()
                    .gap(px(6.))
                    .text_size(rems(TEXT_MONO))
                    .font_family(mono.clone())
                    // A clean tree said "+0 −0", which is two numbers to read
                    // before learning there was nothing to read. The dash is
                    // the table convention for an empty cell, and it needs no
                    // translating.
                    .when(clean, |this| {
                        this.child(
                            div()
                                .text_color(cx.theme().muted_foreground)
                                .child("—".to_string()),
                        )
                    })
                    .when(added > 0, |this| {
                        this.child(
                            div()
                                .text_color(cx.theme().success)
                                .child(format!("+{added}")),
                        )
                    })
                    .when(removed > 0, |this| {
                        this.child(
                            div()
                                .text_color(cx.theme().danger)
                                .child(format!("−{removed}")),
                        )
                    });
                match open {
                    // The row's hover fill says the line reacts; the underline
                    // says where the button inside it starts — the same pair
                    // the sidebar's counts wear.
                    Some((host, cwd)) => counts
                        .id(("panel-info-diff", i))
                        .cursor_pointer()
                        .hover(|s| s.underline())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.toggle_diff_overlay(host, cwd.clone(), window, cx);
                        }))
                        .into_any_element(),
                    None => counts.into_any_element(),
                }
            }
        };

        // The strip is opaque and pinned to the row's right edge, so whatever
        // sits under it is unreadable for as long as the pointer is on the row
        // — and on the working-directory row what sits there is the leaf, the
        // one segment the head-first elision exists to keep. Hold that much
        // width back from the value for good rather than only while hovered:
        // taking it on hover would re-elide the path under the pointer, which
        // is the pixel-shifting the strip is absolutely positioned to avoid.
        let value = h_flex()
            .flex_1()
            .min_w_0()
            .items_baseline()
            .when(tiles_wide > 0, |this| {
                this.pr(px(tiles_wide as f32 * (TILE_SIZE_XS + 1.) + 4.))
            })
            .child(value);

        // A row with nothing to copy gets no strip at all, rather than an empty
        // one carrying a hover subscription for a button that does not exist.
        let actions = row.copy.map(|text| {
            action_strip(&id, sf.hover).child(
                self.info_tile(("panel-info-copy", i), IconName::Copy, copy_label, cx)
                    .on_click(move |_, _window, cx| {
                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.clone()));
                    }),
            )
        });

        h_flex()
            .id(id.clone())
            .group(id)
            .relative()
            .items_baseline()
            .gap(px(9.))
            .px(px(ROW_INSET))
            .py(px(2.))
            .rounded(px(5.))
            .text_size(rems(TEXT))
            // Only rows that can do something light up, so the fill is never a
            // promise the row cannot keep.
            .when(interactive, |this| {
                this.hover(|s| s.bg(gpui::rgb(sf.hover)))
            })
            .child(
                div()
                    .flex_none()
                    .w(label_w)
                    .whitespace_nowrap()
                    .text_color(cx.theme().muted_foreground)
                    .child(row.label),
            )
            .child(value)
            .children(actions)
            .into_any_element()
    }

    /// The tile an Info row's hover strip is made of — the [`TILE_SIZE_XS`]
    /// box the Source Control rows use, because three `TILE_SIZE_SM` squares
    /// would eat a quarter of the width a path has to live in.
    fn info_tile(
        &self,
        id: impl Into<gpui::ElementId>,
        icon: IconName,
        tooltip: &'static str,
        cx: &mut Context<Self>,
    ) -> Button {
        crate::ui::tab_strip::chrome_tile_sized(
            Button::new(id).icon(Icon::new(icon)),
            TILE_SIZE_XS,
            TILE_GLYPH_XS,
            false,
            cx,
        )
        .rounded(px(4.))
        .tooltip(tooltip)
    }

    pub(crate) fn panel_subtitle(
        &self,
        text: &str,
        divider: bool,
        trailing: Option<AnyElement>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        h_flex()
            .when(divider, |d| {
                d.mt(px(6.)).border_t_1().border_color(cx.theme().border)
            })
            .items_center()
            .justify_between()
            .pl(px(CONTENT_INSET))
            .pr(px(if trailing.is_some() {
                CONTENT_INSET - crate::ui::app::TILE_PAD
            } else {
                CONTENT_INSET
            }))
            .pt(px(match (divider, trailing.is_some()) {
                (true, false) => 12.,
                (true, true) => 8.,
                (false, false) => 10.,
                (false, true) => 6.,
            }))
            .pb(px(if trailing.is_some() { 0. } else { 4. }))
            .child(
                // A group header sits below the panel's own title in the
                // hierarchy, so it sits below it in the ramp too: the smallest
                // step, carried by weight and caps rather than by size.
                div()
                    .text_size(rems(HEADING))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(cx.theme().muted_foreground)
                    .child(text.to_uppercase()),
            )
            .when_some(trailing, |this, t| this.child(t))
            .into_any_element()
    }

    /// The agent's conversation, one row per turn, each a way back to where
    /// that turn started in the scrollback — when there is one to go back to.
    ///
    /// Shared by Info and Outline; opening either leaves the session intact.
    /// In Info (`collapsible == true`), the header acts as a disclosure toggle
    /// so long conversations can be folded away to reach Processes and Ports.
    pub(crate) fn turns_section(
        &self,
        leaf: Option<&gpui::Entity<crate::terminal::view::TerminalView>>,
        collapsible: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let leaf = leaf?;
        let turns = leaf.read(cx).agent_turns();
        // A turn the hook announced but could not name is a row with nothing on
        // it. The status dot already says a turn is running.
        let turns: Vec<_> = turns
            .into_iter()
            .filter(|t| !t.text.trim().is_empty())
            .collect();
        if turns.is_empty() {
            return None;
        }
        let collapsed = collapsible && cx.global::<Config>().info_conversation_collapsed;
        let sf = cx.global::<crate::ui::presets::Surfaces>().sidebar;
        let count = turns.len().to_string();
        let header: AnyElement = if collapsible {
            let chevron = if collapsed {
                "icons/chevron-right-thin.svg"
            } else {
                "icons/chevron-down-thin.svg"
            };
            div()
                .mt(px(6.))
                .border_t_1()
                .border_color(cx.theme().border)
                .px(px(CONTENT_INSET - ROW_INSET))
                .pt(px(8.))
                .pb(px(2.))
                .child(
                    h_flex()
                        .id("panel-info-conversation-toggle")
                        .debug_selector(|| "panel-info-conversation-toggle".into())
                        .role(gpui::Role::Button)
                        .items_center()
                        .gap(px(5.))
                        .h(px(22.))
                        .px(px(ROW_INSET))
                        .rounded(px(5.))
                        .cursor_pointer()
                        .hover(|s| s.bg(gpui::rgb(sf.hover)))
                        .on_click(cx.listener(|this, _, _window, cx| {
                            let next = !cx.global::<Config>().info_conversation_collapsed;
                            this.update_config(cx, |cfg| {
                                cfg.info_conversation_collapsed = next;
                            });
                            cx.notify();
                        }))
                        .child(
                            Icon::empty()
                                .path(chevron)
                                .size(px(12.))
                                .text_color(cx.theme().muted_foreground),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(rems(HEADING))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(cx.theme().muted_foreground)
                                .child(t(L10nKey::PanelConversationSubtitle).to_uppercase()),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_size(rems(META_MONO))
                                .font_family(cx.theme().mono_font_family.clone())
                                .text_color(cx.theme().muted_foreground.opacity(0.75))
                                .child(count),
                        ),
                )
                .into_any_element()
        } else {
            self.panel_subtitle(
                t(L10nKey::PanelConversationSubtitle),
                false,
                Some(
                    div()
                        .pr(px(crate::ui::app::TILE_PAD))
                        .text_size(rems(META_MONO))
                        .font_family(cx.theme().mono_font_family.clone())
                        .text_color(cx.theme().muted_foreground.opacity(0.75))
                        .child(count)
                        .into_any_element(),
                ),
                cx,
            )
        };

        if collapsed {
            return Some(v_flex().child(header).into_any_element());
        }

        // A full-screen program owns the whole drawing surface, so there is no
        // scrollback under it to land in — while one is up every jump is a
        // no-op, whatever anchor the turn is carrying. An agent that renders
        // that way (Claude Code's `/tui fullscreen`, Codex) puts every row in
        // this section here.
        let alt_now = leaf.read(cx).on_alt_screen();
        let mut list = v_flex().px(px(CONTENT_INSET - 4.)).py(px(1.)).gap(px(1.));
        for turn in turns {
            let id = turn.id;
            let jumpable = turn_is_jumpable(turn.row, alt_now);
            let dot = {
                let d = div().flex_none().size(px(7.)).rounded_full();
                if turn.done {
                    d.border_1()
                        .border_color(cx.theme().muted_foreground.opacity(0.55))
                } else {
                    d.bg(cx.theme().muted_foreground)
                }
            };
            list = list.child(
                h_flex()
                    .id(gpui::SharedString::from(format!("panel-turn-{id}")))
                    .debug_selector(move || format!("panel-turn-{id}"))
                    .items_center()
                    .gap(px(8.))
                    .px(px(4.))
                    .py(px(3.))
                    .rounded(px(5.))
                    .when(jumpable, |this| {
                        let leaf = leaf.clone();
                        let turn = turn.clone();
                        this.cursor_pointer()
                            .hover(|s| s.bg(gpui::rgb(sf.hover)))
                            .on_click(cx.listener(move |_this, _, _window, cx| {
                                leaf.update(cx, |view, cx| {
                                    view.scroll_to_agent_turn(&turn, cx);
                                });
                            }))
                    })
                    // A row that goes nowhere says why on hover. Muted text is
                    // the whole of what it says otherwise, and grey reads as
                    // "less important" long before it reads as "not a link".
                    .when(!jumpable, |this| {
                        let tip = t(match alt_now {
                            true => L10nKey::PanelTurnAltScreenNow,
                            false => L10nKey::PanelTurnNoScrollback,
                        });
                        this.tooltip(move |window, cx| {
                            gpui_component::tooltip::Tooltip::new(tip).build(window, cx)
                        })
                    })
                    .child(dot)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(rems(TEXT))
                            .text_color(if jumpable {
                                cx.theme().foreground
                            } else {
                                cx.theme().muted_foreground
                            })
                            .child(turn.text),
                    ),
            );
        }
        Some(v_flex().child(header).child(list).into_any_element())
    }

    fn procs_section(&self, pane_id: Option<u64>, cx: &mut Context<Self>) -> Option<AnyElement> {
        use crate::daemon::protocol::format_memory_bytes;

        let pane_procs = self.procs(pane_id)?;
        let procs = &pane_procs.procs;
        if procs.len() < 2 {
            return None;
        }
        let total_memory = pane_procs.total_memory_bytes.or_else(|| {
            let mut sum = 0u64;
            let mut any = false;
            for bytes in procs.iter().filter_map(|p| p.memory_bytes) {
                sum = sum.saturating_add(bytes);
                any = true;
            }
            any.then_some(sum)
        });
        let mono = cx.theme().mono_font_family.clone();
        let total_badge = total_memory.map(|bytes| {
            let tip = t(L10nKey::PanelProcessesTotalMemoryTooltip);
            div()
                .id("panel-procs-total-memory")
                .debug_selector(|| "panel-procs-total-memory".into())
                .flex_none()
                .whitespace_nowrap()
                .pr(px(crate::ui::app::TILE_PAD))
                .py(px(4.))
                .text_size(rems(META_MONO))
                .font_family(mono.clone())
                .text_color(cx.theme().muted_foreground.opacity(0.85))
                .tooltip(move |window, cx| {
                    gpui_component::tooltip::Tooltip::new(tip).build(window, cx)
                })
                .child(format_memory_bytes(bytes))
                .into_any_element()
        });
        let mut list = v_flex().px(px(CONTENT_INSET)).py(px(1.)).gap(px(2.));
        for (i, p) in procs.iter().enumerate() {
            let mem = p.memory_bytes.map(|bytes| {
                let tip = t(L10nKey::PanelProcessMemoryTooltip);
                let color = if p.foreground {
                    cx.theme().foreground.opacity(0.85)
                } else {
                    cx.theme().muted_foreground
                };
                div()
                    .id(("panel-proc-mem", i))
                    .debug_selector(move || format!("panel-proc-mem-{i}"))
                    .flex_none()
                    .whitespace_nowrap()
                    .text_size(rems(META_MONO))
                    .font_family(mono.clone())
                    .text_color(color)
                    .tooltip(move |window, cx| {
                        gpui_component::tooltip::Tooltip::new(tip).build(window, cx)
                    })
                    .child(format_memory_bytes(bytes))
            });
            list = list.child(
                h_flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .pl(px(f32::from(p.depth) * 10.))
                            .text_size(rems(TEXT_MONO))
                            .font_family(mono.clone())
                            // Which of these has the terminal is the one thing
                            // the list is read for, and a hue apart from its
                            // neighbours was carrying it alone — a difference
                            // a light theme flattens and colour vision can
                            // miss. Weight says it a second way.
                            .when(p.foreground, |d| {
                                d.font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(cx.theme().foreground)
                            })
                            .when(!p.foreground, |d| d.text_color(cx.theme().muted_foreground))
                            .child(p.name.clone()),
                    )
                    .children(mem)
                    .child(info_chip(
                        &p.pid.to_string(),
                        cx.theme().accent,
                        cx.theme().muted_foreground,
                        &mono,
                    )),
            );
        }
        Some(
            v_flex()
                .child(self.panel_subtitle(
                    t(L10nKey::PanelProcessesSubtitle),
                    true,
                    total_badge,
                    cx,
                ))
                .child(list)
                .into_any_element(),
        )
    }

    /// The listening ports of the pane's processes.
    ///
    /// `local` is whether the daemon that listed these ports is this machine's,
    /// and it is what decides whether the browser tile appears: a port on a
    /// remote host is not this machine's port, and opening it here is not a
    /// near miss, it is a different service. It is deliberately about the
    /// *host* and not about whether the shell has ssh'd somewhere — the ports
    /// come from the pane's own process tree either way, so a `ssh -L` pane's
    /// forwarded listener really is on this machine and really does open.
    fn ports_section(
        &self,
        pane_id: Option<u64>,
        local: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let ports = &self.procs(pane_id)?.ports;
        if ports.is_empty() {
            return None;
        }
        let sf = cx.global::<crate::ui::presets::Surfaces>().sidebar;
        let mono = cx.theme().mono_font_family.clone();
        let mut list = v_flex().px(px(CONTENT_INSET - ROW_INSET)).py(px(1.));
        for (i, p) in ports.iter().enumerate() {
            // "What is this pane serving, and where" is the question the
            // section answers, and the next thing anyone does with the answer
            // is go there — so the row hands over an address instead of making
            // it something to read off the screen and retype.
            let authority = p.authority();
            // Keyed by the row, not by the port: `listening_ports` drops a
            // duplicate only when the port *and* the pid match, so a
            // pre-forking server — nginx, gunicorn, a node cluster — puts one
            // row per worker on screen, all on port 8000. Sharing an id makes
            // gpui hand them one interactive state between them, and a click on
            // the last row lights up the tooltip and the pressed fill on all
            // the others.
            let id = gpui::SharedString::from(format!("panel-port-{}-{}", p.port, p.pid));
            let mut tiles_wide = 1;
            let mut actions = action_strip(&id, sf.hover);
            if local {
                tiles_wide += 1;
                let url = format!("http://{authority}");
                actions = actions.child(
                    self.info_tile(
                        ("panel-port-open", i),
                        IconName::Globe,
                        t(L10nKey::PanelOpenInBrowser),
                        cx,
                    )
                    .on_click(move |_, _window, cx| cx.open_url(&url)),
                );
            }
            actions = actions.child(
                self.info_tile(
                    ("panel-port-copy", i),
                    IconName::Copy,
                    t(L10nKey::CmdCopy),
                    cx,
                )
                .on_click({
                    let authority = authority.clone();
                    move |_, _window, cx| {
                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(authority.clone()));
                    }
                }),
            );
            list = list.child(
                h_flex()
                    .id(id.clone())
                    .group(id)
                    .relative()
                    .items_center()
                    .gap(px(8.))
                    .px(px(ROW_INSET))
                    .py(px(1.))
                    .rounded(px(5.))
                    .hover(|s| s.bg(gpui::rgb(sf.hover)))
                    .child(info_chip(
                        &p.port.to_string(),
                        cx.theme().accent,
                        cx.theme().foreground,
                        &mono,
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            // Room held back for the strip, so the process name
                            // ends where the buttons begin instead of under
                            // them. Same reservation the Info rows make.
                            .pr(px(tiles_wide as f32 * (TILE_SIZE_XS + 1.) + 4.))
                            .text_size(rems(TEXT_MONO))
                            .font_family(mono.clone())
                            .text_color(cx.theme().muted_foreground)
                            .child(p.name.clone()),
                    )
                    .child(actions),
            );
        }
        Some(
            v_flex()
                .child(self.panel_subtitle(t(L10nKey::PanelPortsSubtitle), true, None, cx))
                .child(list)
                .into_any_element(),
        )
    }

    fn procs(&self, pane_id: Option<u64>) -> Option<&PaneProcs> {
        (pane_id.is_some() && self.right_panel.procs_pane == pane_id)
            .then_some(self.right_panel.procs.as_ref())?
    }

    fn sync_procs(
        &mut self,
        pane_id: Option<u64>,
        forwards: Option<crate::ui::app::ForwardRoute>,
        cx: &mut Context<Self>,
    ) {
        let Some(pane_id) = pane_id else { return };
        self.right_panel.procs_forwards = forwards.clone();
        if self.right_panel.procs_pane != Some(pane_id) {
            self.right_panel.procs_pane = Some(pane_id);
            self.right_panel.procs = None;
            self.loopback_panel.managed.clear();
            self.right_panel.procs_gen += 1;
            self.right_panel.procs_loading = false;
        }
        if !self.right_panel.procs_loading {
            self.right_panel.procs_loading = true;
            let generation = self.right_panel.procs_gen;
            self.spawn_procs_query(pane_id, generation, forwards, cx);
        }
    }

    fn spawn_procs_query(
        &mut self,
        pane_id: u64,
        generation: u64,
        forwards: Option<crate::ui::app::ForwardRoute>,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            let route = forwards.clone();
            let (procs, managed) = cx
                .background_executor()
                .spawn(async move {
                    let procs = crate::terminal::RemoteTerminal::query_procs(pane_id);
                    let managed = route.map(|r| r.list()).unwrap_or_default();
                    (procs, managed)
                })
                .await;
            let keep_polling = this
                .update(cx, |app, cx| {
                    if app.right_panel.procs_gen != generation {
                        return false;
                    }
                    app.right_panel.procs = Some(procs);
                    if forwards.is_some() {
                        app.loopback_panel.managed = managed;
                    }
                    cx.notify();
                    let wanted = app.right_panel_visible
                        && app.right_panel_shown_tab() == RightPanelTab::Info;
                    if !wanted {
                        app.right_panel.procs_loading = false;
                    }
                    wanted
                })
                .unwrap_or(false);
            if !keep_polling {
                return;
            }
            cx.background_executor().timer(PROCS_POLL).await;
            let _ = this.update(cx, |app, cx| {
                if app.right_panel.procs_gen != generation {
                    return;
                }
                let wanted =
                    app.right_panel_visible && app.right_panel_shown_tab() == RightPanelTab::Info;
                if wanted {
                    let forwards = app.right_panel.procs_forwards.clone();
                    app.spawn_procs_query(pane_id, generation, forwards, cx);
                } else {
                    app.right_panel.procs_loading = false;
                }
            });
        })
        .detach();
    }

    fn render_panel_files(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let remote = self.remote_files_pane(window, cx);
        let host = remote.as_ref().map(|(_, host)| host.clone());
        if self.sftp_sync_pane(remote.map(|(id, _)| id), window, cx) {
            return self.render_panel_sftp(host.unwrap_or_default(), window, cx);
        }

        let title = self.panel_title(t(L10nKey::PanelFilesTitle), None, None, window, cx);
        let rows = self.render_file_tree_rows(window, cx);
        v_flex()
            .flex_1()
            .min_h_0()
            .child(title)
            .child(rows)
            .into_any_element()
    }

    /// The host label for whatever the Files panel is currently showing over
    /// SFTP, for copy that has to name the machine it is about to change.
    pub(crate) fn remote_files_host(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        self.remote_files_pane(window, cx).map(|(_, host)| host)
    }

    fn remote_files_pane(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<(u64, String)> {
        use crate::daemon::protocol::{RemoteKind, SshPhase};
        let leaf = self.tabs.get(self.active)?.detail_pane(window, cx)?;
        let view = leaf.read(cx);
        let remote = view.remote_context()?;
        if remote.kind != RemoteKind::NativeSsh
            || !matches!(view.ssh_phase(), Some(SshPhase::Connected))
        {
            return None;
        }
        Some((view.pane_id, remote.target))
    }
}

/// Width of the fixed cell a git status letter is centred in.
///
/// Load-bearing beyond this function: `scm/panel.rs` gives its group-header
/// chevron box exactly this width so the group arrows and the status letters
/// stack into one vertical line down the right edge of the panel, and it keeps
/// its own `BADGE_W` in step. Changing it here without changing it there
/// breaks that column.
pub(crate) const BADGE_W: f32 = 14.;

/// A single-letter git status marker in a fixed-width cell.
///
/// Mono and SEMIBOLD so `M`, `A`, `D` and `U` all read as the same kind of
/// mark at a glance, and centred in a cell wide enough for the widest of them
/// at [`PANEL_TEXT_META`] — that is what makes a column of them line up
/// instead of drifting with the glyph widths.
pub(crate) fn git_badge(letter: &str, color: gpui::Hsla, mono: &gpui::SharedString) -> AnyElement {
    div()
        .flex_none()
        .w(px(BADGE_W))
        .text_center()
        .text_size(rems(META_MONO))
        .font_family(mono.clone())
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(color)
        .child(letter.to_string())
        .into_any_element()
}

/// A small filled pill around a mono token — a pid, a port number.
///
/// The padding and the radius are derived from the text size: at
/// [`PANEL_TEXT_META`] the line box is `round(10.5 × 1.618) = 17px`, so 1.5px
/// of vertical padding makes the pill 20px tall — one pixel more than the 19px
/// line of [`PANEL_TEXT`] beside it, which is what sets the height of a ports
/// row. Horizontal padding of 5px is about half an em of breathing room on
/// each side, and radius 4 is a fifth of the pill's height.
pub(crate) fn info_chip(
    text: &str,
    bg: gpui::Hsla,
    fg: gpui::Hsla,
    mono: &gpui::SharedString,
) -> AnyElement {
    div()
        .flex_none()
        .px(px(5.))
        .py(px(1.5))
        .rounded(px(4.))
        .bg(bg)
        .text_size(rems(META_MONO))
        .font_family(mono.clone())
        .text_color(fg)
        .child(text.to_string())
        .into_any_element()
}

pub fn reveal_label() -> &'static str {
    if cfg!(target_os = "macos") {
        t(L10nKey::PanelRevealInFinder)
    } else {
        t(L10nKey::PanelOpenFolder)
    }
}

/// Splits a path into everything-but-the-last-segment and the last segment,
/// so a row can shrink the first and keep the second.
fn split_path_leaf(s: &str) -> (String, String) {
    // The larger of the two separator positions, not cfg-gated by platform:
    // the Info panel shows remote paths too, so a Windows build describes
    // Unix paths and vice versa — and a mixed-spelling path (`C:\Users\dev/
    // project`, which agent-reported cwds arrive as) still cuts at its true
    // leaf (#544). A Unix filename containing a literal `\` loses a shorter
    // leaf; head + leaf still rejoins exactly, so the cost is decorative.
    let leaf_at = s.rfind('/').max(s.rfind('\\'));
    match leaf_at {
        // Keep the separator with the head: "~/a/b/" + "c" rejoins exactly.
        Some(i) if i + 1 < s.len() => (s[..=i].to_string(), s[i + 1..].to_string()),
        _ => (String::new(), s.to_string()),
    }
}

/// `home` is the home directory of the machine `path` lives on. A remote
/// pane's cwd is measured against *its* host's home, never this machine's
/// (#580) — and against nothing at all while the host has not said.
fn compact_path(path: &std::path::Path, home: Option<&std::path::Path>) -> String {
    crate::ui::path_display::abbreviate_home(&path.to_string_lossy(), home).into_owned()
}

/// Whether a turn's row is a link back into the scrollback, or only a label.
///
/// Both halves have to hold, and they are the same two conditions
/// [`TerminalView::scroll_to_agent_turn`](crate::terminal::view::TerminalView)
/// refuses on — deliberately, because a row that draws as a link and then does
/// nothing is worse than one that never offered. Keep the two in step.
fn turn_is_jumpable(row: Option<i64>, alt_now: bool) -> bool {
    row.is_some() && !alt_now
}

#[cfg(test)]
mod tests {
    use super::{InfoRow, InfoValue, split_path_leaf, turn_is_jumpable};

    fn diff(added: u32, removed: u32, open: bool) -> InfoRow {
        InfoRow {
            label: "changes",
            value: InfoValue::Diff {
                added,
                removed,
                open: open.then(|| {
                    (
                        crate::ui::host_ops::HostId::LOCAL,
                        std::path::PathBuf::from("/w/repo"),
                    )
                }),
            },
            copy: None,
        }
    }

    #[test]
    fn a_row_lights_up_only_when_there_is_something_behind_it() {
        // The hover fill is the panel's only "this line does something", so a
        // row that cannot do anything must not draw one.
        assert!(
            !InfoRow::text("shell", "zsh".into()).interactive(),
            "a plain readout is not a control"
        );
        assert!(
            InfoRow::text("branch", "main".into())
                .copyable()
                .interactive(),
            "a copy tile is something to hover for"
        );
        assert!(
            diff(1, 0, true).interactive(),
            "a clickable diff count also lights up"
        );
    }

    #[test]
    fn a_turn_offers_the_jump_only_where_the_jump_would_land() {
        assert!(
            turn_is_jumpable(Some(42), false),
            "a turn anchored in the scrollback of a pane on the normal screen"
        );
        assert!(
            !turn_is_jumpable(None, false),
            "a turn that began on the alt screen was never written down"
        );
        // The one this pair exists for: the anchor survives the switch into a
        // full-screen renderer, and the row it points at does not. Before, the
        // row kept its pointer and its hover fill and swallowed every click.
        assert!(
            !turn_is_jumpable(Some(42), true),
            "and an anchor is no use while a full-screen program owns the pane"
        );
    }

    #[test]
    fn counts_are_a_button_only_when_there_is_a_diff_to_open() {
        assert!(
            diff(3, 1, true).interactive(),
            "changes with somewhere to go open the overlay"
        );
        // Both halves have to hold: a clean tree has no diff to show, and the
        // setting that governs the sidebar's counts can take the target away
        // from a dirty one.
        assert!(
            !diff(0, 0, false).interactive(),
            "a clean tree is a readout, not a link"
        );
        assert!(
            !diff(3, 1, false).interactive(),
            "no target means no link, however dirty the tree"
        );
    }

    #[test]
    fn copyable_takes_the_text_the_row_shows_and_nothing_else() {
        // `copyable()` reads the value it was given; rows built with an
        // explicit clipboard string (the cwd, which copies the real path
        // rather than the `~/…` spelling) set `copy` themselves.
        assert_eq!(
            InfoRow::text("ssh", "box".into())
                .copyable()
                .copy
                .as_deref(),
            Some("box")
        );
        assert_eq!(
            diff(3, 1, true).copyable().copy,
            None,
            "there is no sensible clipboard form of two coloured numbers"
        );
    }

    #[test]
    fn the_head_and_leaf_rejoin_into_the_path_they_came_from() {
        for p in [
            "~/repo/hitty",
            "/private/tmp/claude-501/a-very-long-directory/and-another-level",
            "/",
            "relative",
            "",
            "C:\\Users\\dev\\project",
            "C:\\Users\\dev/project",
            "\\\\server\\share\\dir",
        ] {
            let (head, leaf) = split_path_leaf(p);
            assert_eq!(format!("{head}{leaf}"), p, "rejoining {p:?}");
        }
    }

    #[test]
    fn the_leaf_is_the_segment_that_names_the_directory() {
        let (head, leaf) = split_path_leaf("/a/b/c");
        assert_eq!((head.as_str(), leaf.as_str()), ("/a/b/", "c"));
        // A trailing slash has no leaf to keep, so the whole thing is head.
        let (head, leaf) = split_path_leaf("/a/b/");
        assert_eq!((head.as_str(), leaf.as_str()), ("", "/a/b/"));
        // Root is one segment with nothing before it.
        let (head, leaf) = split_path_leaf("/");
        assert_eq!((head.as_str(), leaf.as_str()), ("", "/"));
    }

    #[test]
    fn the_leaf_survives_windows_and_mixed_spellings() {
        // Backslash-native, the shape an agent-reported cwd arrives in.
        let (head, leaf) = split_path_leaf("C:\\Users\\dev\\project");
        assert_eq!(
            (head.as_str(), leaf.as_str()),
            ("C:\\Users\\dev\\", "project")
        );
        // Mixed separators cut at the *last* one of either kind.
        let (head, leaf) = split_path_leaf("C:\\Users\\dev/project");
        assert_eq!(
            (head.as_str(), leaf.as_str()),
            ("C:\\Users\\dev/", "project")
        );
        let (head, leaf) = split_path_leaf("C:/Users/dev\\project");
        assert_eq!(
            (head.as_str(), leaf.as_str()),
            ("C:/Users/dev\\", "project")
        );
        // A drive root has no leaf to keep.
        let (head, leaf) = split_path_leaf("C:\\");
        assert_eq!((head.as_str(), leaf.as_str()), ("", "C:\\"));
        // A UNC path splits at its last component, head keeping the share.
        let (head, leaf) = split_path_leaf("\\\\server\\share\\dir");
        assert_eq!(
            (head.as_str(), leaf.as_str()),
            ("\\\\server\\share\\", "dir")
        );
    }

    #[gpui::test]
    fn info_panel_renders_open_in_controls_and_collapses_conversation(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::core::{
            cli_agent::{AGENT_EVENT_SENTINEL, CLIAgent},
            config::{Config, RightPanelTab},
            open_in::{DetectedApp, OpenInApp},
        };
        use crate::daemon::protocol::DaemonMsg;
        use crate::ui::{
            app::{Tab, test_window},
            pane::{Pane, PaneSlot},
        };

        let dir = tempfile::tempdir().unwrap();
        let (app, mut vcx) = test_window::harness(cx);
        let (view, mut stream) = app.update_in(&mut vcx, |app, window, cx| {
            let (view, stream) = crate::terminal::view::quiet_test_pane(1, window, cx);
            app.tabs
                .push(Tab::new(Pane::leaf(PaneSlot::Ready(view.clone()))));
            app.active = app.tabs.len() - 1;
            app.right_panel_visible = true;
            app.right_panel_tab = RightPanelTab::Info;
            app.right_panel.open_in_loaded = true;
            app.right_panel.open_in_apps = vec![
                DetectedApp {
                    app: OpenInApp::VsCode,
                    executable: std::path::PathBuf::from("code.cmd"),
                },
                DetectedApp {
                    app: OpenInApp::Cursor,
                    executable: std::path::PathBuf::from("cursor.cmd"),
                },
            ];
            cx.notify();
            (view, stream)
        });

        DaemonMsg::Cwd(dir.path().to_path_buf())
            .encode(&mut stream)
            .unwrap();
        DaemonMsg::Agent(Some(CLIAgent::Claude))
            .encode(&mut stream)
            .unwrap();
        let prompt = format!(
            "\x1b]777;notify;{AGENT_EVENT_SENTINEL};{{\"v\":1,\"agent\":\"claude\",\"event\":\"prompt-submit\",\"prompt\":\"Check Info panel fold\"}}\x07"
        );
        DaemonMsg::Output(prompt.into_bytes())
            .encode(&mut stream)
            .unwrap();

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let (primary_bounds, toggle_bounds) = loop {
            vcx.run_until_parked();
            app.update_in(&mut vcx, |_, _, cx| cx.notify());
            vcx.run_until_parked();
            if let (Some(p), Some(t)) = (
                vcx.debug_bounds("panel-info-open-primary"),
                vcx.debug_bounds("panel-info-conversation-toggle"),
            ) && view.read_with(&vcx, |v, _| !v.agent_turns().is_empty())
            {
                break (p, t);
            }
            assert!(
                std::time::Instant::now() < deadline,
                "Info open-in control and conversation header did not render"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        };
        assert!(primary_bounds.size.width.as_f32() > 40.);
        assert!(
            vcx.debug_bounds("panel-turn-0").is_some(),
            "turn row renders while conversation is expanded"
        );

        // Clicking the CONVERSATION header collapses its rows and persists the choice.
        vcx.simulate_click(toggle_bounds.center(), gpui::Modifiers::none());
        vcx.run_until_parked();
        assert!(vcx.read(|cx| cx.global::<Config>().info_conversation_collapsed));
        assert!(
            vcx.debug_bounds("panel-turn-0").is_none(),
            "turn row hides once conversation is collapsed in Info"
        );

        // Outline shares turns_section but stays expanded even when Info is collapsed.
        app.update_in(&mut vcx, |app, _, cx| {
            app.set_right_panel_tab(RightPanelTab::Outline, cx);
        });
        vcx.run_until_parked();
        assert!(
            vcx.debug_bounds("panel-turn-0").is_some(),
            "Outline still shows turns while Info conversation is collapsed"
        );

        // Returning to Info and clicking again restores the turns.
        app.update_in(&mut vcx, |app, _, cx| {
            app.set_right_panel_tab(RightPanelTab::Info, cx);
        });
        vcx.run_until_parked();
        let toggle_bounds = vcx
            .debug_bounds("panel-info-conversation-toggle")
            .expect("conversation toggle still present while collapsed");
        vcx.simulate_click(toggle_bounds.center(), gpui::Modifiers::none());
        vcx.run_until_parked();
        assert!(!vcx.read(|cx| cx.global::<Config>().info_conversation_collapsed));
        assert!(
            vcx.debug_bounds("panel-turn-0").is_some(),
            "turn row reappears after expanding"
        );

        let hint = vcx
            .read(|cx| super::key_hint("OpenWorkingDirectory", cx))
            .expect("OpenWorkingDirectory shortcut hint");
        assert!(
            !hint.contains("secondary-"),
            "dropdown shortcut hint must be display-formatted, got {hint}"
        );
    }

    #[cfg(windows)]
    #[gpui::test]
    fn active_info_cwd_normalizes_local_windows_forward_slashes(cx: &mut gpui::TestAppContext) {
        use crate::core::open_in::OpenLocation;
        use crate::daemon::protocol::DaemonMsg;
        use crate::ui::{
            app::{Tab, test_window},
            pane::{Pane, PaneSlot},
        };

        let (app, mut vcx) = test_window::harness(cx);
        let (view, mut stream) = app.update_in(&mut vcx, |app, window, cx| {
            let (view, stream) = crate::terminal::view::quiet_test_pane(1, window, cx);
            app.tabs
                .push(Tab::new(Pane::leaf(PaneSlot::Ready(view.clone()))));
            app.active = app.tabs.len() - 1;
            cx.notify();
            (view, stream)
        });

        let reported = std::path::PathBuf::from("D:/gh-prj/hitty/");
        let expected = std::path::PathBuf::from(r"D:\gh-prj\hitty");
        DaemonMsg::Cwd(reported.clone())
            .encode(&mut stream)
            .unwrap();

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            vcx.run_until_parked();
            if view.read_with(&vcx, |v, _| {
                v.effective_cwd().as_deref() == Some(reported.as_path())
            }) {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "pane did not record reported forward-slash cwd"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }

        let info = app
            .update_in(&mut vcx, |app, window, cx| app.active_info_cwd(window, cx))
            .expect("InfoCwd for local pane");
        assert_eq!(info.copy_text, r"D:\gh-prj\hitty");
        assert_eq!(info.location, OpenLocation::Local(expected.clone()));
        assert!(matches!(
            info.new_tab,
            Some(super::NewTabTarget::WorkspaceCwd(path)) if path == expected
        ));
    }

    #[gpui::test]
    fn info_panel_renders_process_memory_and_hides_when_absent(cx: &mut gpui::TestAppContext) {
        use crate::core::config::RightPanelTab;
        use crate::daemon::protocol::{PaneProcs, ProcEntry};
        use crate::ui::{
            app::{Tab, test_window},
            pane::{Pane, PaneSlot},
        };

        let (app, mut vcx) = test_window::harness(cx);
        let pane_id = app.update_in(&mut vcx, |app, window, cx| {
            let (view, _stream) = crate::terminal::view::quiet_test_pane(7, window, cx);
            let pane_id = view.read(cx).pane_id;
            app.tabs.push(Tab::new(Pane::leaf(PaneSlot::Ready(view))));
            app.active = app.tabs.len() - 1;
            app.right_panel_visible = true;
            app.right_panel_tab = RightPanelTab::Info;
            app.right_panel.procs_pane = Some(pane_id);
            app.right_panel.procs_loading = true;
            app.right_panel.procs = Some(PaneProcs {
                procs: vec![
                    ProcEntry {
                        pid: 100,
                        name: "cmd.exe".into(),
                        depth: 0,
                        foreground: false,
                        memory_bytes: Some(4 * 1024 * 1024),
                    },
                    ProcEntry {
                        pid: 200,
                        name: "python.exe".into(),
                        depth: 1,
                        foreground: true,
                        memory_bytes: Some(32 * 1024 * 1024),
                    },
                ],
                ports: Vec::new(),
                total_memory_bytes: Some(36 * 1024 * 1024),
            });
            cx.notify();
            pane_id
        });
        vcx.run_until_parked();

        assert!(
            vcx.debug_bounds("panel-procs-total-memory")
                .is_some_and(|b| b.size.width.as_f32() > 0.),
            "total memory readout should render in Processes header"
        );
        for selector in ["panel-proc-mem-0", "panel-proc-mem-1"] {
            assert!(
                vcx.debug_bounds(selector)
                    .is_some_and(|b| b.size.width.as_f32() > 0.),
                "{selector} should render beside its PID chip"
            );
        }

        // Legacy remote daemons omit memory fields; hide memory readouts cleanly.
        app.update_in(&mut vcx, |app, _, cx| {
            app.right_panel.procs_pane = Some(pane_id);
            app.right_panel.procs = Some(PaneProcs {
                procs: vec![
                    ProcEntry {
                        pid: 100,
                        name: "sh".into(),
                        depth: 0,
                        foreground: false,
                        memory_bytes: None,
                    },
                    ProcEntry {
                        pid: 200,
                        name: "vim".into(),
                        depth: 1,
                        foreground: true,
                        memory_bytes: None,
                    },
                ],
                ports: Vec::new(),
                total_memory_bytes: None,
            });
            cx.notify();
        });
        vcx.run_until_parked();

        assert!(vcx.debug_bounds("panel-procs-total-memory").is_none());
        assert!(vcx.debug_bounds("panel-proc-mem-0").is_none());
        assert!(vcx.debug_bounds("panel-proc-mem-1").is_none());
    }
}
