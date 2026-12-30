use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use chrono::{DateTime, Local};
use gpui::{
    AnyElement, App, Bounds, Context, Element, ElementId, Entity, FontWeight, GlobalElementId,
    InspectorElementId, LayoutId, Pixels, Point, Position, Size, Style, Task, Window, deferred,
    div, img, point, prelude::*, px, rems, svg,
};
use gpui_component::{ActiveTheme as _, Icon, IconName, WindowExt as _, h_flex, v_flex};
use hitty_core::core::machine::TabId;
use hitty_core::daemon::protocol::RemoteKind;
use unicode_segmentation::UnicodeSegmentation as _;

use crate::core::config::{Config, SidebarGrouping, SidebarProjectIcons};
use crate::core::foreground_app::ForegroundApp;
use crate::core::session::WorkspaceStore;
use crate::terminal::git_status::GitStatusCache;
use crate::ui::app::HittyApp;
use crate::ui::i18n::{L10nKey, t, t_fmt, t_plural};
use crate::ui::machine_mirror::MachineMirrors;
use crate::ui::status_indicator::StatusIndicator;
use crate::ui::tab_sidebar::{
    SidebarStatus, activity_label, effective_group_name, group_folder_icon, row_metrics,
    ssh_hop_group_target,
};
use crate::ui::tab_strip::{TabAvatar, abbreviate_home};

const SHOW_DELAY: Duration = Duration::from_millis(400);
const ROW_BRIDGE_DELAY: Duration = Duration::from_millis(60);
const GRACE_PERIOD: Duration = Duration::from_millis(250);

const CARD_GAP: f32 = 8.;
const VIEWPORT_MARGIN: f32 = 8.;
const CARD_MAX_W: f32 = 340.;
const CARD_PAD_X: f32 = 12.;
const ICON_COL_W: f32 = 16.;
const ICON_GAP: f32 = 8.;
const ICON_PX: f32 = 14.;
const PROJECT_ICON_PX: f32 = 15.;
const FOOTER_ICON_PX: f32 = 13.;

const MAX_TITLE_GRAPHEMES: usize = 240;
const MAX_NOTE_GRAPHEMES: usize = 110;

pub(crate) struct SidebarHoverCardState {
    pub(crate) shown: Option<TabId>,
    hovered_tab: Option<TabId>,
    close_hovered: bool,
    in_grace: bool,
    epoch: usize,
    _show_task: Option<Task<()>>,
    _hide_task: Option<Task<()>>,
    _grace_task: Option<Task<()>>,
    pub(crate) sidebar_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    pub(crate) list_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    pub(crate) row_bounds: Rc<RefCell<HashMap<TabId, Bounds<Pixels>>>>,
    pub(crate) last_occlusion: Rc<Cell<Option<Bounds<Pixels>>>>,
}

impl Default for SidebarHoverCardState {
    fn default() -> Self {
        Self {
            shown: None,
            hovered_tab: None,
            close_hovered: false,
            in_grace: false,
            epoch: 0,
            _show_task: None,
            _hide_task: None,
            _grace_task: None,
            sidebar_bounds: Rc::new(Cell::new(None)),
            list_bounds: Rc::new(Cell::new(None)),
            row_bounds: Rc::new(RefCell::new(HashMap::new())),
            last_occlusion: Rc::new(Cell::new(None)),
        }
    }
}

impl SidebarHoverCardState {
    pub(crate) fn begin_frame(&self) {
        self.row_bounds.borrow_mut().clear();
    }

    pub(crate) fn on_row_hover(
        &mut self,
        tab_id: TabId,
        hovered: bool,
        window: &Window,
        cx: &mut Context<HittyApp>,
    ) {
        if hovered {
            if self.close_hovered {
                return;
            }
            self.hovered_tab = Some(tab_id);
            self._hide_task = None;
            self._grace_task = None;
            if self.shown.is_some() || self.in_grace {
                self.epoch += 1;
                self._show_task = None;
                if self.shown != Some(tab_id) {
                    self.shown = Some(tab_id);
                    cx.notify();
                }
                return;
            }
            self.epoch += 1;
            let epoch = self.epoch;
            self._show_task = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(SHOW_DELAY).await;
                let _ = this.update(cx, |app, cx| {
                    let state = &mut app.sidebar_hover_card;
                    if state.epoch != epoch || state.hovered_tab != Some(tab_id) {
                        return;
                    }
                    if state.close_hovered {
                        return;
                    }
                    state.shown = Some(tab_id);
                    cx.notify();
                });
            }));
        } else {
            if self.hovered_tab != Some(tab_id) {
                return;
            }
            self.hovered_tab = None;
            self._show_task = None;
            if self.shown != Some(tab_id) {
                return;
            }
            let still_in_sidebar = self
                .sidebar_bounds
                .get()
                .is_some_and(|b| b.contains(&window.mouse_position()));
            if !still_in_sidebar {
                self.dismiss_now(cx);
                return;
            }
            self.epoch += 1;
            let epoch = self.epoch;
            self._hide_task = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(ROW_BRIDGE_DELAY).await;
                let _ = this.update(cx, |app, cx| {
                    let state = &mut app.sidebar_hover_card;
                    if state.epoch != epoch {
                        return;
                    }
                    state.shown = None;
                    state.in_grace = true;
                    let grace_epoch = state.epoch;
                    state._grace_task = Some(cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(GRACE_PERIOD).await;
                        let _ = this.update(cx, |app, _| {
                            let state = &mut app.sidebar_hover_card;
                            if state.epoch == grace_epoch {
                                state.in_grace = false;
                            }
                        });
                    }));
                    cx.notify();
                });
            }));
        }
    }

    pub(crate) fn set_close_hovered(&mut self, hovered: bool, cx: &mut Context<HittyApp>) {
        self.close_hovered = hovered;
        if hovered {
            self.dismiss_now(cx);
        }
    }

    pub(crate) fn dismiss_now(&mut self, cx: &mut Context<HittyApp>) {
        self.epoch += 1;
        self._show_task = None;
        self._hide_task = None;
        self._grace_task = None;
        self.hovered_tab = None;
        self.in_grace = false;
        if self.shown.take().is_some() {
            cx.notify();
        }
    }
}

pub(crate) fn position_hover_card(
    sidebar_right: Pixels,
    row_bounds: Bounds<Pixels>,
    card_size: Size<Pixels>,
    viewport_size: Size<Pixels>,
    margin: Pixels,
    gap: Pixels,
) -> Point<Pixels> {
    let max_x = (viewport_size.width - margin - card_size.width).max(margin);
    let x = (sidebar_right + gap).min(max_x).max(margin);
    let max_y = (viewport_size.height - margin - card_size.height).max(margin);
    let y = row_bounds.top().min(max_y).max(margin);
    point(x.round(), y.round())
}

fn normalize_text(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn truncate_graphemes(text: &str, max_graphemes: usize) -> String {
    let mut graphemes = text.graphemes(true);
    let kept: String = graphemes.by_ref().take(max_graphemes).collect();
    if graphemes.next().is_some() {
        format!("{kept}…")
    } else {
        kept
    }
}

fn format_agent_note(
    message: Option<&str>,
    latest_turn: Option<&str>,
    title: &str,
) -> Option<(bool, String)> {
    let normalized_title = normalize_text(title);
    let candidate = message
        .map(normalize_text)
        .filter(|s| !s.is_empty())
        .map(|s| (true, s))
        .or_else(|| {
            latest_turn
                .map(normalize_text)
                .filter(|s| !s.is_empty())
                .map(|s| (false, s))
        })?;
    if candidate.1 == normalized_title {
        return None;
    }
    Some((
        candidate.0,
        truncate_graphemes(&candidate.1, MAX_NOTE_GRAPHEMES),
    ))
}

fn format_composition(pane_count: usize, doc_count: usize) -> Option<String> {
    let mut parts = Vec::with_capacity(2);
    if pane_count > 1 {
        parts.push(t_plural(L10nKey::SidebarHoverPanes, pane_count, &[]));
    }
    if doc_count > 0 {
        parts.push(t_plural(L10nKey::SidebarHoverDocuments, doc_count, &[]));
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

fn format_remote_host(
    ssh_target: Option<&str>,
    ssh_managed: bool,
    remote_kind: Option<RemoteKind>,
    remote_display: Option<&str>,
) -> Option<String> {
    if ssh_target.is_none() && remote_kind.is_none() {
        return None;
    }
    match remote_kind {
        Some(RemoteKind::Wsl) => {
            let display = remote_display.or(ssh_target)?.trim();
            if display.is_empty() {
                None
            } else {
                Some(format!("{display} · WSL"))
            }
        }
        _ => {
            let target = ssh_target.or(remote_display)?.trim();
            if target.is_empty() {
                None
            } else if ssh_managed {
                Some(format!("{target} · Hitty Server"))
            } else {
                Some(target.to_string())
            }
        }
    }
}

struct SidebarHoverCardPositioner {
    tab_id: TabId,
    sidebar_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    list_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    row_bounds: Rc<RefCell<HashMap<TabId, Bounds<Pixels>>>>,
    last_occlusion: Rc<Cell<Option<Bounds<Pixels>>>>,
    #[cfg(windows)]
    html_preview: Option<Entity<crate::ui::html_preview::HtmlPreview>>,
    child: AnyElement,
}

struct PositionerLayoutState {
    child_layout_id: LayoutId,
}

struct PositionerPrepaintState {
    visible: bool,
}

impl Element for SidebarHoverCardPositioner {
    type RequestLayoutState = PositionerLayoutState;
    type PrepaintState = PositionerPrepaintState;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let child_layout_id = self.child.request_layout(window, cx);
        let layout_id = window.request_layout(
            Style {
                position: Position::Absolute,
                ..Style::default()
            },
            [child_layout_id],
            cx,
        );
        (layout_id, PositionerLayoutState { child_layout_id })
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let row = self.row_bounds.borrow().get(&self.tab_id).copied();
        let sidebar = self.sidebar_bounds.get();
        let list = self.list_bounds.get();
        let (Some(row_bounds), Some(sidebar_bounds)) = (row, sidebar) else {
            self.update_occlusion(None, cx);
            return PositionerPrepaintState { visible: false };
        };
        if let Some(list_bounds) = list
            && !row_bounds.intersects(&list_bounds)
        {
            self.update_occlusion(None, cx);
            return PositionerPrepaintState { visible: false };
        }
        let child_bounds = window.layout_bounds(request_layout.child_layout_id);
        let card_size = child_bounds.size;
        let client_inset = window.client_inset().unwrap_or(px(0.));
        let origin = position_hover_card(
            sidebar_bounds.right(),
            row_bounds,
            card_size,
            window.viewport_size(),
            px(VIEWPORT_MARGIN) + client_inset,
            px(CARD_GAP),
        );
        let offset = origin - bounds.origin;
        window.with_element_offset(offset, |window| {
            self.child.prepaint(window, cx);
        });
        self.update_occlusion(Some(Bounds::new(origin, card_size)), cx);
        PositionerPrepaintState { visible: true }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        if prepaint.visible {
            self.child.paint(window, cx);
        }
    }
}

impl SidebarHoverCardPositioner {
    fn update_occlusion(&self, next: Option<Bounds<Pixels>>, #[allow(unused_variables)] cx: &App) {
        let changed = self.last_occlusion.replace(next) != next;
        #[cfg(windows)]
        if changed && let Some(html) = &self.html_preview {
            html.read(cx).set_extra_tooltip_bounds(next, cx);
        }
        #[cfg(not(windows))]
        let _ = changed;
    }
}

impl IntoElement for SidebarHoverCardPositioner {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

fn fact_row(icon: AnyElement, content: AnyElement) -> AnyElement {
    h_flex()
        .w_full()
        .min_w_0()
        .items_start()
        .gap(px(ICON_GAP))
        .child(
            div()
                .flex_shrink_0()
                .w(px(ICON_COL_W))
                .h(px(16.))
                .flex()
                .items_center()
                .justify_center()
                .child(icon),
        )
        .child(div().flex_1().min_w_0().overflow_hidden().child(content))
        .into_any_element()
}

impl HittyApp {
    fn clear_sidebar_card_occlusion(&self, cx: &App) {
        if self
            .sidebar_hover_card
            .last_occlusion
            .replace(None)
            .is_some()
        {
            self.set_sidebar_card_occlusion_bounds(None, cx);
        }
    }

    pub(crate) fn render_sidebar_hover_card(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let suppressed = !self.sidebar_open(cx)
            || self.renaming.is_some()
            || self.group_rename.is_some()
            || self.sidebar_hover_card_blocked()
            || window.has_active_dialog(cx)
            || window.has_active_sheet(cx)
            || cx.has_active_drag()
            || self.reorder.borrow().is_some()
            || self.pane_drag.borrow().is_some()
            || self.sidebar_dragging.get();
        if suppressed {
            self.clear_sidebar_card_occlusion(cx);
            return None;
        }
        let tab_id = self.sidebar_hover_card.shown?;
        let Some((tab_index, tab)) = self
            .tabs
            .iter()
            .enumerate()
            .find(|(_, t)| t.tree_id.get() == tab_id)
        else {
            self.clear_sidebar_card_occlusion(cx);
            return None;
        };

        let cfg = cx.global::<Config>();
        let icons = cfg.sidebar_project_icons;
        let show_arrow = cfg.sidebar_group_arrows;
        let is_local = self.can_spawn_locally(cx);
        let sidebar_w = self.sidebar_px(window, cx);
        let rem = window.rem_size().as_f32();
        let title_px = row_metrics::TITLE_REM * rem;
        let dark_popover = crate::ui::presets::surface_is_dark(cx.theme().popover);
        let muted = cx.theme().muted_foreground;
        let success = cx.theme().success;
        let danger = cx.theme().danger;
        let warning = cx.theme().warning;
        let border = cx.theme().border;
        let popover = cx.theme().popover;
        let popover_fg = cx.theme().popover_foreground;
        let radius = cx.theme().radius.min(px(10.));
        let font_family = cx.theme().font_family.clone();
        let mono_family = cx.theme().mono_font_family.clone();

        let title_details = tab.title_details(Some(window), cx);
        let full_title = if title_details.label.trim().is_empty() {
            t_fmt(
                L10nKey::TabUnnamedShell,
                &[("n", &((tab_index + 1).to_string()))],
            )
        } else {
            truncate_graphemes(title_details.label.trim(), MAX_TITLE_GRAPHEMES)
        };

        let host_id = WorkspaceStore::host_of(cx, self.workspace);
        let activities: HashMap<u64, u64> = MachineMirrors::machine(cx, host_id)
            .into_iter()
            .flat_map(|machine| &machine.panes)
            .filter_map(|pane| pane.last_activity_ms().map(|activity| (pane.id, activity)))
            .collect();
        let activity_label_text = if activities.is_empty() {
            None
        } else {
            let now = Local::now().fixed_offset();
            tab.pane
                .leaves()
                .into_iter()
                .filter_map(|leaf| {
                    let id = match leaf {
                        crate::ui::pane::PaneSlot::Ready(view) => {
                            let view = view.read(cx);
                            if view.host_id() != host_id {
                                return None;
                            }
                            view.pane_id
                        }
                        crate::ui::pane::PaneSlot::Connecting(view) => {
                            view.read(cx).spawn.restore_pane?
                        }
                    };
                    activities.get(&id)
                })
                .max()
                .and_then(|at| DateTime::from_timestamp_millis((*at).try_into().ok()?))
                .map(|at| at.with_timezone(&Local).fixed_offset())
                .map(|at| {
                    activity_label(&now, &at)
                        .0
                        .unwrap_or_else(|| t(L10nKey::ScmTimeNow).to_string())
                })
        };

        let leaf = tab.detail_pane(window, cx);
        let (
            flat_repo_info,
            ssh_managed,
            remote_kind,
            remote_display,
            ssh_disconnected,
            git_data,
            shell_program,
            local_cwd_text,
            agent_note_data,
        ) = match leaf.as_ref().map(|l| l.read(cx)) {
            Some(v) => {
                let cache = cx.global::<GitStatusCache>();
                let flat_repo_info = v.git_status_cwd().and_then(|cwd| {
                    let repo = cache.known_repo_for(v.git_host_id(), cwd)??;
                    let name = repo
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| repo.display().to_string());
                    Some((v.host_id().is_local().then_some(repo), name))
                });
                let ssh_managed = v.ssh_spec().is_some_and(|s| s.managed.is_some());
                let remote = v.remote_context();
                let remote_kind = remote.as_ref().map(|r| r.kind);
                let remote_display = remote.as_ref().map(|r| r.display_target());
                let ssh_disconnected = v.ssh_disconnected();
                let git_data = v.git_status(cx).map(|git| {
                    let is_worktree = v.git_status_cwd().is_some_and(|cwd| {
                        let host = v.git_host_id();
                        match (
                            cache.repo_root_for(host, cwd),
                            cache.known_repo_for(host, cwd),
                        ) {
                            (Some(root), Some(Some(home))) => root != home.as_path(),
                            _ => false,
                        }
                    });
                    (git, is_worktree)
                });
                let shell_program = v.shell_spec().map(|s| s.program);
                let local_cwd_text = v.effective_cwd().map(|cwd| {
                    let home = v.display_home(cx);
                    let text = cwd.display().to_string();
                    abbreviate_home(&text, home.as_deref()).into_owned()
                });
                let agent_note_data = (v.agent().is_some()).then(|| {
                    let msg = v.agent_session().and_then(|s| s.message);
                    let latest = v
                        .agent_turns()
                        .into_iter()
                        .rev()
                        .map(|t| t.text)
                        .find(|s| !s.trim().is_empty());
                    (msg, latest)
                });
                (
                    flat_repo_info,
                    ssh_managed,
                    remote_kind,
                    remote_display,
                    ssh_disconnected,
                    git_data,
                    shell_program,
                    local_cwd_text,
                    agent_note_data,
                )
            }
            None => (None, false, None, None, false, None, None, None, None),
        };
        let agent_badge = tab.focused_agent_badge(Some(window), cx);
        let agent = agent_badge.agent;
        let agent_indicator = agent_badge.indicator();
        let fg_app = tab.foreground_app(Some(window), cx);
        let avatar = TabAvatar::choose(agent, fg_app);
        let claude_product_icon = super::sidebar_agent_icons::selected_claude_icon(cx);

        // Project / group row.
        let keys = self.sidebar_group_keys(cx);
        let sections = self.sidebar_sections(&keys, cx);
        let section_info = sections
            .iter()
            .find(|s| s.tabs.contains(&tab_index))
            .and_then(|s| s.name.clone().map(|name| (s.key.clone(), name)));
        let project_row = match section_info {
            Some((sec_key, derived_name)) => {
                let shown = effective_group_name(cx.global::<Config>(), &sec_key, derived_name);
                let is_ssh_group = sec_key.as_deref().and_then(ssh_hop_group_target).is_some();
                let mark = match sec_key.as_deref() {
                    None => Icon::new(IconName::Inbox)
                        .size(px(ICON_PX))
                        .text_color(muted)
                        .into_any_element(),
                    Some(root) if icons == SidebarProjectIcons::Auto => {
                        let local_root = (is_local && !is_ssh_group).then_some(root);
                        crate::ui::project_icons::project_icon_sized(
                            local_root,
                            &shown,
                            PROJECT_ICON_PX,
                            window,
                            cx,
                        )
                    }
                    Some(_) => Icon::empty()
                        .path(group_folder_icon(show_arrow, false))
                        .size(px(ICON_PX))
                        .text_color(muted)
                        .into_any_element(),
                };
                Some(fact_row(
                    mark,
                    div()
                        .text_xs()
                        .text_color(popover_fg)
                        .truncate()
                        .child(shown)
                        .into_any_element(),
                ))
            }
            None if cx.global::<Config>().sidebar_grouping == SidebarGrouping::None => {
                flat_repo_info.map(|(local_root, name)| {
                    let mark = if icons == SidebarProjectIcons::Auto {
                        crate::ui::project_icons::project_icon_sized(
                            local_root.as_deref(),
                            &name,
                            PROJECT_ICON_PX,
                            window,
                            cx,
                        )
                    } else {
                        Icon::empty()
                            .path("icons/folder.svg")
                            .size(px(ICON_PX))
                            .text_color(muted)
                            .into_any_element()
                    };
                    fact_row(
                        mark,
                        div()
                            .text_xs()
                            .text_color(popover_fg)
                            .truncate()
                            .child(name)
                            .into_any_element(),
                    )
                })
            }
            None => None,
        };

        // Remote host row (SSH / WSL / remote workspace only).
        let host_label = format_remote_host(
            title_details.ssh_target.as_deref(),
            ssh_managed,
            remote_kind,
            remote_display.as_deref(),
        );
        let host_row = host_label.map(|host| {
            fact_row(
                svg()
                    .path("icons/machine-remote.svg")
                    .size(px(ICON_PX))
                    .text_color(muted)
                    .into_any_element(),
                div()
                    .text_xs()
                    .text_color(muted)
                    .truncate()
                    .child(host)
                    .into_any_element(),
            )
        });

        // SSH disconnected warning.
        let warning_row = ssh_disconnected.then(|| {
            fact_row(
                svg()
                    .path("icons/github/alert.svg")
                    .size(px(ICON_PX))
                    .text_color(warning)
                    .into_any_element(),
                div()
                    .text_xs()
                    .text_color(warning)
                    .child(t(L10nKey::SidebarHoverSshDisconnected))
                    .into_any_element(),
            )
        });

        let card_w =
            (window.viewport_size().width.as_f32() - sidebar_w - 24.).clamp(180., CARD_MAX_W);
        // Subtract border (2px), horizontal padding, icon column, and gap so
        // unbroken paths and branch names wrap inside the card.
        let content_w = (card_w - 2. - 2. * CARD_PAD_X - ICON_COL_W - ICON_GAP).max(80.);

        // Git branch + diff counts (+ Worktree hint when in a linked worktree).
        let git_row = git_data.map(|(git, is_worktree)| {
            let mut line = h_flex()
                .w_full()
                .min_w_0()
                .flex_wrap()
                .items_center()
                .gap_x(px(6.))
                .gap_y(px(2.))
                .text_xs()
                .text_color(muted)
                .child(
                    div()
                        .min_w_0()
                        .max_w(px(content_w))
                        .whitespace_normal()
                        .text_color(popover_fg)
                        .child(git.branch),
                );
            if git.added > 0 {
                line = line.child(div().text_color(success).child(format!("+{}", git.added)));
            }
            if git.removed > 0 {
                line = line.child(div().text_color(danger).child(format!("−{}", git.removed)));
            }
            if is_worktree {
                line = line.child(
                    div()
                        .text_color(muted)
                        .child(format!("· {}", t(L10nKey::SidebarHoverWorktree))),
                );
            }
            fact_row(
                svg()
                    .path("icons/git-branch.svg")
                    .size(px(ICON_PX))
                    .text_color(muted)
                    .into_any_element(),
                line.into_any_element(),
            )
        });

        // Agent / Host app / Shell row.
        let runtime_row = match avatar {
            TabAvatar::Agent(agent) => {
                let artwork = super::sidebar_agent_icons::selected_product_icon(
                    agent,
                    &claude_product_icon,
                    cx.global::<Config>(),
                );
                fact_row(
                    super::sidebar_agent_icons::agent_icon(agent, artwork, 16., cx),
                    div()
                        .text_xs()
                        .text_color(popover_fg)
                        .truncate()
                        .child(agent.display_name())
                        .into_any_element(),
                )
            }
            TabAvatar::App(ForegroundApp::Herdr) => {
                let label = match agent {
                    Some(nested) => format!("Herdr · {}", nested.display_name()),
                    None => "Herdr".to_string(),
                };
                fact_row(
                    img("icons/herdr.svg")
                        .size(px(PROJECT_ICON_PX))
                        .rounded_full()
                        .into_any_element(),
                    div()
                        .text_xs()
                        .text_color(popover_fg)
                        .truncate()
                        .child(label)
                        .into_any_element(),
                )
            }
            TabAvatar::Terminal => {
                let shell = match shell_program {
                    Some(program) => crate::core::shells::default_shell_name(Some(&program)),
                    None => self.default_shell_label(cx),
                };
                fact_row(
                    svg()
                        .path("icons/terminal.svg")
                        .size(px(ICON_PX))
                        .text_color(muted)
                        .into_any_element(),
                    div()
                        .text_xs()
                        .text_color(muted)
                        .truncate()
                        .child(shell)
                        .into_any_element(),
                )
            }
        };

        // Agent status row (agent sessions only).
        let status_row = agent_indicator.map(|state| {
            if let Some(SidebarStatus { state, path, color }) =
                SidebarStatus::resolve(state, dark_popover)
            {
                let text_color: gpui::Hsla = if state == StatusIndicator::Unknown {
                    muted
                } else {
                    color.into()
                };
                fact_row(
                    self.session_status_icon(
                        path,
                        (state == StatusIndicator::Working).then_some(3.),
                        15.,
                        color,
                    )
                    .into_any_element(),
                    div()
                        .text_xs()
                        .text_color(text_color)
                        .child(state.label())
                        .into_any_element(),
                )
            } else {
                fact_row(
                    svg()
                        .path(StatusIndicator::Idle.icon_path())
                        .size(px(12.))
                        .text_color(muted)
                        .into_any_element(),
                    div()
                        .text_xs()
                        .text_color(muted)
                        .child(StatusIndicator::Idle.label())
                        .into_any_element(),
                )
            }
        });

        // Session composition row (only when multi-pane or has open docs).
        let pane_count = tab.pane.leaves().len();
        let doc_count = tab.code.as_ref().map_or(0, |code| code.files.len());
        let composition_row = format_composition(pane_count, doc_count).map(|label| {
            let icon_path = if pane_count > 1 {
                "icons/split-right.svg"
            } else {
                "icons/file.svg"
            };
            fact_row(
                svg()
                    .path(icon_path)
                    .size(px(ICON_PX))
                    .text_color(muted)
                    .into_any_element(),
                div()
                    .text_xs()
                    .text_color(muted)
                    .child(label)
                    .into_any_element(),
            )
        });

        // Footer context: full working directory + latest agent message/prompt.
        let is_ssh = title_details.ssh_target.is_some();
        let cwd_text = if is_ssh {
            // Never leak a local ssh client's cwd for an SSH session.
            title_details
                .context
                .clone()
                .filter(|s| !s.trim().is_empty())
        } else {
            local_cwd_text
        };
        let agent_note =
            agent_note_data
                .filter(|_| agent.is_some())
                .and_then(|(message, latest_turn)| {
                    format_agent_note(message.as_deref(), latest_turn.as_deref(), &full_title)
                });

        let has_footer = cwd_text.is_some() || agent_note.is_some();

        let card = v_flex()
            .debug_selector(|| "sidebar-hover-card".into())
            .w(px(card_w))
            .overflow_hidden()
            .font_family(font_family)
            .bg(popover)
            .text_color(popover_fg)
            .border_1()
            .border_color(border.opacity(0.65))
            .rounded(radius)
            .shadow_md()
            .px(px(CARD_PAD_X))
            .py(px(10.))
            .gap(px(6.))
            .child(
                h_flex()
                    .w_full()
                    .min_w_0()
                    .items_baseline()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .whitespace_normal()
                            .text_size(px(title_px))
                            .font_weight(FontWeight::MEDIUM)
                            .line_height(px(1.3 * rem))
                            .child(full_title),
                    )
                    .when_some(activity_label_text, |row, age| {
                        row.child(
                            div()
                                .flex_shrink_0()
                                .whitespace_nowrap()
                                .text_xs()
                                .text_color(muted)
                                .child(age),
                        )
                    }),
            )
            .child(
                v_flex()
                    .w_full()
                    .gap(px(5.))
                    .children(project_row)
                    .children(host_row)
                    .children(warning_row)
                    .children(git_row)
                    .child(runtime_row)
                    .children(status_row)
                    .children(composition_row),
            )
            .when(has_footer, |card| {
                card.child(div().w_full().h(px(1.)).bg(border.opacity(0.5)).my(px(2.)))
                    .child(
                        v_flex()
                            .w_full()
                            .gap(px(4.))
                            .when_some(cwd_text, |footer, cwd| {
                                footer.child(fact_row(
                                    svg()
                                        .path("icons/folder.svg")
                                        .size(px(FOOTER_ICON_PX))
                                        .text_color(muted)
                                        .into_any_element(),
                                    div()
                                        .w_full()
                                        .min_w_0()
                                        .max_w(px(content_w))
                                        .whitespace_normal()
                                        .font_family(mono_family)
                                        .text_size(rems(11. / 16.))
                                        .line_height(px(1.2 * rem))
                                        .text_color(muted)
                                        .child(cwd)
                                        .into_any_element(),
                                ))
                            })
                            .when_some(agent_note, |footer, (is_message, text)| {
                                let lead = if is_message {
                                    svg()
                                        .path("icons/circle-info.svg")
                                        .size(px(FOOTER_ICON_PX))
                                        .text_color(muted)
                                        .into_any_element()
                                } else {
                                    div()
                                        .text_xs()
                                        .text_color(muted)
                                        .line_height(px(1.1 * rem))
                                        .child("›")
                                        .into_any_element()
                                };
                                footer.child(fact_row(
                                    lead,
                                    div()
                                        .w_full()
                                        .min_w_0()
                                        .max_w(px(content_w))
                                        .whitespace_normal()
                                        .text_xs()
                                        .text_color(muted)
                                        .line_height(px(1.2 * rem))
                                        .child(text)
                                        .into_any_element(),
                                ))
                            }),
                    )
            });

        let positioner = SidebarHoverCardPositioner {
            tab_id,
            sidebar_bounds: self.sidebar_hover_card.sidebar_bounds.clone(),
            list_bounds: self.sidebar_hover_card.list_bounds.clone(),
            row_bounds: self.sidebar_hover_card.row_bounds.clone(),
            last_occlusion: self.sidebar_hover_card.last_occlusion.clone(),
            #[cfg(windows)]
            html_preview: self.editor.html.clone(),
            child: card.into_any_element(),
        };

        Some(deferred(positioner).with_priority(2).into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::i18n::set_locale;
    use gpui::size;

    #[test]
    fn positions_card_right_of_sidebar_and_clamps_to_viewport() {
        let viewport = size(px(1200.), px(700.));
        let row = Bounds::new(point(px(4.), px(120.)), size(px(232.), px(48.)));
        let card = size(px(300.), px(180.));

        assert_eq!(
            position_hover_card(px(240.), row, card, viewport, px(8.), px(8.)),
            point(px(248.), px(120.))
        );

        let low_row = Bounds::new(point(px(4.), px(640.)), size(px(232.), px(48.)));
        assert_eq!(
            position_hover_card(px(240.), low_row, card, viewport, px(8.), px(8.)),
            point(px(248.), px(512.))
        );

        let narrow = size(px(480.), px(220.));
        assert_eq!(
            position_hover_card(px(240.), low_row, card, narrow, px(8.), px(8.)),
            point(px(172.), px(32.))
        );
    }

    #[test]
    fn formats_agent_note_with_dedup_priority_and_grapheme_truncation() {
        assert_eq!(
            format_agent_note(Some("  Approve   edit? "), Some("prompt"), "Title"),
            Some((true, "Approve edit?".into()))
        );
        assert_eq!(
            format_agent_note(Some("   "), Some("  Fix   sidebar\nlayout "), "Title"),
            Some((false, "Fix sidebar layout".into()))
        );
        assert_eq!(
            format_agent_note(None, Some("Fix  sidebar"), "Fix sidebar"),
            None
        );

        let emojis = "🧪".repeat(MAX_NOTE_GRAPHEMES + 5);
        let (_, truncated) = format_agent_note(None, Some(&emojis), "Other").unwrap();
        assert_eq!(truncated.graphemes(true).count(), MAX_NOTE_GRAPHEMES + 1);
        assert!(truncated.ends_with('…'));
    }

    #[test]
    fn formats_composition_across_locales() {
        set_locale("en");
        assert_eq!(format_composition(1, 0), None);
        assert_eq!(format_composition(2, 0).as_deref(), Some("2 panes"));
        assert_eq!(format_composition(1, 1).as_deref(), Some("1 document"));
        assert_eq!(
            format_composition(3, 2).as_deref(),
            Some("3 panes · 2 documents")
        );

        set_locale("zh-CN");
        assert_eq!(
            format_composition(2, 1).as_deref(),
            Some("2 个分屏 · 1 个文档")
        );

        set_locale("ja-JP");
        assert_eq!(
            format_composition(2, 1).as_deref(),
            Some("2 ペイン · 1 ドキュメント")
        );
        set_locale("en");
    }

    #[test]
    fn formats_remote_host_only_for_remote_sessions() {
        assert_eq!(format_remote_host(None, false, None, None), None);
        assert_eq!(
            format_remote_host(Some("prod-web"), false, None, None).as_deref(),
            Some("prod-web")
        );
        assert_eq!(
            format_remote_host(Some("prod-web"), true, Some(RemoteKind::NativeSsh), None)
                .as_deref(),
            Some("prod-web · Hitty Server")
        );
        assert_eq!(
            format_remote_host(None, false, Some(RemoteKind::Wsl), Some("Ubuntu")).as_deref(),
            Some("Ubuntu · WSL")
        );
    }

    #[gpui::test]
    fn hover_card_shows_beside_sidebar_switches_fast_and_dismisses_cleanly(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::core::cli_agent::{AgentSessionState, AgentStatus, CLIAgent};
        use crate::daemon::protocol::DaemonMsg;
        use crate::ui::app::{Tab, test_window::harness};
        use crate::ui::pane::{Pane, PaneSlot};

        let (app, mut vcx) = harness(cx);
        vcx.simulate_resize(size(px(1000.), px(640.)));
        let (v0, mut s0) =
            vcx.update(|window, cx| crate::terminal::view::quiet_test_pane(1, window, cx));
        let (v1, mut s1) =
            vcx.update(|window, cx| crate::terminal::view::quiet_test_pane(2, window, cx));
        DaemonMsg::Agent(Some(CLIAgent::Claude))
            .encode(&mut s0)
            .unwrap();
        DaemonMsg::AgentStatus(Some(AgentSessionState {
            status: AgentStatus::Waiting,
            message: Some("Allow command?".into()),
            rich: true,
            ..Default::default()
        }))
        .encode(&mut s0)
        .unwrap();
        DaemonMsg::Output(b"\x1b]0;First task\x07".to_vec())
            .encode(&mut s0)
            .unwrap();
        DaemonMsg::Output(b"\x1b]0;Second shell\x07".to_vec())
            .encode(&mut s1)
            .unwrap();

        app.update(&mut vcx, |app, cx| {
            let cfg = cx.global_mut::<Config>();
            cfg.tab_bar_position = crate::core::config::TabBarPosition::Left;
            cfg.sidebar_grouping = SidebarGrouping::None;
            app.tabs = vec![
                Tab::new(Pane::leaf(PaneSlot::Ready(v0))),
                Tab::new(Pane::leaf(PaneSlot::Ready(v1))),
            ];
            app.active = 0;
            cx.notify();
        });
        vcx.run_until_parked();

        let sidebar = vcx.debug_bounds("session-sidebar").unwrap();
        let row0 = vcx.debug_bounds("sidebar-tab-row-0").unwrap();
        let row1 = vcx.debug_bounds("sidebar-tab-row-1").unwrap();

        // Hover row 0: card waits SHOW_DELAY before appearing.
        vcx.simulate_mouse_move(row0.center(), None, gpui::Modifiers::none());
        vcx.background_executor
            .advance_clock(Duration::from_millis(200));
        vcx.run_until_parked();
        assert!(vcx.debug_bounds("sidebar-hover-card").is_none());

        vcx.background_executor
            .advance_clock(Duration::from_millis(250));
        vcx.run_until_parked();
        let card0 = vcx
            .debug_bounds("sidebar-hover-card")
            .expect("hover card should appear after SHOW_DELAY");
        assert!(
            card0.left() >= sidebar.right(),
            "card {:?} must sit right of sidebar {:?}",
            card0,
            sidebar
        );

        // Moving directly to row 1 switches immediately without waiting SHOW_DELAY.
        let tab1_id = app.read_with(&vcx, |app, _| app.tabs[1].tree_id.get());
        vcx.simulate_mouse_move(row1.center(), None, gpui::Modifiers::none());
        vcx.run_until_parked();
        assert_eq!(
            app.read_with(&vcx, |app, _| app.sidebar_hover_card.shown),
            Some(tab1_id)
        );
        assert!(vcx.debug_bounds("sidebar-hover-card").is_some());

        // Moving outside the sidebar dismisses immediately.
        vcx.simulate_mouse_move(point(px(600.), px(200.)), None, gpui::Modifiers::none());
        vcx.run_until_parked();
        assert!(vcx.debug_bounds("sidebar-hover-card").is_none());

        // Re-open on row 0, then clicking dismisses.
        vcx.simulate_mouse_move(row0.center(), None, gpui::Modifiers::none());
        vcx.background_executor
            .advance_clock(SHOW_DELAY + Duration::from_millis(50));
        vcx.run_until_parked();
        assert!(vcx.debug_bounds("sidebar-hover-card").is_some());
        vcx.simulate_click(row0.center(), gpui::Modifiers::none());
        vcx.run_until_parked();
        assert!(vcx.debug_bounds("sidebar-hover-card").is_none());

        // Move off row 0 and back, then opening Settings suppresses the card.
        vcx.simulate_mouse_move(point(px(600.), px(200.)), None, gpui::Modifiers::none());
        vcx.run_until_parked();
        vcx.simulate_mouse_move(row0.center(), None, gpui::Modifiers::none());
        vcx.background_executor
            .advance_clock(SHOW_DELAY + Duration::from_millis(50));
        vcx.run_until_parked();
        assert!(vcx.debug_bounds("sidebar-hover-card").is_some());
        app.update_in(&mut vcx, |app, window, cx| {
            app.open_settings_section(crate::ui::settings::SettingsSection::WindowTabs, window, cx);
        });
        vcx.run_until_parked();
        assert!(vcx.debug_bounds("sidebar-hover-card").is_none());
        app.update_in(&mut vcx, |app, window, cx| {
            app.close_settings_checked(window, cx);
        });
        vcx.run_until_parked();

        // Switching to top tab bar suppresses the card.
        vcx.simulate_mouse_move(point(px(600.), px(200.)), None, gpui::Modifiers::none());
        vcx.run_until_parked();
        vcx.simulate_mouse_move(row0.center(), None, gpui::Modifiers::none());
        vcx.background_executor
            .advance_clock(SHOW_DELAY + Duration::from_millis(50));
        vcx.run_until_parked();
        assert!(vcx.debug_bounds("sidebar-hover-card").is_some());
        app.update(&mut vcx, |_, cx| {
            cx.global_mut::<Config>().tab_bar_position = crate::core::config::TabBarPosition::Top;
            cx.notify();
        });
        vcx.run_until_parked();
        assert!(vcx.debug_bounds("sidebar-hover-card").is_none());

        // Switch back to left sidebar and verify hovering the close button hides the card.
        app.update(&mut vcx, |_, cx| {
            cx.global_mut::<Config>().tab_bar_position = crate::core::config::TabBarPosition::Left;
            cx.notify();
        });
        vcx.run_until_parked();
        let row0 = vcx.debug_bounds("sidebar-tab-row-0").unwrap();
        vcx.simulate_mouse_move(point(px(600.), px(200.)), None, gpui::Modifiers::none());
        vcx.run_until_parked();
        vcx.simulate_mouse_move(row0.center(), None, gpui::Modifiers::none());
        vcx.background_executor
            .advance_clock(SHOW_DELAY + Duration::from_millis(50));
        vcx.run_until_parked();
        assert!(vcx.debug_bounds("sidebar-hover-card").is_some());
        app.update(&mut vcx, |app, cx| {
            app.sidebar_hover_card.set_close_hovered(true, cx);
        });
        vcx.run_until_parked();
        assert!(vcx.debug_bounds("sidebar-hover-card").is_none());
    }
}
