use chrono::{DateTime, Datelike as _, FixedOffset, Local};
use gpui::{
    Animation, AnimationExt as _, AnyElement, Axis, Bounds, ClickEvent, Context, Div, FontWeight,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, SharedString, Stateful,
    Window, canvas, deferred, div, ease_out_quint, linear_color_stop, linear_gradient, point,
    prelude::*, px, size,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::Input;
use gpui_component::menu::{
    ContextMenu, ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem,
};
use gpui_component::{ActiveTheme as _, Icon, IconName, Sizable as _, h_flex, v_flex};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use std::path::{Path, PathBuf};

use crate::core::config::{Config, SidebarGrouping, SidebarProjectIcons};
use crate::core::session::WorkspaceStore;
use crate::daemon::protocol::RemoteKind;
use crate::terminal::git_status::GitStatusCache;
use crate::ui::app::{HittyApp, TITLE_BAR_HEIGHT};
use crate::ui::hints::tab_badge_label;
use crate::ui::i18n::{L10nKey, t, t_fmt};
use crate::ui::reorder::{self, Reorder, Surface};
use crate::ui::right_panel::RESIZE_HANDLE_WIDTH;
use crate::ui::status_indicator::StatusIndicator;
use crate::ui::tab_strip::{
    DragTab, REORDER_SLIDE_MS, TabAvatar, abbreviate_home, elide_keep_edges, elide_label,
    elide_path_keep_tail, measure_text,
};

pub(crate) const MIN_SIDEBAR_WIDTH: f32 = 180.;

const GRAB_HANDLE_W: f32 = 48.;

const ROW_GAP: f32 = 2.;
const MINUTE_MS: i64 = 60_000;
const HOUR_MS: i64 = 60 * MINUTE_MS;
const DAY_MS: i64 = 24 * HOUR_MS;

pub(super) fn activity_label(
    now: &DateTime<FixedOffset>,
    at: &DateTime<FixedOffset>,
) -> (Option<String>, Option<i64>) {
    let age = (now.timestamp_millis() - at.timestamp_millis()).max(0);
    if age < MINUTE_MS {
        return (None, Some(at.timestamp_millis() + MINUTE_MS));
    }
    let (label, interval) = if age < HOUR_MS {
        (format!("{}m", age / MINUTE_MS), MINUTE_MS)
    } else if age < DAY_MS {
        (format!("{}h", age / HOUR_MS), HOUR_MS)
    } else if age < 7 * DAY_MS {
        (format!("{}d", age / DAY_MS), DAY_MS)
    } else {
        let pattern = if now.year() == at.year() {
            "%-m/%-d"
        } else {
            "%Y-%m-%d"
        };
        return (Some(at.format(pattern).to_string()), None);
    };
    (
        Some(label),
        Some(at.timestamp_millis() + (age / interval + 1) * interval),
    )
}

// Match workspace_head: 5px outer inset + 6px button padding + half its 20px avatar.
const LEADING_ICON_CENTER: f32 = 21.;

/// The row chrome the text budget has to be measured around. These are the
/// numbers the layout below is built from, not a second guess at it — a row
/// that elides against a budget wider than it really has falls back to CSS
/// truncation, which drops the tail this whole module exists to keep.
pub(super) mod row_metrics {
    pub(super) use crate::ui::project_icons::SIZE as MARK;

    /// `border_r_1` on the sidebar itself.
    pub(super) const BORDER: f32 = 1.;
    pub(super) const LIST_PAD: f32 = 4.;
    pub(super) const ROW_PAD: f32 = super::LEADING_ICON_CENTER - LIST_PAD - MARK / 2.;
    pub(super) const CHEVRON: f32 = 16.;
    pub(super) const GROUP_INDENT: f32 = MARK + 10.;
    pub(super) const AVATAR: f32 = 16.;
    pub(super) const GAP: f32 = 8.;
    pub(super) const BADGE: f32 = 20.;
    pub(super) const META_GAP: f32 = 5.;
    pub(super) const BRANCH_ICON: f32 = 12.;
    pub(in crate::ui) const TITLE_REM: f32 = 0.8125;

    /// What a row can spend on text, before the badge is taken out.
    pub(super) const fn text_budget(width: f32) -> f32 {
        width - BORDER - 2. * LIST_PAD - 2. * ROW_PAD
    }
}

/// Use the same logical pixel sizes for drawing and the Window & Tabs controls.
pub(super) fn sidebar_title_sizes(config: &Config) -> (f32, f32) {
    (
        13. + config.sidebar_group_font_offset as f32,
        row_metrics::TITLE_REM * config.ui_font_size + config.sidebar_session_font_offset as f32,
    )
}

#[derive(Clone)]
pub(crate) struct DragGroup;

impl Render for DragGroup {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

impl HittyApp {
    fn sidebar_folders<'a>(&self, cx: &'a gpui::App) -> &'a [PathBuf] {
        if self.can_spawn_locally(cx)
            && cx.global::<Config>().sidebar_grouping != SidebarGrouping::None
        {
            WorkspaceStore::sidebar_folders(cx, self.workspace)
        } else {
            &[]
        }
    }

    fn sidebar_folder_is_visible(&self, path: &Path) -> bool {
        self.sidebar_dir_cache.borrow().get(path) != Some(&false)
    }

    /// Whether the left sidebar has open tabs or local folders to display.
    pub(crate) fn sidebar_has_content(&self, cx: &gpui::App) -> bool {
        !self.tabs.is_empty()
            || self
                .sidebar_folders(cx)
                .iter()
                .any(|path| self.sidebar_folder_is_visible(path))
    }

    /// Checks directory existence even when there are no tabs to open the rail.
    pub(crate) fn probe_empty_sidebar_dirs(&self, cx: &mut Context<Self>) {
        if self.tabs.is_empty() {
            self.probe_sidebar_dirs(&[], cx);
        }
    }

    /// Keep the directory header visible while its existence check completes.
    pub(crate) fn retain_sidebar_dir_before_close(&self, index: usize, cx: &mut gpui::App) {
        let cfg = cx.global::<Config>();
        if cfg.sidebar_grouping == SidebarGrouping::None || !self.can_spawn_locally(cx) {
            return;
        }
        let Some(path) = self.tabs[index].sidebar_group.borrow().clone() else {
            return;
        };
        if path.as_os_str().is_empty() || ssh_hop_group_target(&path).is_some() {
            return;
        }
        self.sidebar_dir_cache.borrow_mut().remove(&path);
        self.sidebar_dir_probes.borrow_mut().invalidate(&path);
        WorkspaceStore::remember_sidebar_folders(cx, self.workspace, [path]);
    }

    /// Whether the tab rail is on screen — the same three conditions `render`
    /// assembles the layout from, in one place the panel opposite can ask.
    pub(crate) fn sidebar_open(&self, cx: &gpui::App) -> bool {
        cx.global::<Config>().tab_bar_position == crate::core::config::TabBarPosition::Left
            && self.sidebar_has_content(cx)
            && !self.sidebar_collapsed
    }

    /// What the right panel has reserved, from the sidebar's point of view.
    pub(crate) fn right_panel_floor(&self, cx: &gpui::App) -> f32 {
        if self.right_panel_open(cx) {
            crate::ui::right_panel::MIN_WIDTH
        } else {
            0.
        }
    }

    pub(crate) fn sidebar_max_px(&self, window: &Window, cx: &gpui::App) -> f32 {
        crate::ui::app::side_panel_max(
            window.viewport_size().width.as_f32(),
            MIN_SIDEBAR_WIDTH,
            self.right_panel_floor(cx) + self.document_floor(cx),
        )
    }

    /// How wide the sidebar is drawn, given the live cell and the cap the rest
    /// of the window leaves it. Read here rather than clamped at each caller so
    /// the document column's budget and the sidebar itself can never disagree
    /// about how much width is already spoken for.
    pub(crate) fn sidebar_px(&self, window: &Window, cx: &gpui::App) -> f32 {
        self.sidebar_width
            .get()
            .clamp(MIN_SIDEBAR_WIDTH, self.sidebar_max_px(window, cx))
    }

    pub(crate) fn tab_sidebar(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let active = self.active;
        let sf = cx.global::<crate::ui::presets::Surfaces>().sidebar;
        let show_badges = self.mod_hint_badges;
        let icons = cx.global::<Config>().sidebar_project_icons;
        let show_agent_names = cx.global::<Config>().sidebar_agent_names;
        let show_status_text = cx.global::<Config>().sidebar_agent_status_text;
        let dark_sidebar = crate::ui::presets::surface_is_dark(cx.theme().sidebar);
        let claude_product_icon = super::sidebar_agent_icons::selected_claude_icon(cx);
        let width = self.sidebar_px(window, cx);
        let host = WorkspaceStore::host_of(cx, self.workspace);
        let activities: HashMap<u64, u64> =
            crate::ui::machine_mirror::MachineMirrors::machine(cx, host)
                .into_iter()
                .flat_map(|machine| &machine.panes)
                .filter_map(|pane| pane.last_activity_ms().map(|activity| (pane.id, activity)))
                .collect();
        let now = Local::now().fixed_offset();
        let mut next_activity_refresh: Option<i64> = None;
        let query = self.sidebar_search.read(cx).value().trim().to_lowercase();
        // Use the last painted bounds when measuring the hovered title. Letting
        // the close button clip an already elided title would add a second ellipsis.
        let hovered_row = self
            .sidebar_slots
            .borrow()
            .iter()
            .position(|bounds| bounds.contains(&window.mouse_position()));
        // Blanked here, written again from paint: a row filtered out by the
        // search — or hidden with its collapsed group — must leave no rectangle
        // behind for a pane to be dropped between.
        *self.sidebar_slots.borrow_mut() = vec![Bounds::default(); self.tabs.len()];
        self.sidebar_hover_card.begin_frame();
        // Every group drops itself when its rows filter out, so a query that
        // matches nothing left the sidebar showing only its own search box.
        let mut any_rows = false;

        let mut list = v_flex()
            .id("tab-sidebar-list")
            .track_scroll(&self.sidebar_scroll)
            .on_scroll_wheel(cx.listener(|this, _, _, cx| {
                this.sidebar_hover_card.dismiss_now(cx);
            }))
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scroll()
            .px(px(row_metrics::LIST_PAD))
            .py_1p5()
            .gap(px(ROW_GAP));

        let keys: Rc<Vec<Option<PathBuf>>> = Rc::new(self.sidebar_group_keys(cx));
        // Fold updates save config. Doing that here re-enters render, so the
        // reveal waits until this frame has finished painting.
        self.schedule_path_open_reveal(window, cx);
        let is_local = self.can_spawn_locally(cx);
        if is_local && cx.global::<Config>().sidebar_grouping != SidebarGrouping::None {
            let known = self.sidebar_folders(cx);
            let missing = keys
                .iter()
                .flatten()
                .filter(|path| {
                    path.to_str().is_some()
                        && !path.as_os_str().is_empty()
                        && ssh_hop_group_target(path).is_none()
                        && !known.contains(path)
                })
                .cloned()
                .collect::<Vec<_>>();
            if !missing.is_empty() {
                let workspace = self.workspace;
                let app = cx.weak_entity();
                cx.defer(move |cx| {
                    if WorkspaceStore::remember_sidebar_folders(cx, workspace, missing) {
                        let _ = app.update(cx, |_, cx| cx.notify());
                    }
                });
            }
        }
        let pinned_cfg: Rc<Vec<String>> = Rc::new(self.sidebar_pinned_groups(cx).to_vec());
        self.probe_sidebar_dirs(&keys, cx);
        let sections = self.sidebar_sections(&keys, cx);
        let headed_keys: Vec<String> = sections
            .iter()
            .filter(|s| s.name.is_some())
            .map(|s| group_name_key(&s.key))
            .collect();
        let all_collapsed = !headed_keys.is_empty()
            && headed_keys
                .iter()
                .all(|k| cx.global::<Config>().sidebar_collapsed_groups.contains(k));

        // ⌘N runs ActivateTabN, which goes through `activate_visual` — the
        // Nth row as the sidebar lays it out, not the Nth tab in `self.tabs`.
        // The badge has to be read off the same order or it names a chord that
        // opens a different tab, so take it from `visual_tab_order` rather than
        // flattening `sections` a second time here.
        let badge_pos: Vec<usize> = {
            let mut pos = vec![0usize; self.tabs.len()];
            for (n, i) in self.visual_tab_order(cx).into_iter().enumerate() {
                pos[i] = n;
            }
            pos
        };

        // The row shows an elided title and a branch; the filter used to read
        // only the elided title, so typing the branch you can see, or the part
        // of the path the row dropped, matched nothing. The label is built
        // here only when there is a query to match it against — the rows
        // themselves elide against measured width and no longer need it.
        let visible_by_section: Vec<Vec<usize>> = sections
            .iter()
            .map(|s| {
                s.tabs
                    .iter()
                    .copied()
                    .filter(|&i| {
                        query.is_empty()
                            || self
                                .tab_label(&self.tabs[i], i, Some(window), cx)
                                .to_lowercase()
                                .contains(&query)
                            || self.tabs[i]
                                .leaf_title(Some(window), cx)
                                .to_lowercase()
                                .contains(&query)
                            || self.tabs[i]
                                .title_details(Some(window), cx)
                                .context
                                .is_some_and(|context| context.to_lowercase().contains(&query))
                            || self.tabs[i]
                                .git_status(Some(window), cx)
                                .is_some_and(|g| g.branch.to_lowercase().contains(&query))
                    })
                    .collect()
            })
            .collect();

        let pointer = window.mouse_position();
        // Measure with the same sizes, family and weights as the painted labels.
        let font = gpui::Font {
            family: cx.theme().font_family.clone(),
            features: Default::default(),
            fallbacks: None,
            weight: Default::default(),
            style: Default::default(),
        };
        let rem = window.rem_size().as_f32();
        let config = cx.global::<Config>();
        let group_offset = config.sidebar_group_font_offset as f32;
        let session_offset = config.sidebar_session_font_offset as f32;
        let (group_size, title_size) = sidebar_title_sizes(config);
        let meta_size = 0.75 * rem + session_offset;
        let compact_activity_width = measure_text(&window.text_system(), &font, meta_size, "59m")
            .max(crate::ui::tab_strip::MIN_TARGET);
        let month_day_width = measure_text(&window.text_system(), &font, meta_size, "88/88")
            .max(compact_activity_width);
        let full_date_width = measure_text(&window.text_system(), &font, meta_size, "8888-88-88")
            .max(month_day_width);
        let rendered = |ix: &usize| {
            !visible_by_section[*ix].is_empty()
                || (sections[*ix].key.is_some()
                    && sections[*ix].tabs.is_empty()
                    && query.is_empty())
        };
        let pinned_slots: Vec<usize> = (0..sections.len())
            .filter(|&ix| sections[ix].key.is_some() && sections[ix].pinned)
            .filter(rendered)
            .collect();
        let pinned_groups = pinned_slots.len();
        let pinned_group_slots: Rc<RefCell<Vec<Bounds<Pixels>>>> =
            Rc::new(RefCell::new(vec![Bounds::default(); pinned_groups]));
        let pinned_bounds_seen: Rc<RefCell<Vec<bool>>> =
            Rc::new(RefCell::new(vec![false; pinned_groups]));
        let pinned_preview = reorder::preview(
            &self.reorder,
            &Surface::PinnedGroups,
            pinned_groups,
            pointer,
        );
        let pinned_roots: Vec<PathBuf> = pinned_slots
            .iter()
            .filter_map(|&ix| sections[ix].key.clone())
            .collect();
        let pinned_slot_display: Vec<usize> = match &pinned_preview {
            Some(p) => {
                if let (Some(from), Some(to)) =
                    (pinned_roots.get(p.from), pinned_roots.get(p.target))
                    && let Some(order) = reordered_pinned(&pinned_cfg, from, to)
                {
                    reorder::set_pending_pinned(&self.reorder, order);
                }
                p.order.clone()
            }
            None => (0..pinned_groups).collect(),
        };

        let repo_slots: Vec<usize> = (0..sections.len())
            .filter(|&ix| sections[ix].key.is_some() && !sections[ix].pinned)
            .filter(rendered)
            .collect();
        let repo_groups = repo_slots.len();
        let group_slots: Rc<RefCell<Vec<Bounds<Pixels>>>> =
            Rc::new(RefCell::new(vec![Bounds::default(); repo_groups]));
        let group_bounds_seen: Rc<RefCell<Vec<bool>>> =
            Rc::new(RefCell::new(vec![false; repo_groups]));
        let group_preview =
            reorder::preview(&self.reorder, &Surface::SidebarGroups, repo_groups, pointer);
        let repo_roots: Vec<PathBuf> = repo_slots
            .iter()
            .filter_map(|&ix| sections[ix].key.clone())
            .collect();
        let slot_display: Vec<usize> = match &group_preview {
            Some(p) => {
                if let (Some(from), Some(to)) = (repo_roots.get(p.from), repo_roots.get(p.target)) {
                    if is_local
                        && ssh_hop_group_target(from).is_none()
                        && ssh_hop_group_target(to).is_none()
                    {
                        if let Some((tabs, folders)) =
                            reordered_local_folder_groups(&sections, from, to)
                        {
                            reorder::set_pending_folders(&self.reorder, tabs, folders);
                        }
                    } else if let Some(order) = regrouped_order(&keys, from, to) {
                        reorder::set_pending(&self.reorder, &Surface::SidebarGroups, order);
                    }
                }
                p.order.clone()
            }
            None => (0..repo_groups).collect(),
        };

        let scratch_slots: Vec<usize> = (0..sections.len())
            .filter(|&ix| sections[ix].key.is_none())
            .filter(rendered)
            .collect();
        let unpinned_headed_count = repo_groups
            + scratch_slots
                .iter()
                .filter(|&&ix| sections[ix].name.is_some())
                .count();
        let show_pin_divider = pinned_groups > 0 && unpinned_headed_count > 0;
        let mut divider_inserted = false;

        let mut blocks: Vec<(Option<(Surface, usize)>, usize)> = pinned_slot_display
            .into_iter()
            .map(|slot| (Some((Surface::PinnedGroups, slot)), pinned_slots[slot]))
            .collect();
        blocks.extend(
            slot_display
                .into_iter()
                .map(|slot| (Some((Surface::SidebarGroups, slot)), repo_slots[slot])),
        );
        blocks.extend(scratch_slots.into_iter().map(|ix| (None, ix)));

        // `scroll_to_item` indexes direct children of this list. A group block
        // would scroll the whole group, so headers, dividers, and rows are
        // counted as their own children except while a group is being dragged.
        let mut painted: usize = 0;
        let mut painted_rows: Vec<(hitty_core::core::machine::TabId, usize)> = Vec::new();

        for (group_slot, group_ix) in blocks {
            let section = &sections[group_ix];
            let content_indent = if section.name.is_some() {
                row_metrics::GROUP_INDENT
            } else {
                0.
            };
            let (drag_slots, bounds_seen, active_preview, anim_prefix) = match &group_slot {
                Some((Surface::PinnedGroups, _)) => (
                    &pinned_group_slots,
                    &pinned_bounds_seen,
                    &pinned_preview,
                    "pinned-group-slide",
                ),
                _ => (
                    &group_slots,
                    &group_bounds_seen,
                    &group_preview,
                    "group-slide",
                ),
            };
            let slot_ix = group_slot.as_ref().map(|(_, slot)| *slot);
            if show_pin_divider && !section.pinned && !divider_inserted {
                divider_inserted = true;
                painted += 1;
                list = list.child(
                    div()
                        .mx(px(12.))
                        .my(px(6.))
                        .h(px(1.))
                        .bg(cx.theme().sidebar_border),
                );
            }
            let group_key = section.key.clone();
            let group_key_str = group_name_key(&group_key);
            let is_ssh_group = group_key
                .as_deref()
                .and_then(ssh_hop_group_target)
                .is_some();
            let stored_collapsed = section.name.is_some()
                && cx
                    .global::<Config>()
                    .sidebar_collapsed_groups
                    .contains(&group_key_str);
            let effective_collapsed = stored_collapsed && query.is_empty();
            let mut rows: Vec<ContextMenu<Stateful<Div>>> = Vec::new();
            let visible = visible_by_section[group_ix].clone();
            let draw_visible: Vec<usize> = if effective_collapsed {
                Vec::new()
            } else {
                visible.clone()
            };
            let visible_tabs: Vec<usize> = draw_visible.clone();
            let row_slots: Rc<RefCell<Vec<Bounds<Pixels>>>> =
                Rc::new(RefCell::new(vec![Bounds::default(); draw_visible.len()]));
            let row_preview = reorder::preview(
                &self.reorder,
                &Surface::SidebarRows(group_key.clone()),
                draw_visible.len(),
                pointer,
            );
            for (slot, i) in draw_visible.into_iter().enumerate() {
                let badge_pos = badge_pos[i];
                let tab = &self.tabs[i];
                let tab_id = tab.tree_id.get();
                let is_active = i == active;
                let row_group = SharedString::from(format!("tab-row-{i}"));
                let agent_badge = tab.focused_agent_badge(Some(window), cx);
                let agent = agent_badge.agent;
                let avatar = TabAvatar::choose(agent, tab.foreground_app(Some(window), cx));
                let title = tab.title_details(Some(window), cx);
                let ssh = title.ssh_target.is_some();
                let agent_indicator = agent_badge.indicator();
                let git_cwd = diff_click_cwd(
                    cx.global::<Config>(),
                    tab.pane.focused_or_first(window, cx).and_then(|leaf| {
                        let view = leaf.read(cx);
                        let cwd = view.git_status_cwd()?.to_path_buf();
                        Some((view.git_host_id(), cwd))
                    }),
                );
                let badge_extra = if show_badges && badge_pos < 9 {
                    row_metrics::BADGE + row_metrics::GAP
                } else {
                    0.
                };
                // Elision is measured against this budget so the label and
                // branch never wrap or overflow into CSS truncation.
                let label_avail =
                    (row_metrics::text_budget(width) - content_indent - badge_extra).max(48.);
                let activity = if activities.is_empty() {
                    None
                } else {
                    tab.pane
                        .leaves()
                        .into_iter()
                        .filter_map(|leaf| {
                            let id = match leaf {
                                crate::ui::pane::PaneSlot::Ready(view) => {
                                    let view = view.read(cx);
                                    if view.host_id() != host {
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
                };
                let activity_at = activity
                    .and_then(|at| DateTime::from_timestamp_millis((*at).try_into().ok()?))
                    .map(|at| at.with_timezone(&Local).fixed_offset());
                let age_label = activity_at.as_ref().and_then(|at| {
                    let (label, refresh) = activity_label(&now, at);
                    next_activity_refresh = next_activity_refresh.into_iter().chain(refresh).min();
                    label
                });
                let meta_gap = row_metrics::META_GAP;
                let status = agent_indicator
                    .filter(|_| show_status_text)
                    .and_then(|state| SidebarStatus::resolve(state, dark_sidebar));
                let close_width = crate::ui::tab_strip::MIN_TARGET + meta_gap;
                let title_line_width =
                    if status.is_some() && badge_extra == 0. && hovered_row == Some(i) {
                        (label_avail - close_width).max(0.)
                    } else {
                        label_avail
                    };
                let status_text = status.and_then(|status| {
                    if status.state == StatusIndicator::Unknown {
                        return None;
                    }
                    let label = status.state.label();
                    let text_width = measure_text(&window.text_system(), &font, meta_size, label);
                    sidebar_status_label_width(title_line_width, text_width, rem)
                        .map(|width| (label, width))
                });
                let status_width =
                    status.map(|_| status_text.map_or(row_metrics::AVATAR, |(_, width)| width));
                let activity_slot = age_label.filter(|_| status.is_none()).and_then(|label| {
                    let measured = measure_text(&window.text_system(), &font, meta_size, &label);
                    [
                        (full_date_width, 104.),
                        (month_day_width, 56.),
                        (compact_activity_width, 28.),
                    ]
                    .into_iter()
                    .find(|(width, title_min)| {
                        measured <= *width
                            && label_avail - width - row_metrics::GAP >= *title_min * (rem / 16.)
                    })
                    .map(|_| (label, measured))
                });
                let trailing_width =
                    status_width.or_else(|| activity_slot.as_ref().map(|(_, width)| *width));
                let title_avail = trailing_width
                    .map_or(title_line_width, |width| {
                        title_line_width - width - row_metrics::GAP
                    })
                    .max(0.);
                let sidebar_agent = match avatar {
                    TabAvatar::Agent(agent) if show_agent_names => Some(agent),
                    _ => None,
                };
                let git_status = tab.git_status(Some(window), cx);
                // Diff counts are fixed-width children of the metadata line.
                // Reserve their actual glyphs and gaps before fitting a name.
                let counts_w = git_status.as_ref().map_or(0., |g| {
                    [(g.added, '+'), (g.removed, '−')]
                        .into_iter()
                        .filter(|(count, _)| *count > 0)
                        .map(|(count, sign)| {
                            measure_text(
                                &window.text_system(),
                                &font,
                                meta_size,
                                &format!("{sign}{count}"),
                            ) + meta_gap
                        })
                        .sum::<f32>()
                });
                let avatar_width = row_metrics::AVATAR + if ssh { 5. } else { 0. };
                let meta_avail = (label_avail - avatar_width - meta_gap).max(0.);
                let name_avail = (meta_avail * 0.65).min(meta_avail - counts_w - meta_gap);
                let agent_name = sidebar_agent
                    .map(|agent| {
                        elide_label(
                            &window.text_system(),
                            &font,
                            meta_size,
                            agent.display_name(),
                            name_avail.max(0.),
                        )
                    })
                    .filter(|name| name.as_ref() != "…");
                let meta_lead_w = avatar_width
                    + meta_gap
                    + agent_name.as_ref().map_or(0., |name| {
                        measure_text(&window.text_system(), &font, meta_size, name) + meta_gap
                    });
                let metadata = h_flex()
                    .w_full()
                    .min_w_0()
                    .overflow_x_hidden()
                    .items_center()
                    .gap(px(meta_gap))
                    .text_size(px(meta_size))
                    .line_height(px(1.125 * rem + session_offset))
                    .text_color(cx.theme().muted_foreground)
                    .child(
                        div()
                            .debug_selector(move || format!("sidebar-tab-avatar-{i}"))
                            .flex_shrink_0()
                            .w(px(avatar_width))
                            .child(self.tab_avatar_bare(
                                ("sidebar-avatar", i),
                                avatar,
                                agent_indicator.filter(|_| !show_status_text),
                                row_metrics::AVATAR,
                                ssh,
                                &claude_product_icon,
                                cx,
                            )),
                    )
                    .when_some(agent_name, |line, name| {
                        line.child(
                            div()
                                .id(("sidebar-agent-name", i))
                                .flex_shrink_0()
                                .child(name),
                        )
                    });
                // Title: elide the *full* label against the row budget, so a
                // wide sidebar shows the whole thing and a narrow one keeps
                // whichever end identifies it — the tail for a path, both
                // edges for anything else. A fixed segment cap
                // (`short_title`) would elide even when the row has room, so
                // only the width may decide here.
                //
                // `full_title` is the unelided string the card can expand
                // back to; `None` means the row is showing a placeholder that
                // no card can improve on.
                let (shown_title, full_title) = if title.label.trim().is_empty() {
                    (
                        SharedString::from(t_fmt(
                            L10nKey::TabUnnamedShell,
                            &[("n", &((i + 1).to_string()))],
                        )),
                        None,
                    )
                } else {
                    let full = SharedString::from(title.label.clone());
                    let shown = if ssh {
                        elide_keep_edges(
                            &window.text_system(),
                            &font,
                            title_size,
                            &full,
                            title_avail,
                        )
                    } else {
                        elide_label(&window.text_system(), &font, title_size, &full, title_avail)
                    };
                    (shown, Some(full))
                };
                let context_avail = (label_avail - meta_lead_w - counts_w - meta_gap).max(0.) * 0.6;
                let git_context = title
                    .context
                    .as_ref()
                    .map(|context| {
                        let shown = elide_keep_edges(
                            &window.text_system(),
                            &font,
                            meta_size,
                            context,
                            context_avail,
                        );
                        (shown, SharedString::from(context.clone()))
                    })
                    .filter(|(shown, _)| shown.as_ref() != "…");
                let git_context_w = git_context.as_ref().map_or(0., |(context, _)| {
                    measure_text(&window.text_system(), &font, meta_size, context)
                        + row_metrics::META_GAP
                });
                let meta_line = if let Some(g) = git_status {
                    let mut line = metadata.id(("sidebar-git", i)).children(
                        git_context
                            .as_ref()
                            .map(|(context, _)| div().flex_shrink_0().child(context.clone())),
                    );
                    // Branch: keep both ends (`window-…backdrop`) so its
                    // identifying tail survives a narrow sidebar.
                    let branch_avail = (label_avail
                        - meta_lead_w
                        - git_context_w
                        - row_metrics::BRANCH_ICON
                        - row_metrics::META_GAP
                        - counts_w)
                        .max(0.);
                    // At very narrow widths the hover card still shows the
                    // branch. Skip its glyph when only an ellipsis would fit.
                    let show_branch = branch_avail >= meta_size;
                    let shown = if show_branch {
                        elide_keep_edges(
                            &window.text_system(),
                            &font,
                            meta_size,
                            &g.branch,
                            branch_avail,
                        )
                    } else {
                        SharedString::default()
                    };
                    if show_branch {
                        line = line
                            .child(
                                gpui::svg()
                                    .path("icons/git-branch.svg")
                                    .flex_shrink_0()
                                    .size(px(row_metrics::BRANCH_ICON))
                                    .text_color(cx.theme().muted_foreground),
                            )
                            // Already elided to the measured budget. A second
                            // truncation can clip even short names like "main".
                            .child(
                                div()
                                    .debug_selector(move || format!("sidebar-branch-{i}"))
                                    .flex_shrink_0()
                                    .whitespace_nowrap()
                                    .child(shown),
                            );
                    }
                    if g.added > 0 || g.removed > 0 {
                        let mut counts = h_flex()
                            .id(("sidebar-diff", i))
                            .debug_selector(move || format!("sidebar-diff-{i}"))
                            .flex_shrink_0()
                            .items_center()
                            .gap(px(meta_gap))
                            .ml(gpui::auto())
                            .when_some(git_cwd, |counts, (host, cwd)| {
                                // A click target inside a click target: the row
                                // highlights as a whole, which says nothing
                                // about the counts being their own button. The
                                // underline the SFTP breadcrumb uses for
                                // clickable text says where this one starts.
                                counts
                                    .cursor_pointer()
                                    .hover(|s| s.underline())
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                                            cx.stop_propagation();
                                            // Swallowing the press also swallows the
                                            // row's click, the only thing that
                                            // activates a tab — so this row has to
                                            // activate itself, or the overlay lands
                                            // in whichever tab was already on
                                            // screen, carrying this row's repo (#706).
                                            this.activate(i, window, cx);
                                            this.toggle_diff_overlay(host, cwd.clone(), window, cx);
                                        }),
                                    )
                            });
                        if g.added > 0 {
                            counts = counts.child(
                                div()
                                    .text_color(cx.theme().success)
                                    .child(format!("+{}", g.added)),
                            );
                        }
                        if g.removed > 0 {
                            counts = counts.child(
                                div()
                                    .text_color(cx.theme().danger)
                                    .child(format!("−{}", g.removed)),
                            );
                        }
                        line = line.child(counts);
                    }
                    line.into_any_element()
                } else {
                    // Outside a repo the metadata line carries the working directory.
                    let cwd_shown = if ssh {
                        title.context.as_ref().map(|context| {
                            let full = SharedString::from(context.clone());
                            let shown = elide_keep_edges(
                                &window.text_system(),
                                &font,
                                meta_size,
                                &full,
                                (label_avail - meta_lead_w).max(0.),
                            );
                            (shown, full)
                        })
                    } else {
                        tab.pane
                            .focused_or_first(window, cx)
                            .and_then(|leaf| {
                                let leaf = leaf.read(cx);
                                Some((leaf.effective_cwd()?, leaf.display_home(cx)))
                            })
                            .map(|(cwd, home)| {
                                let text = cwd.display().to_string();
                                let full = SharedString::from(
                                    abbreviate_home(&text, home.as_deref()).into_owned(),
                                );
                                let shown = elide_path_keep_tail(
                                    &window.text_system(),
                                    &font,
                                    meta_size,
                                    &full,
                                    (label_avail - meta_lead_w).max(0.),
                                );
                                (shown, full)
                            })
                            // The title already carries the whole path; a second
                            // copy adds noise, not information.
                            .filter(|(_, full)| {
                                full_title
                                    .as_ref()
                                    .map_or(shown_title.as_ref(), |t| t.as_ref())
                                    != full.as_ref()
                            })
                    };
                    metadata
                        .id(("sidebar-cwd", i))
                        .when_some(cwd_shown.as_ref(), |line, (cwd, _)| {
                            line.child(div().flex_1().min_w_0().truncate().child(cwd.clone()))
                        })
                        .into_any_element()
                };
                let rename_input = self
                    .renaming
                    .as_ref()
                    .filter(|r| r.tab == tab_id)
                    .map(|r| r.input.clone());

                let muted = cx.theme().muted_foreground;

                let label_region = match rename_input {
                    Some(input) => div()
                        .id(("sidebar-rename", i))
                        .flex_1()
                        .min_w_0()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        // The row switches tabs on the *release* now, so
                        // holding the press back is no longer enough: a click
                        // landing in the field would reach the row behind it
                        // and switch away from the name being typed, taking
                        // the focus with it.
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .child(Input::new(&input).appearance(false))
                        .into_any_element(),
                    None => v_flex()
                        .id(("sidebar-label", i))
                        .flex_1()
                        .min_w_0()
                        .gap(px(2.))
                        .child(
                            h_flex()
                                .w_full()
                                .items_center()
                                .gap(px(row_metrics::GAP))
                                .line_height(px(1.25 * rem + session_offset))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .debug_selector(move || format!("sidebar-tab-title-{i}"))
                                        .text_size(px(title_size))
                                        .child(shown_title),
                                )
                                .when_some(trailing_width, |line, width| {
                                    let tail = h_flex()
                                        .id(("sidebar-status", i))
                                        .debug_selector(move || format!("sidebar-status-{i}"))
                                        .flex_shrink_0()
                                        .w(px(width))
                                        .whitespace_nowrap()
                                        .justify_end()
                                        .text_size(px(meta_size))
                                        .text_color(muted)
                                        .gap(px(meta_gap))
                                        .when(badge_extra == 0., |tail| {
                                            // The close button can replace a timestamp, but
                                            // a live status must remain visible beside it.
                                            tail.group_hover(row_group.clone(), |s| {
                                                if status.is_some() {
                                                    s.mr(px(close_width))
                                                } else {
                                                    s.invisible()
                                                }
                                            })
                                        });
                                    line.child(
                                        if let Some(SidebarStatus { state, path, color }) = status {
                                            tail.text_color(color)
                                                .child(
                                                    self.session_status_icon(
                                                        path,
                                                        (state == StatusIndicator::Working)
                                                            .then_some(3.),
                                                        row_metrics::AVATAR,
                                                        color,
                                                    ),
                                                )
                                                .children(status_text.map(|(label, _)| label))
                                        } else {
                                            tail.children(activity_slot.map(|(label, _)| label))
                                        },
                                    )
                                }),
                        )
                        .child(meta_line)
                        .into_any_element(),
                };

                let row = h_flex()
                    .id(("tab-row", i))
                    .debug_selector(move || format!("sidebar-tab-row-{i}"))
                    .group(row_group.clone())
                    .on_hover(cx.listener({
                        let status_notify = status.is_some() && badge_extra == 0.;
                        move |this, hovered, window, cx| {
                            this.sidebar_hover_card
                                .on_row_hover(tab_id, *hovered, window, cx);
                            if status_notify {
                                cx.notify();
                            }
                        }
                    }))
                    .cursor_pointer()
                    .on_drag(DragTab, {
                        let state = self.reorder.clone();
                        let slots = row_slots.clone();
                        let group_key = group_key.clone();
                        let id = tab_id;
                        move |_drag, grab, _window, cx| {
                            cx.stop_propagation();
                            *state.borrow_mut() = Some(
                                Reorder::new(
                                    Surface::SidebarRows(group_key.clone()),
                                    slot,
                                    slots.borrow().clone(),
                                    Axis::Vertical,
                                    px(ROW_GAP),
                                    grab,
                                )
                                .of_tab(id),
                            );
                            cx.new(|_| DragTab)
                        }
                    })
                    .w_full()
                    .py_1()
                    .items_center()
                    .justify_between()
                    .gap(px(row_metrics::GAP))
                    .pl(px(row_metrics::ROW_PAD + content_indent - 1.))
                    .pr(px(row_metrics::ROW_PAD - 1.))
                    .rounded(px(9.))
                    .border_1()
                    .border_color(cx.theme().transparent)
                    .when(is_active, |s| {
                        s.bg(cx.theme().sidebar_accent)
                            .border_color(cx.theme().sidebar_border)
                            .text_color(cx.theme().foreground)
                    })
                    .when(!is_active, |s| {
                        s.text_color(cx.theme().sidebar_accent_foreground)
                            .hover(|s| s.bg(gpui::rgb(sf.hover)))
                    })
                    .when(row_preview.as_ref().is_some_and(|p| p.from == slot), |s| {
                        s.opacity(0.75)
                    })
                    .child(
                        canvas(
                            {
                                let slots = row_slots.clone();
                                // The row by tab as well as by slot: reordering
                                // reads the slots of one group, a pane dropped
                                // on the sidebar reads every row there is.
                                let by_tab = self.sidebar_slots.clone();
                                let hover_rows = self.sidebar_hover_card.row_bounds.clone();
                                move |bounds, _window, _cx| {
                                    if let Some(s) = slots.borrow_mut().get_mut(slot) {
                                        *s = bounds;
                                    }
                                    if let Some(s) = by_tab.borrow_mut().get_mut(i) {
                                        *s = bounds;
                                    }
                                    hover_rows.borrow_mut().insert(tab_id, bounds);
                                }
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .inset_0(),
                    )
                    // Switched on the release, not the press: a press that turns
                    // into a drag is the tab being picked up, and a tab on its
                    // way into another tab's layout must not put itself on
                    // screen on the way there.
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            this.sidebar_hover_card.dismiss_now(cx);
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(|this, _, _, cx| {
                            this.sidebar_hover_card.dismiss_now(cx);
                        }),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.activate(i, window, cx);
                    }))
                    .child(label_region)
                    .when(show_badges && badge_pos < 9, |row| {
                        row.child(
                            div()
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .size(px(20.))
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(if is_active {
                                    cx.theme().sidebar_accent_foreground
                                } else {
                                    cx.theme().muted_foreground
                                })
                                .child(tab_badge_label(badge_pos)),
                        )
                    })
                    .when(!(show_badges && badge_pos < 9), |row| {
                        let backing: gpui::Hsla = if is_active {
                            gpui::rgb(sf.selected).into()
                        } else {
                            gpui::rgb(sf.hover).into()
                        };
                        let mut fade_from = backing;
                        fade_from.a = 0.;
                        row.child(
                            h_flex()
                                .absolute()
                                .top(px(4.))
                                .right(px(6.))
                                .invisible()
                                .group_hover(row_group, |s| s.visible())
                                .when(trailing_width.is_none(), |overlay| {
                                    overlay.child(
                                        div()
                                            .w(px(10.))
                                            .h(px(crate::ui::tab_strip::MIN_TARGET))
                                            .bg(linear_gradient(
                                                90.,
                                                linear_color_stop(fade_from, 0.),
                                                linear_color_stop(backing, 1.),
                                            )),
                                    )
                                })
                                .child(
                                    div()
                                        .id(("sidebar-close-wrap", i))
                                        .bg(backing)
                                        .on_hover(cx.listener(|this, hovered, _, cx| {
                                            this.sidebar_hover_card.set_close_hovered(*hovered, cx);
                                        }))
                                        .child(
                                            crate::ui::tab_strip::hit_target(
                                                Button::new(("sidebar-close", i))
                                                    .icon(IconName::Close)
                                                    .ghost()
                                                    .xsmall(),
                                            )
                                            .tooltip(t(L10nKey::TabContextCloseTab))
                                            // Held here, because the row behind it
                                            // switches tabs on the release too:
                                            // without this the same click closes
                                            // tab `i` and then activates whichever
                                            // tab slid into its place.
                                            .on_click(
                                                cx.listener(move |this, _, window, cx| {
                                                    cx.stop_propagation();
                                                    this.close_tab(i, window, cx);
                                                }),
                                            ),
                                        ),
                                ),
                        )
                    });

                let menu_app = cx.entity().downgrade();
                rows.push(row.context_menu(move |menu, window, cx| {
                    HittyApp::tab_context_menu(menu, i, true, &menu_app, window, cx)
                }));
            }

            let row_display: Vec<usize> = match &row_preview {
                Some(p) => {
                    if let Some(order) = reordered_rows(
                        &keys,
                        &sections,
                        &group_key,
                        &visible_tabs,
                        p.from,
                        p.target,
                    ) {
                        reorder::set_pending(
                            &self.reorder,
                            &Surface::SidebarRows(group_key.clone()),
                            order,
                        );
                    }
                    p.order.clone()
                }
                None => (0..rows.len()).collect(),
            };
            let row_ids: Vec<hitty_core::core::machine::TabId> = row_display
                .iter()
                .map(|&slot| self.tabs[visible_tabs[slot]].tree_id.get())
                .collect();
            let tab_count = section.tabs.len();
            let mut rows: Vec<Option<ContextMenu<Stateful<Div>>>> =
                rows.into_iter().map(Some).collect();
            let mut rows: Vec<AnyElement> = row_display
                .into_iter()
                .map(|slot| match &row_preview {
                    Some(p) if p.from == slot => deferred(
                        rows[slot]
                            .take()
                            .expect("each slot emitted once")
                            .relative()
                            .top(p.held),
                    )
                    .into_any_element(),
                    Some(p) => {
                        let offset = p.offsets[slot].as_f32();
                        rows[slot]
                            .take()
                            .expect("each slot emitted once")
                            .with_animation(
                                (
                                    SharedString::from(format!("row-slide-{}", p.generation)),
                                    slot,
                                ),
                                Animation::new(std::time::Duration::from_millis(REORDER_SLIDE_MS))
                                    .with_easing(ease_out_quint()),
                                move |el, delta| el.top(px(offset * (1. - delta))),
                            )
                            .into_any_element()
                    }
                    None => rows[slot]
                        .take()
                        .expect("each slot emitted once")
                        .into_any_element(),
                })
                .collect();

            if section.tabs.is_empty()
                && query.is_empty()
                && !effective_collapsed
                && let Some(path) = section.key.clone()
            {
                let shown_name = section
                    .name
                    .clone()
                    .map(|n| effective_group_name(cx.global::<Config>(), &section.key, n))
                    .unwrap_or_default();
                let placeholder_label = t_fmt(L10nKey::SidebarNewTabIn, &[("name", &shown_name)]);
                let ghost = h_flex()
                    .id(("sidebar-ghost", group_ix))
                    .debug_selector(move || format!("sidebar-ghost-{group_ix}"))
                    .group(SharedString::from(format!("sidebar-ghost-{group_ix}")))
                    .cursor_pointer()
                    .w_full()
                    .py_1()
                    .pl_2()
                    .pr_2()
                    .gap_2()
                    .items_center()
                    .rounded_lg()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .hover(|s| {
                        s.bg(gpui::rgb(sf.hover))
                            .text_color(cx.theme().sidebar_foreground)
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            this.sidebar_hover_card.dismiss_now(cx);
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(|this, _, _, cx| {
                            this.sidebar_hover_card.dismiss_now(cx);
                        }),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.open_sidebar_folder(path.clone(), window, cx);
                    }))
                    .child(
                        div()
                            .flex_shrink_0()
                            .ml(px(content_indent))
                            .size(px(row_metrics::AVATAR))
                            .rounded_full()
                            .border_1()
                            .border_dashed()
                            .border_color(cx.theme().muted_foreground.opacity(0.6))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                Icon::empty()
                                    .path("icons/plus.svg")
                                    .size(px(11.))
                                    .text_color(cx.theme().muted_foreground),
                            ),
                    )
                    .child(div().flex_1().min_w_0().truncate().child(placeholder_label))
                    .into_any_element();
                rows.push(ghost);
            }

            let header = section.name.clone().map(|name| {
                let shown = effective_group_name(cx.global::<Config>(), &section.key, name);
                let rename_input = self
                    .group_rename
                    .as_ref()
                    .filter(|r| r.key == section.key)
                    .map(|r| r.input.clone());
                let has_active = section.tabs.contains(&active);
                let folded_active = effective_collapsed && has_active;
                let header_group = SharedString::from(format!("sidebar-group-head-{group_ix}"));
                let fg = cx.theme().foreground;
                let muted = cx.theme().muted_foreground;
                let folders = icons == SidebarProjectIcons::Folder;
                let accent = if folders {
                    cx.theme().primary
                } else {
                    cx.theme().info
                };
                let hover_bg = gpui::rgb(sf.hover);
                let base = h_flex()
                    .id(("sidebar-group", group_ix))
                    .group(header_group.clone())
                    .relative()
                    .w_full()
                    .h(px(28. + group_offset.max(0.)))
                    .items_center()
                    .when(folders, |header| {
                        header
                            .pl(px(LEADING_ICON_CENTER
                                - row_metrics::LIST_PAD
                                - row_metrics::CHEVRON / 2.))
                            .pr_1p5()
                            .gap_1()
                            .rounded_md()
                    })
                    .when(!folders, |header| {
                        header.px(px(row_metrics::ROW_PAD)).rounded(px(8.))
                    })
                    .cursor_pointer()
                    .text_size(px(group_size))
                    .text_color(if folders && !folded_active { muted } else { fg })
                    .hover(move |s| s.bg(hover_bg).text_color(fg))
                    .when_some(group_slot.clone(), |header, (surface, slot)| {
                        let slots = drag_slots.clone();
                        crate::ui::reorder::cursor_grab(header).on_drag(DragGroup, {
                            let state = self.reorder.clone();
                            move |_drag, grab, _window, cx| {
                                cx.stop_propagation();
                                *state.borrow_mut() = Some(Reorder::new(
                                    surface.clone(),
                                    slot,
                                    slots.borrow().clone(),
                                    Axis::Vertical,
                                    px(ROW_GAP),
                                    grab,
                                ));
                                cx.new(|_| DragGroup)
                            }
                        })
                    });
                if let Some(input) = rename_input {
                    return base
                        .child(
                            div()
                                .id(("sidebar-group-rename", group_ix))
                                .flex_1()
                                .min_w_0()
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                // Same guard as the tab rows' rename box: a
                                // click landing in the field must not reach
                                // the drag handler behind it and take the
                                // focus with it.
                                .on_click(|_, _, cx| cx.stop_propagation())
                                .child(Input::new(&input).appearance(false)),
                        )
                        .into_any_element();
                }

                let chevron_path = if effective_collapsed {
                    "icons/chevron-right-thin.svg"
                } else {
                    "icons/chevron-down-thin.svg"
                };
                let chevron_color = if folded_active { accent } else { muted };
                let mark = match section.key.as_deref() {
                    None if !folders => Icon::new(IconName::Inbox)
                        .size(px(row_metrics::MARK))
                        .into_any_element(),
                    Some(root) if !folders => {
                        // Remote workspace paths and in-pane SSH keys never identify local files.
                        let local_root = (is_local && !is_ssh_group).then_some(root);
                        crate::ui::project_icons::project_icon(local_root, &shown, window, cx)
                    }
                    _ => Icon::empty()
                        .path(group_folder_icon(effective_collapsed))
                        .size(px(13.))
                        .into_any_element(),
                };
                let header_focus = (!folders).then(|| {
                    window
                        .use_keyed_state(
                            SharedString::from(format!("sidebar-header-focus-{group_key_str}")),
                            cx,
                            |_, cx| cx.focus_handle().tab_stop(true),
                        )
                        .read(cx)
                        .clone()
                });
                let header_direct_focus = header_focus
                    .as_ref()
                    .is_some_and(|focus| focus.is_focused(window));
                let keyboard_focus = window.last_input_was_keyboard()
                    && header_focus
                        .as_ref()
                        .is_some_and(|focus| focus.contains_focused(window, cx));
                let chevron = || {
                    div()
                        .debug_selector(move || format!("sidebar-group-chevron-{group_ix}"))
                        .flex_shrink_0()
                        .size(px(row_metrics::CHEVRON))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(if folded_active { accent } else { fg })
                        .when(!keyboard_focus, |d| {
                            d.invisible()
                                .group_hover(header_group.clone(), |s| s.visible())
                        })
                        .child(
                            div()
                                .debug_selector(move || {
                                    format!("sidebar-group-chevron-glyph-{group_ix}")
                                })
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(Icon::empty().path(chevron_path).size(px(12.))),
                        )
                };

                let status_dots: Option<Div> = if effective_collapsed {
                    let indicators = section.tabs.iter().filter_map(|&ti| {
                        self.tabs[ti]
                            .focused_agent_badge(Some(window), cx)
                            .indicator()
                    });
                    let dots = folded_statuses(indicators);
                    (!dots.is_empty()).then(|| {
                        let extra = dots.len().saturating_sub(4);
                        let mut row = h_flex()
                            .debug_selector(move || format!("sidebar-group-dots-{group_ix}"))
                            .flex_shrink_0()
                            .items_center()
                            .gap(px(3.))
                            .ml_1();
                        for dot in dots.into_iter().take(4) {
                            row = row.child(
                                div()
                                    .size(px(6.))
                                    .rounded_full()
                                    .bg(folded_color(dot, dark_sidebar)),
                            );
                        }
                        if extra > 0 {
                            row = row.child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(muted)
                                    .child(format!("+{extra}")),
                            );
                        }
                        row
                    })
                } else {
                    None
                };

                let label: SharedString = shown.clone().into();
                let menu_app = cx.entity().downgrade();
                let dropdown_app = menu_app.clone();
                let key = section.key.clone();
                let dropdown_key = key.clone();
                let click_key_str = group_key_str.clone();
                let click_headed = headed_keys.clone();
                let menu_headed = headed_keys.clone();
                let dropdown_headed = headed_keys.clone();
                let is_pinned = section.pinned;
                let can_remove = is_local && section.tabs.is_empty();
                let current_for_menu = shown.clone();
                let current_for_dropdown = shown.clone();

                let can_pin = is_local && section.key.is_some() && !is_ssh_group;
                // Icon-only xsmall buttons use size_5, with px_1p5 on the strip.
                let action_size = 1.25 * rem;
                let action_gap = 2.;
                let action_count = 1 + usize::from(can_pin) + usize::from(!is_ssh_group);
                let actions_width = action_size * action_count as f32
                    + action_gap * (action_count - 1) as f32
                    + 0.75 * rem;
                let action_buttons = h_flex()
                    .h_full()
                    .bg(hover_bg)
                    .px_1p5()
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(action_gap))
                    .when(can_pin, |act| {
                        let pin_key = group_key_str.clone();
                        let icon_path = if is_pinned {
                            "icons/pin-off.svg"
                        } else {
                            "icons/pin.svg"
                        };
                        let tip = if is_pinned {
                            t(L10nKey::SidebarUnpinGroup)
                        } else {
                            t(L10nKey::SidebarPinGroup)
                        };
                        act.child(
                            Button::new(("sidebar-group-pin", group_ix))
                                .debug_selector(move || format!("sidebar-group-pin-{group_ix}"))
                                .icon(Icon::empty().path(icon_path))
                                .ghost()
                                .xsmall()
                                .tooltip(tip)
                                .on_click(cx.listener(move |this, _, _window, cx| {
                                    cx.stop_propagation();
                                    this.toggle_pin_group(&pin_key, cx);
                                })),
                        )
                    })
                    .when(!is_ssh_group, |act| {
                        act.child({
                            let new_key = section.key.clone();
                            #[cfg(feature = "markdown-visual-tests")]
                            let measured_key = new_key.clone();
                            let launchers = crate::core::agent_launcher::menu_launchers(
                                &self.installed_agents,
                                cx.global::<Config>(),
                            );
                            let launch_app = dropdown_app.clone();
                            let button_el: AnyElement = if is_local && !launchers.is_empty() {
                                let claude_icon = claude_product_icon.clone();
                                Button::new(("sidebar-group-new", group_ix))
                                    .icon(Icon::empty().path("icons/plus.svg"))
                                    .ghost()
                                    .xsmall()
                                    .tooltip(t(L10nKey::SidebarNewTabHere))
                                    .dropdown_menu(move |menu, _window, _cx| {
                                        Self::group_new_tab_menu(
                                            menu,
                                            &launch_app,
                                            new_key.clone(),
                                            &launchers,
                                            &claude_icon,
                                        )
                                    })
                                    .into_any_element()
                            } else {
                                Button::new(("sidebar-group-new", group_ix))
                                    .icon(Icon::empty().path("icons/plus.svg"))
                                    .ghost()
                                    .xsmall()
                                    .tooltip(t(L10nKey::SidebarNewTabHere))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.new_tab_in_group(new_key.clone(), window, cx);
                                    }))
                                    .into_any_element()
                            };
                            #[cfg(feature = "markdown-visual-tests")]
                            {
                                crate::terminal_startup::observe_button(button_el, measured_key)
                            }
                            #[cfg(not(feature = "markdown-visual-tests"))]
                            {
                                button_el
                            }
                        })
                    })
                    .child(
                        Button::new(("sidebar-group-more", group_ix))
                            .icon(Icon::empty().path("icons/ellipsis.svg"))
                            .ghost()
                            .xsmall()
                            .tooltip(t(L10nKey::TabTooltipMore))
                            .dropdown_menu(move |menu, _window, _cx| {
                                Self::group_header_menu(
                                    menu,
                                    &dropdown_app,
                                    dropdown_key.clone(),
                                    current_for_dropdown.clone(),
                                    is_pinned,
                                    is_local,
                                    can_remove,
                                    dropdown_headed.clone(),
                                )
                            }),
                    );

                let hover_backing: gpui::Hsla = hover_bg.into();
                let mut hover_fade = hover_backing;
                hover_fade.a = 0.;
                let actions = h_flex()
                    .id(("sidebar-group-actions", group_ix))
                    .debug_selector(move || format!("sidebar-group-actions-{group_ix}"))
                    // Hover can change paint without another layout pass. Keep
                    // the buttons laid out, clear of the trailing arrow.
                    .absolute()
                    .right(px(if folders {
                        0.
                    } else {
                        row_metrics::ROW_PAD + row_metrics::CHEVRON
                    }))
                    .top_0()
                    .bottom_0()
                    .flex_shrink_0()
                    .items_center()
                    .when(!keyboard_focus, |act| {
                        act.invisible()
                            .group_hover(header_group.clone(), |s| s.visible())
                    })
                    .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .when(!folders, |act| {
                        act.child(div().w(px(12.)).h_full().bg(linear_gradient(
                            90.,
                            linear_color_stop(hover_fade, 0.),
                            linear_color_stop(hover_backing, 1.),
                        )))
                    })
                    .child(action_buttons);

                base.when_some(header_focus, |header, focus| header.track_focus(&focus))
                    .when(keyboard_focus, |header| header.bg(hover_bg).text_color(fg))
                    .on_mouse_down(MouseButton::Left, |_, window, cx| {
                        // Mouse folding should leave keyboard input in the terminal.
                        window.prevent_default();
                        cx.stop_propagation();
                    })
                    .on_click(cx.listener(move |this, ev: &ClickEvent, _window, cx| {
                        cx.stop_propagation();
                        if ev.modifiers().alt {
                            this.collapse_other_groups(&click_key_str, &click_headed, cx);
                        } else {
                            this.toggle_group_collapsed(&click_key_str, cx);
                        }
                    }))
                    .child(
                        h_flex()
                            .debug_selector(move || format!("sidebar-group-mark-{group_ix}"))
                            .size(px(if folders {
                                row_metrics::CHEVRON
                            } else {
                                row_metrics::MARK
                            }))
                            .justify_center()
                            .when(!folders, |d| {
                                d.mr(px(row_metrics::GROUP_INDENT - row_metrics::MARK))
                            })
                            .when(folders && !folded_active, |d| {
                                d.group_hover(header_group.clone(), move |s| s.text_color(fg))
                            })
                            .flex_shrink_0()
                            .text_color(chevron_color)
                            .child(mark),
                    )
                    .child(
                        h_flex()
                            .id(("sidebar-summary", group_ix))
                            .when(folders, |row| {
                                row.group_hover(header_group.clone(), |s| s.pr(px(actions_width)))
                            })
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .gap_1()
                            .child(
                                div()
                                    .debug_selector(move || {
                                        format!("sidebar-group-title-{group_ix}")
                                    })
                                    .min_w_0()
                                    .truncate()
                                    .child(label),
                            )
                            .when(is_ssh_group, |b| {
                                b.child(
                                    div()
                                        .flex_shrink_0()
                                        .text_size(px(10.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .line_height(gpui::relative(1.2))
                                        .px(px(5.))
                                        .py(px(1.))
                                        .rounded_full()
                                        .border_1()
                                        .border_color(muted.opacity(0.45))
                                        .text_color(muted)
                                        .child("SSH"),
                                )
                            })
                            .child(
                                div()
                                    .debug_selector(move || {
                                        format!("sidebar-group-count-{group_ix}")
                                    })
                                    .flex_shrink_0()
                                    .text_size(px(0.75 * rem + group_offset))
                                    .text_color(muted)
                                    .child(tab_count.to_string()),
                            )
                            .children(status_dots),
                    )
                    .child(actions)
                    .when(!folders, |header| header.child(chevron()))
                    .when(keyboard_focus && header_direct_focus, |header| {
                        header.child(
                            div()
                                .absolute()
                                .inset_0()
                                .rounded(px(8.))
                                .border_1()
                                .border_color(cx.theme().ring),
                        )
                    })
                    .context_menu(move |menu, _window, _cx| {
                        Self::group_header_menu(
                            menu,
                            &menu_app,
                            key.clone(),
                            current_for_menu.clone(),
                            is_pinned,
                            is_local,
                            can_remove,
                            menu_headed.clone(),
                        )
                    })
                    .into_any_element()
            });

            // While groups are sliding, keep one block so the drag measures a
            // single rectangle. Otherwise each header and row is its own list
            // child, which is what `scroll_to_item` can land on.
            let dragging_group = active_preview.is_some() && slot_ix.is_some();
            any_rows = true;
            if dragging_group {
                let block_index = painted;
                painted += 1;
                for id in &row_ids {
                    painted_rows.push((*id, block_index));
                }
                let block = v_flex()
                    .w_full()
                    .gap(px(ROW_GAP))
                    .when(
                        active_preview
                            .as_ref()
                            .is_some_and(|p| Some(p.from) == slot_ix),
                        |b| b.opacity(0.75),
                    )
                    .children(header)
                    .children(rows)
                    .when_some(group_slot.clone(), |block, (_, slot)| {
                        let slots = drag_slots.clone();
                        block.child(
                            canvas(
                                move |bounds, _window, _cx| {
                                    if let Some(s) = slots.borrow_mut().get_mut(slot) {
                                        *s = bounds;
                                    }
                                },
                                |_, _, _, _| {},
                            )
                            .absolute()
                            .inset_0(),
                        )
                    });
                list = list.child(match (active_preview, slot_ix) {
                    (Some(p), Some(slot)) if p.from == slot => {
                        deferred(block.relative().top(p.held)).into_any_element()
                    }
                    (Some(p), Some(slot)) => {
                        let offset = p.offsets[slot].as_f32();
                        block
                            .with_animation(
                                (
                                    SharedString::from(format!("{anim_prefix}-{}", p.generation)),
                                    slot,
                                ),
                                Animation::new(std::time::Duration::from_millis(REORDER_SLIDE_MS))
                                    .with_easing(ease_out_quint()),
                                move |el, delta| el.top(px(offset * (1. - delta))),
                            )
                            .into_any_element()
                    }
                    _ => block.into_any_element(),
                });
            } else {
                let mut pieces: Vec<(Option<hitty_core::core::machine::TabId>, AnyElement)> =
                    Vec::new();
                if let Some(header) = header {
                    pieces.push((None, header));
                }
                let mut ids = row_ids.into_iter().map(Some).collect::<Vec<_>>();
                while ids.len() < rows.len() {
                    ids.push(None);
                }
                pieces.extend(ids.into_iter().zip(rows));
                for (tab_id, el) in pieces {
                    if let Some(id) = tab_id {
                        painted_rows.push((id, painted));
                    }
                    painted += 1;
                    let slots = drag_slots.clone();
                    let seen = bounds_seen.clone();
                    let measured = slot_ix.map(|slot| {
                        canvas(
                            move |bounds, _window, _cx| {
                                if bounds.size.width.as_f32() == 0.
                                    && bounds.size.height.as_f32() == 0.
                                {
                                    return;
                                }
                                let Ok(mut slots) = slots.try_borrow_mut() else {
                                    return;
                                };
                                let Ok(mut seen) = seen.try_borrow_mut() else {
                                    return;
                                };
                                let (Some(slot_bounds), Some(already)) =
                                    (slots.get_mut(slot), seen.get_mut(slot))
                                else {
                                    return;
                                };
                                if !*already {
                                    *slot_bounds = bounds;
                                    *already = true;
                                } else {
                                    let x = slot_bounds.origin.x.min(bounds.origin.x);
                                    let y = slot_bounds.origin.y.min(bounds.origin.y);
                                    let right = (slot_bounds.origin.x + slot_bounds.size.width)
                                        .max(bounds.origin.x + bounds.size.width);
                                    let bottom = (slot_bounds.origin.y + slot_bounds.size.height)
                                        .max(bounds.origin.y + bounds.size.height);
                                    *slot_bounds = Bounds {
                                        origin: point(x, y),
                                        size: size(right - x, bottom - y),
                                    };
                                }
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .inset_0()
                    });
                    list = list.child(
                        div()
                            .w_full()
                            .relative()
                            .child(el)
                            .children(measured)
                            .into_any_element(),
                    );
                }
            }
        }

        self.drive_path_reveal_scroll(&painted_rows);

        if !any_rows && !query.is_empty() {
            list = list.child(
                div()
                    .px_2()
                    .py_3()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(crate::ui::i18n::t_fmt(
                        crate::ui::i18n::L10nKey::SettingsNothingMatches,
                        &[("query", &query)],
                    )),
            );
        }

        let controls = h_flex()
            .flex_shrink_0()
            .h(px(TITLE_BAR_HEIGHT))
            .border_b_1()
            .border_color(cx.theme().transparent)
            .items_center()
            .justify_end()
            .gap(px(2.))
            .pr(px(crate::ui::app::tile_trailing_inset()))
            .when_some(crate::ui::app::window_mark(), |row, mark| {
                row.child(
                    div()
                        .flex_shrink_0()
                        .pl(px(crate::ui::app::CONTENT_INSET))
                        .child(mark),
                )
                .child(div().flex_1().min_w(px(GRAB_HANDLE_W)))
            })
            .child(
                div()
                    .occlude()
                    .flex_shrink_0()
                    .child(self.new_tab_button("sidebar-add", cx)),
            )
            .child(
                div().occlude().flex_shrink_0().child(
                    crate::ui::tab_strip::chrome_tile(
                        Button::new("sidebar-collapse")
                            .icon(Icon::empty().path("icons/panel-left.svg")),
                        false,
                        cx,
                    )
                    .rounded_lg()
                    .tooltip_element(crate::ui::tab_strip::chord_hint(
                        t(L10nKey::TabTooltipHideSidebar),
                        "ToggleLeftPanel",
                        cx,
                    ))
                    .on_click(cx.listener(|this, _, _window, cx| this.toggle_left_panel(cx))),
                ),
            );
        // The tile inside asks for `w_full`, and a percentage is only a width
        // while some box above it has a real one. This row used to have none of
        // its own and borrowed the column's by cross-axis stretch, which did not
        // always hold; `w_full` here swapped that for a second percentage, and a
        // row whose width is `Percent` is no longer `auto`, so it lost stretch
        // as well — on the passes that size the column from its content there
        // was still nothing to resolve against and the tile fell back to hugging
        // the workspace name. Hand the row real pixels: the rail is
        // `w(px(width))` and layout is border-box, so its content is one pixel
        // narrower than that because of the right border.
        let workspace_head = h_flex()
            .w(px(width - 1.))
            .flex_shrink_0()
            .px(px(crate::ui::app::CONTENT_INSET - 7.))
            .pt(px(4.))
            .child(self.workspace_head(cx));

        let chip_inset = LEADING_ICON_CENTER - Self::AVATAR_PX / 2.;
        let toggle_all_btn = (!headed_keys.is_empty()).then(|| {
            let toggle_headed = headed_keys.clone();
            let icon_path = if all_collapsed {
                "icons/chevrons-up-down.svg"
            } else {
                "icons/chevrons-down-up.svg"
            };
            let tip = if all_collapsed {
                t(L10nKey::SidebarExpandAll)
            } else {
                t(L10nKey::SidebarCollapseAll)
            };
            div().flex_shrink_0().child(
                Button::new("sidebar-toggle-all")
                    .icon(Icon::empty().path(icon_path))
                    .ghost()
                    .xsmall()
                    .tooltip(tip)
                    .on_click(cx.listener(move |this, _, _window, cx| {
                        this.set_all_groups_collapsed(&toggle_headed, !all_collapsed, cx);
                    })),
            )
        });
        let top_bar = h_flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(6.))
            .h(px(44.))
            .pl(px(chip_inset))
            .pr(px(crate::ui::app::CONTENT_INSET))
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(Self::AVATAR_PX))
                    .debug_selector(|| "sidebar-search-icon".into())
                    .child(
                        Icon::new(IconName::Search)
                            .size(px(14.))
                            .text_color(cx.theme().muted_foreground),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(Input::new(&self.sidebar_search).appearance(false).pl_0()),
            )
            .children(toggle_all_btn);

        let container: Rc<Cell<Option<Bounds<Pixels>>>> = Rc::new(Cell::new(None));
        // Read while there is still a `cx` to read it from: the drag handler
        // below only ever sees a `Window`, and the cap it clamps against has to
        // be the same one the layout applies or the sidebar springs back from
        // wherever it was dropped.
        let others_floor = self.right_panel_floor(cx) + self.document_floor(cx);
        let backing = canvas(
            {
                let container = container.clone();
                let hover_sidebar = self.sidebar_hover_card.sidebar_bounds.clone();
                move |bounds, _window, _cx| {
                    container.set(Some(bounds));
                    hover_sidebar.set(Some(bounds));
                }
            },
            {
                let container = container.clone();
                let width_cell = self.sidebar_width.clone();
                let dragging = self.sidebar_dragging.clone();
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
                            let raw = (ev.position.x - b.origin.x).as_f32();
                            let max = crate::ui::app::side_panel_max(
                                window.viewport_size().width.as_f32(),
                                MIN_SIDEBAR_WIDTH,
                                others_floor,
                            );
                            width_cell.set(raw.clamp(MIN_SIDEBAR_WIDTH, max));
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
                            if cfg.sidebar_width != w {
                                cfg.sidebar_width = w;
                                cfg.save();
                            }
                            window.refresh();
                        }
                    });
                }
            },
        )
        .absolute()
        .size_full();

        let handle_active = self.sidebar_dragging.get();
        let handle = div()
            .group("sidebar-resize")
            .occlude()
            .absolute()
            .top_0()
            .right(px(-(RESIZE_HANDLE_WIDTH / 2.)))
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
                    .when(handle_active, |d| d.bg(cx.theme().drag_border))
                    .group_hover("sidebar-resize", |s| s.bg(cx.theme().drag_border)),
            )
            .on_mouse_down(MouseButton::Left, {
                let dragging = self.sidebar_dragging.clone();
                move |_ev, window, _cx| {
                    dragging.set(true);
                    window.refresh();
                }
            });

        self.schedule_sidebar_activity_refresh(now.timestamp_millis(), next_activity_refresh, cx);
        let list_bounds = self.sidebar_hover_card.list_bounds.clone();
        div()
            .id("session-sidebar-root")
            .debug_selector(|| "session-sidebar".into())
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                if !*hovered {
                    this.sidebar_hover_card.dismiss_now(cx);
                }
            }))
            .relative()
            .flex_shrink_0()
            .w(px(width))
            .h_full()
            .bg(crate::ui::theme::workspace_surface_color(cx))
            .border_r_1()
            .border_color(cx.theme().sidebar_border)
            .child(backing)
            .child(
                // Real pixels, not `size_full`: the rail's own width is a
                // definite `px`, but a percentage off it is still a percentage,
                // and on the passes that size this column from its content it
                // resolves against nothing. Everything below asks for `w_full`
                // — the tab rows, their group blocks, the scroll area — so one
                // unresolved link here collapsed the whole chain and every row
                // fell back to hugging the longest tab name. Border-box takes
                // the rail's 1px right border off the content width.
                v_flex()
                    .w(px(width - 1.))
                    .h_full()
                    .child(crate::ui::app::title_bar_drag(
                        controls.id("sidebar-titlebar-drag"),
                        "sidebar-titlebar-drag",
                        window,
                        cx,
                    ))
                    .child(workspace_head)
                    .child(top_bar)
                    .child(
                        v_flex()
                            .relative()
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .child(
                                canvas(
                                    move |bounds, _window, _cx| list_bounds.set(Some(bounds)),
                                    |_, _, _, _| {},
                                )
                                .absolute()
                                .inset_0(),
                            )
                            .child(crate::ui::scrollbar::with_vertical_scrollbar(
                                "tab-sidebar-scrollbar",
                                list,
                                &self.sidebar_scroll,
                            )),
                    ),
            )
            .child(handle)
    }

    fn schedule_sidebar_activity_refresh(
        &self,
        now: i64,
        next: Option<i64>,
        cx: &mut Context<Self>,
    ) {
        let mut refresh = self.sidebar_activity_refresh.borrow_mut();
        if refresh.as_ref().map(|(deadline, _)| *deadline) == next {
            return;
        }
        *refresh = next.map(|deadline| {
            let task = cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(
                        (deadline - now).max(1) as u64
                    ))
                    .await;
                let _ = this.update(cx, |this, cx| {
                    this.sidebar_activity_refresh.borrow_mut().take();
                    cx.notify();
                });
            });
            (deadline, task)
        });
    }

    pub(super) fn sidebar_group_keys(&self, cx: &gpui::App) -> Vec<Option<PathBuf>> {
        let grouping = cx.global::<Config>().sidebar_grouping;
        self.tabs
            .iter()
            .map(|tab| {
                if grouping == SidebarGrouping::None {
                    return None;
                }
                let cwd = tab.pane.first_leaf().and_then(|leaf| {
                    let view = leaf.terminal()?.read(cx);
                    let remote = view.remote_context();
                    if let Some(remote) =
                        remote.filter(|r| in_pane_ssh_hop(view.host_id().is_local(), Some(r.kind)))
                    {
                        // A hop is grouped by where it went, not by the
                        // local directory it left; the display identity
                        // keeps profile names readable and explicit login
                        // and port options distinct.
                        *tab.sidebar_group.borrow_mut() =
                            Some(ssh_hop_group_key(&remote.display_target()));
                        return None;
                    }
                    // The daemon restores the local directory on SSH exit
                    // before the next Git poll. Use it only to leave an SSH
                    // group, preserving normal agent worktree selection.
                    let cwd = view.git_status_cwd().map(Path::to_path_buf).or_else(|| {
                        let stored = tab.sidebar_group.borrow();
                        ssh_hop_group_target(stored.as_deref()?)?;
                        view.local_cwd()
                    })?;
                    Some((view.git_host_id(), cwd))
                });
                if let Some((id, cwd)) = cwd {
                    let known = cx.global::<GitStatusCache>().known_repo_for(id, &cwd);
                    if let Some(group) = resolved_group(grouping, known, &cwd) {
                        *tab.sidebar_group.borrow_mut() = group;
                    }
                }
                tab.sidebar_group.borrow().clone()
            })
            .collect()
    }

    fn visual_tab_order(&self, cx: &gpui::App) -> Vec<usize> {
        if cx.global::<Config>().tab_bar_position != crate::core::config::TabBarPosition::Left {
            return (0..self.tabs.len()).collect();
        }
        let keys = self.sidebar_group_keys(cx);
        self.sidebar_sections(&keys, cx)
            .into_iter()
            .flat_map(|s| s.tabs)
            .collect()
    }

    fn sidebar_pinned_groups<'a>(&self, cx: &'a gpui::App) -> &'a [String] {
        if self.can_spawn_locally(cx) {
            &cx.global::<Config>().sidebar_pinned_groups
        } else {
            &[]
        }
    }

    pub(super) fn sidebar_sections(
        &self,
        keys: &[Option<PathBuf>],
        cx: &gpui::App,
    ) -> Vec<Section> {
        let pinned = self.sidebar_pinned_groups(cx);
        let retained = self
            .sidebar_folders(cx)
            .iter()
            .filter(|path| self.sidebar_folder_is_visible(path))
            .cloned()
            .collect::<Vec<_>>();
        sidebar_sections(keys, pinned, &retained)
    }

    fn probe_sidebar_dirs(&self, keys: &[Option<PathBuf>], cx: &mut Context<Self>) {
        let pending = WorkspaceStore::sidebar_folders(cx, self.workspace)
            .iter()
            .filter(|path| !keys.iter().flatten().any(|group| group == *path))
            .filter(|path| !self.sidebar_dir_cache.borrow().contains_key(*path))
            .cloned()
            .collect::<Vec<_>>();
        if pending.is_empty() {
            return;
        }
        let Some(local_host) =
            crate::ui::host_registry::HostRegistry::lookup(cx, crate::ui::host_ops::HostId::LOCAL)
        else {
            return;
        };
        for path in pending {
            if !self.sidebar_dir_probes.borrow_mut().begin(path.clone()) {
                continue;
            }
            let probe_path = path.clone();
            let workspace = self.workspace;
            crate::ui::host_ops::HostOps::run(
                local_host.clone(),
                cx,
                move |h| h.stat(&probe_path).map(|m| m.is_dir),
                move |this, result, cx| {
                    if this.sidebar_dir_probes.borrow_mut().finish(&path) {
                        this.record_sidebar_folder_stat(workspace, &path, &result, cx);
                    }
                    cx.notify();
                },
            );
        }
    }

    fn record_sidebar_folder_stat(
        &self,
        workspace: crate::core::session::WorkspaceId,
        path: &Path,
        result: &std::io::Result<bool>,
        cx: &mut gpui::App,
    ) {
        if matches!(result, Ok(false))
            || result
                .as_ref()
                .is_err_and(|err| err.kind() == std::io::ErrorKind::NotFound)
        {
            WorkspaceStore::forget_sidebar_folder(cx, workspace, path);
            self.sidebar_dir_cache.borrow_mut().remove(path);
        } else {
            self.sidebar_dir_cache
                .borrow_mut()
                .insert(path.to_path_buf(), matches!(result, Ok(true)));
        }
    }

    fn open_sidebar_folder(&self, path: PathBuf, window: &Window, cx: &mut Context<Self>) {
        use crate::ui::host_ops::HostOps;
        let host = crate::ui::host_registry::HostRegistry::local(cx);
        let workspace = self.workspace;
        let checked = path.clone();
        HostOps::run_in(
            host,
            window,
            cx,
            move |host| host.stat(&checked).map(|meta| meta.is_dir),
            move |app, result, window, cx| {
                app.record_sidebar_folder_stat(workspace, &path, &result, cx);
                if app.workspace != workspace {
                    return;
                }
                let error = match result {
                    Ok(true) => {
                        app.new_tab_at(path, window, cx);
                        return;
                    }
                    Ok(false) => std::io::ErrorKind::NotADirectory.into(),
                    Err(error) => error,
                };
                HostOps::notify_err(window, cx, &t(L10nKey::SidebarNewTabHere), &error);
                cx.notify();
            },
        );
    }

    fn toggle_group_collapsed(&mut self, key: &str, cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| {
            if !cfg.sidebar_collapsed_groups.remove(key) {
                cfg.sidebar_collapsed_groups.insert(key.to_string());
            }
        });
    }

    pub(crate) fn unfold_group(&mut self, key: &str, cx: &mut Context<Self>) {
        if cx.global::<Config>().sidebar_collapsed_groups.contains(key) {
            self.update_config(cx, |cfg| {
                cfg.sidebar_collapsed_groups.remove(key);
            });
        }
    }

    fn collapse_other_groups(&mut self, keep: &str, all_headed: &[String], cx: &mut Context<Self>) {
        self.update_config(cx, |cfg| {
            cfg.sidebar_collapsed_groups.remove(keep);
            for k in all_headed {
                if k != keep {
                    cfg.sidebar_collapsed_groups.insert(k.clone());
                }
            }
        });
    }

    fn set_all_groups_collapsed(
        &mut self,
        all_headed: &[String],
        collapse: bool,
        cx: &mut Context<Self>,
    ) {
        self.update_config(cx, |cfg| {
            for k in all_headed {
                if collapse {
                    cfg.sidebar_collapsed_groups.insert(k.clone());
                } else {
                    cfg.sidebar_collapsed_groups.remove(k);
                }
            }
        });
    }

    fn toggle_pin_group(&mut self, key: &str, cx: &mut Context<Self>) {
        // Pinning probes the key as a directory; an SSH group has none.
        if key.is_empty() || ssh_hop_group_label(key).is_some() || !self.can_spawn_locally(cx) {
            return;
        }
        self.update_config(cx, |cfg| {
            if let Some(pos) = cfg.sidebar_pinned_groups.iter().position(|k| k == key) {
                cfg.sidebar_pinned_groups.remove(pos);
            } else {
                cfg.sidebar_pinned_groups.push(key.to_string());
            }
        });
    }

    fn new_tab_in_group(
        &mut self,
        key: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A local spawn has no meaning on a remote host's group.
        if key.as_deref().and_then(ssh_hop_group_target).is_some() {
            return;
        }
        self.unfold_group(&group_name_key(&key), cx);
        match key {
            Some(path) => self.new_tab_at(path, window, cx),
            None => self.new_tab(window, cx),
        }
    }

    fn new_launcher_tab_in_group(
        &mut self,
        key: Option<PathBuf>,
        command: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if key.as_deref().and_then(ssh_hop_group_target).is_some() {
            return;
        }
        self.unfold_group(&group_name_key(&key), cx);
        self.new_tab_at_with_command(key, command, window, cx);
    }

    fn group_new_tab_menu(
        mut menu: PopupMenu,
        app: &gpui::WeakEntity<Self>,
        key: Option<PathBuf>,
        launchers: &[crate::core::config::LauncherEntry],
        claude_icon: &Option<gpui::ImageSource>,
    ) -> PopupMenu {
        menu = menu.min_w(px(176.));
        let app_term = app.clone();
        let term_key = key.clone();
        menu = menu.item(
            PopupMenuItem::element(|_window, cx| {
                h_flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_shrink_0()
                            .size(px(16.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                Icon::empty()
                                    .path("icons/terminal.svg")
                                    .size(px(14.))
                                    .text_color(cx.theme().muted_foreground),
                            ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_sm()
                            .child(t(L10nKey::SidebarLaunchTerminal)),
                    )
            })
            .on_click(move |_, window, cx| {
                let _ = app_term.update(cx, |this, cx| {
                    this.new_tab_in_group(term_key.clone(), window, cx);
                });
            }),
        );
        if !launchers.is_empty() {
            menu = menu.item(PopupMenuItem::separator());
            for entry in launchers {
                let resolved_agent = crate::core::agent_launcher::resolve_launcher_agent(
                    entry.agent.as_deref(),
                    &entry.command,
                );
                let label = entry.display_name().to_string();
                let command = entry.command.trim().to_string();
                let claude = claude_icon.clone();
                let app_launcher = app.clone();
                let launcher_key = key.clone();
                menu = menu.item(
                    PopupMenuItem::element(move |_window, cx| {
                        h_flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .size(px(16.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(super::sidebar_agent_icons::launcher_icon(
                                        resolved_agent,
                                        &claude,
                                        16.,
                                        cx,
                                    )),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_sm()
                                    .child(label.clone()),
                            )
                    })
                    .on_click(move |_, window, cx| {
                        let _ = app_launcher.update(cx, |this, cx| {
                            this.new_launcher_tab_in_group(
                                launcher_key.clone(),
                                command.clone(),
                                window,
                                cx,
                            );
                        });
                    }),
                );
            }
        }
        let app_manage = app.clone();
        menu = menu.item(PopupMenuItem::separator()).item(
            PopupMenuItem::element(|_window, cx| {
                h_flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_shrink_0()
                            .size(px(16.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                Icon::new(IconName::Settings)
                                    .size(px(14.))
                                    .text_color(cx.theme().muted_foreground),
                            ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(t(L10nKey::SidebarManageLaunchers)),
                    )
            })
            .on_click(move |_, window, cx| {
                let _ = app_manage.update(cx, |this, cx| {
                    this.open_settings_section(
                        crate::ui::settings::SettingsSection::Agents,
                        window,
                        cx,
                    );
                });
            }),
        );
        menu
    }

    fn group_header_menu(
        mut menu: PopupMenu,
        app: &gpui::WeakEntity<Self>,
        key: Option<PathBuf>,
        current_name: String,
        is_pinned: bool,
        is_local: bool,
        can_remove: bool,
        all_headed: Vec<String>,
    ) -> PopupMenu {
        menu = menu.min_w(px(160.));
        let key_str = group_name_key(&key);
        let is_ssh_group = key.as_deref().and_then(ssh_hop_group_target).is_some();
        if is_local && key.is_some() && !is_ssh_group {
            let pin_label = if is_pinned {
                t(L10nKey::SidebarUnpinGroup)
            } else {
                t(L10nKey::SidebarPinGroup)
            };
            let app_pin = app.clone();
            let pin_key = key_str.clone();
            menu = menu.item(
                PopupMenuItem::new(pin_label).on_click(move |_, _window, cx| {
                    let _ = app_pin.update(cx, |this, cx| {
                        this.toggle_pin_group(&pin_key, cx);
                    });
                }),
            );
        }
        if can_remove && let Some(path) = key.clone() {
            let app = app.clone();
            menu = menu.item(
                PopupMenuItem::new(t(L10nKey::SidebarRemoveFolder)).on_click(move |_, _, cx| {
                    let _ = app.update(cx, |this, cx| {
                        WorkspaceStore::forget_sidebar_folder(cx, this.workspace, &path);
                        cx.notify();
                    });
                }),
            );
        }
        if !is_ssh_group {
            let app_new = app.clone();
            let new_key = key.clone();
            menu = menu.item(PopupMenuItem::new(t(L10nKey::SidebarNewTabHere)).on_click(
                move |_, window, cx| {
                    let _ = app_new.update(cx, |this, cx| {
                        this.new_tab_in_group(new_key.clone(), window, cx);
                    });
                },
            ));
        }
        let app_rename = app.clone();
        let rename_key = key.clone();
        menu = menu
            .item(PopupMenuItem::new(t(L10nKey::SidebarRenameGroup)).on_click(
                move |_, window, cx| {
                    let _ = app_rename.update(cx, |this, cx| {
                        this.start_group_rename(
                            rename_key.clone(),
                            current_name.clone(),
                            window,
                            cx,
                        )
                    });
                },
            ))
            .separator();

        let app_others = app.clone();
        let others_keep = key_str.clone();
        let others_headed = all_headed.clone();
        let app_collapse = app.clone();
        let collapse_headed = all_headed.clone();
        let app_expand = app.clone();
        let expand_headed = all_headed;
        menu.item(
            PopupMenuItem::new(t(L10nKey::SidebarCollapseOthers)).on_click(
                move |_, _window, cx| {
                    let _ = app_others.update(cx, |this, cx| {
                        this.collapse_other_groups(&others_keep, &others_headed, cx);
                    });
                },
            ),
        )
        .item(
            PopupMenuItem::new(t(L10nKey::SidebarCollapseAll)).on_click(move |_, _window, cx| {
                let _ = app_collapse.update(cx, |this, cx| {
                    this.set_all_groups_collapsed(&collapse_headed, true, cx);
                });
            }),
        )
        .item(
            PopupMenuItem::new(t(L10nKey::SidebarExpandAll)).on_click(move |_, _window, cx| {
                let _ = app_expand.update(cx, |this, cx| {
                    this.set_all_groups_collapsed(&expand_headed, false, cx);
                });
            }),
        )
    }

    pub(crate) fn activate_visual(
        &mut self,
        n: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(&i) = self.visual_tab_order(cx).get(n) {
            self.activate(i, window, cx);
        }
    }

    /// Which group a tab about to be spawned in `cwd` belongs to, when the
    /// repo probe for that directory has already landed. A bare `None` means
    /// the cache never looked; `Some` is the group [`resolved_group`] reached
    /// — the repo home, the cwd itself under repo-or-directory grouping, or
    /// `Some(None)` for Scratch.
    ///
    /// A tab's group otherwise starts empty and only fills in once its shell
    /// has started and reported a cwd, which parks every new tab in the
    /// scratch group at the bottom of the sidebar until then. A tab spawned
    /// from one already sitting in a repo inherits a warm cache, so seeding
    /// it here lands the tab in its group on the first frame.
    pub(crate) fn spawn_group(
        &self,
        cwd: Option<&Path>,
        cx: &gpui::App,
    ) -> Option<Option<PathBuf>> {
        let cwd = cwd?;
        let host = self
            .window_workspace(cx)
            .as_ref()
            .map_or(crate::ui::host_ops::HostId::LOCAL, |ws| ws.target.host_id());
        let known = cx.try_global::<GitStatusCache>()?.known_repo_for(host, cwd);
        resolved_group(cx.global::<Config>().sidebar_grouping, known, cwd)
    }
}

/// The mark drawn next to the session title, with an optional localized label.
#[derive(Clone, Copy)]
pub(super) struct SidebarStatus {
    pub(super) state: StatusIndicator,
    pub(super) path: &'static str,
    pub(super) color: gpui::Rgba,
}

impl SidebarStatus {
    pub(super) fn resolve(state: StatusIndicator, dark: bool) -> Option<Self> {
        let (path, ink) = match state {
            StatusIndicator::Working => (
                "icons/status/sidebar-working.svg",
                if dark { 0x60a5fa } else { 0x1d4ed8 },
            ),
            StatusIndicator::Done => (
                "icons/status/sidebar-done.svg",
                if dark { 0x34d399 } else { 0x047857 },
            ),
            StatusIndicator::Blocked => ("icons/status/sidebar-input.svg", state.rgb(dark)),
            StatusIndicator::Unknown => (state.icon_path(), state.rgb(dark)),
            StatusIndicator::Idle => return None,
        };
        Some(Self {
            state,
            path,
            color: gpui::rgb(ink),
        })
    }
}

fn folded_color(state: StatusIndicator, dark: bool) -> gpui::Rgba {
    SidebarStatus::resolve(state, dark)
        .map(|status| status.color)
        .unwrap_or_else(|| gpui::rgb(StatusIndicator::Unknown.rgb(dark)))
}

// Rank only the dots, never the sessions. Keep input requests ahead of overflow.
fn folded_statuses(indicators: impl Iterator<Item = StatusIndicator>) -> Vec<StatusIndicator> {
    use StatusIndicator::*;
    let mut dots: Vec<_> = indicators.collect();
    dots.sort_unstable_by_key(|dot| match dot {
        Blocked => 0,
        Working => 1,
        Done => 2,
        Idle | Unknown => 3,
    });
    dots
}

// Preserve a readable title before adding the full localized label beside the icon.
fn sidebar_status_label_width(available: f32, text: f32, rem: f32) -> Option<f32> {
    let width = row_metrics::AVATAR + row_metrics::META_GAP + text;
    (available >= 5. * rem + row_metrics::GAP + width).then_some(width)
}

pub(super) fn group_folder_icon(collapsed: bool) -> &'static str {
    if collapsed {
        "icons/folder-closed.svg"
    } else {
        "icons/folder-open.svg"
    }
}

/// A hop this pane made with `ssh` (or hitty's own SSH engine) from a local
/// window. The far side is not a Host we can git-probe, so the tab must not
/// keep the local repo group it started in.
fn in_pane_ssh_hop(host_is_local: bool, kind: Option<RemoteKind>) -> bool {
    host_is_local && matches!(kind, Some(RemoteKind::Ssh | RemoteKind::NativeSsh))
}

/// Group keys for in-pane SSH hops: `ssh:` + the connection's display identity
/// (profile name, alias, or the address as typed). Every real group root is an
/// absolute path, so a prefixed key — always relative — cannot collide with
/// one. The rest of the config surface ([`group_name_key`], folded groups,
/// custom titles) carries these keys as opaque strings.
const SSH_GROUP_PREFIX: &str = "ssh:";

/// The target behind an `ssh:`-prefixed key string, or `None` for a path key.
fn ssh_hop_group_label(key: &str) -> Option<&str> {
    key.strip_prefix(SSH_GROUP_PREFIX)
}

/// The group key for an in-pane SSH hop to `target`.
fn ssh_hop_group_key(target: &str) -> PathBuf {
    PathBuf::from(format!("{SSH_GROUP_PREFIX}{target}"))
}

/// The SSH target behind a group key, or `None` for a path group.
pub(super) fn ssh_hop_group_target(key: &Path) -> Option<&str> {
    ssh_hop_group_label(key.to_str()?)
}

/// The group a probed cwd resolves to under `grouping`: the repo home when
/// the cache found one, otherwise Scratch — or the cwd itself under
/// repo-or-directory grouping, so a shell in a plain folder still gets a
/// header. `known` is the cache's three-valued answer; a probe that never
/// ran resolves to `None`, no decision, and the tab keeps whatever group it
/// already has rather than bouncing through Scratch mid-probe.
pub(crate) fn resolved_group(
    grouping: SidebarGrouping,
    known: Option<Option<PathBuf>>,
    cwd: &Path,
) -> Option<Option<PathBuf>> {
    Some(match known? {
        Some(root) => Some(root),
        None if grouping == SidebarGrouping::RepoOrDirectory => Some(cwd.to_path_buf()),
        None => None,
    })
}

/// Cwd a path-open reveal should ask the repo cache about.
///
/// A shell that has not reported yet still answers with the directory the
/// open asked for. An in-pane `ssh` hop is not that directory — the tab has
/// left it — so the caller waits rather than unfolding the local folder.
pub(crate) fn probed_group_cwd(
    tab: &crate::ui::app::Tab,
    stored: &Path,
    cx: &gpui::App,
) -> Option<(crate::ui::host_ops::HostId, PathBuf)> {
    if let Some(leaf) = tab.pane.first_leaf() {
        if let Some(view) = leaf.terminal() {
            let view = view.read(cx);
            if in_pane_ssh_hop(
                view.host_id().is_local(),
                view.remote_context().map(|r| r.kind),
            ) {
                return None;
            }
            if let Some(cwd) = view.git_status_cwd() {
                return Some((view.git_host_id(), cwd.to_path_buf()));
            }
        }
    }
    Some((crate::ui::host_ops::HostId::LOCAL, stored.to_path_buf()))
}

#[derive(Debug, PartialEq)]
pub(super) struct Section {
    pub(super) key: Option<PathBuf>,
    pub(super) name: Option<String>,
    pub(super) tabs: Vec<usize>,
    pinned: bool,
}

fn sidebar_sections(
    keys: &[Option<PathBuf>],
    pinned: &[String],
    retained: &[PathBuf],
) -> Vec<Section> {
    let mut active_groups = retained.to_vec();
    for k in keys.iter().flatten() {
        if !active_groups.contains(k) {
            active_groups.push(k.clone());
        }
    }
    let mut pinned_order: Vec<PathBuf> = Vec::new();
    for p_str in pinned {
        // `""` is Scratch, and an SSH key is never pinnable: pinning probes
        // the root as a directory, and a hop's host has no local root.
        if p_str.is_empty() || ssh_hop_group_label(p_str).is_some() {
            continue;
        }
        let path = PathBuf::from(p_str);
        if active_groups.contains(&path) && !pinned_order.contains(&path) {
            pinned_order.push(path);
        }
    }
    let mut unpinned_order: Vec<PathBuf> = active_groups
        .into_iter()
        .filter(|g| !pinned_order.contains(g))
        .collect();
    // SSH groups park between the local project groups and Scratch: a hop's
    // host is a destination, not a local root, and Scratch stays the
    // catch-all at the bottom. Within each kind, first appearance decides.
    let ssh_groups: Vec<PathBuf> = unpinned_order
        .iter()
        .filter(|g| ssh_hop_group_target(g.as_path()).is_some())
        .cloned()
        .collect();
    unpinned_order.retain(|g| ssh_hop_group_target(g.as_path()).is_none());
    unpinned_order.extend(ssh_groups);
    if pinned_order.is_empty() && unpinned_order.is_empty() {
        return vec![Section {
            key: None,
            name: None,
            tabs: (0..keys.len()).collect(),
            pinned: false,
        }];
    }
    let pinned_count = pinned_order.len();
    let mut all_groups = Vec::with_capacity(pinned_count + unpinned_order.len());
    all_groups.extend(pinned_order);
    all_groups.extend(unpinned_order);
    let path_roots: Vec<&PathBuf> = all_groups
        .iter()
        .filter(|g| ssh_hop_group_target(g.as_path()).is_none())
        .collect();
    let mut derived = group_names(&path_roots).into_iter();
    let names: Vec<String> = all_groups
        .iter()
        .map(|root| match ssh_hop_group_target(root.as_path()) {
            Some(target) => target.to_string(),
            None => derived.next().expect("one derived name per path group"),
        })
        .collect();
    let mut sections: Vec<Section> = all_groups
        .into_iter()
        .zip(names)
        .enumerate()
        .map(|(idx, (root, name))| {
            let tabs = (0..keys.len())
                .filter(|&i| keys[i].as_ref() == Some(&root))
                .collect();
            Section {
                key: Some(root),
                name: Some(name),
                tabs,
                pinned: idx < pinned_count,
            }
        })
        .collect();
    let scratch: Vec<usize> = (0..keys.len()).filter(|&i| keys[i].is_none()).collect();
    if !scratch.is_empty() {
        sections.push(Section {
            key: None,
            name: Some(t(L10nKey::SidebarScratchGroup).to_string()),
            tabs: scratch,
            pinned: false,
        });
    }
    sections
}

/// The key a group's custom title is stored under in
/// [`Config::sidebar_group_names`]: the group's root path, with `""` standing
/// for the Scratch group.
pub(crate) fn group_name_key(key: &Option<PathBuf>) -> String {
    key.as_ref()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// What a group header shows: the user's custom title when one is stored,
/// otherwise the name derived from the group's path.
pub(super) fn effective_group_name(cfg: &Config, key: &Option<PathBuf>, derived: String) -> String {
    cfg.sidebar_group_names
        .get(&group_name_key(key))
        .cloned()
        .unwrap_or(derived)
}

fn reordered_rows(
    keys: &[Option<PathBuf>],
    sections: &[Section],
    group: &Option<PathBuf>,
    visible: &[usize],
    from: usize,
    to: usize,
) -> Option<Vec<usize>> {
    let (&moved, &anchor) = (visible.get(from)?, visible.get(to)?);
    if moved == anchor {
        return None;
    }
    let mut members: Vec<usize> = (0..keys.len()).filter(|&i| keys[i] == *group).collect();
    members.retain(|&i| i != moved);
    let at = members.iter().position(|&i| i == anchor)? + usize::from(to > from);
    members.insert(at, moved);

    let mut out: Vec<usize> = Vec::with_capacity(keys.len());
    for g in sections.iter().map(|s| &s.key) {
        if g == group {
            out.extend_from_slice(&members);
        } else {
            out.extend((0..keys.len()).filter(|&i| keys[i] == *g));
        }
    }
    Some(out)
}

fn reordered_local_folder_groups(
    sections: &[Section],
    from: &Path,
    to: &Path,
) -> Option<(Vec<usize>, Vec<PathBuf>)> {
    let mut sections = sections.iter().collect::<Vec<_>>();
    let from = sections
        .iter()
        .position(|section| section.key.as_deref() == Some(from))?;
    let to = sections
        .iter()
        .position(|section| section.key.as_deref() == Some(to))?;
    if from == to {
        return None;
    }
    let moved = sections.remove(from);
    sections.insert(to, moved);
    let tabs = sections
        .iter()
        .flat_map(|section| section.tabs.iter().copied())
        .collect();
    let folders = sections
        .iter()
        .filter_map(|section| section.key.as_ref())
        .filter(|path| ssh_hop_group_target(path).is_none())
        .cloned()
        .collect();
    Some((tabs, folders))
}

fn reordered_pinned(pinned: &[String], from: &Path, to: &Path) -> Option<Vec<String>> {
    if from == to {
        return None;
    }
    let from_str = from.to_string_lossy();
    let to_str = to.to_string_lossy();
    let mut order: Vec<String> = pinned.to_vec();
    let fi = order.iter().position(|k| k == from_str.as_ref())?;
    let ti = order.iter().position(|k| k == to_str.as_ref())?;
    let moved = order.remove(fi);
    order.insert(ti, moved);
    Some(order)
}

fn regrouped_order(keys: &[Option<PathBuf>], from: &Path, to: &Path) -> Option<Vec<usize>> {
    if from == to {
        return None;
    }
    let mut order: Vec<&PathBuf> = Vec::new();
    for k in keys.iter().flatten() {
        if !order.iter().any(|g| *g == k) {
            order.push(k);
        }
    }
    let fi = order.iter().position(|g| g.as_path() == from)?;
    let ti = order.iter().position(|g| g.as_path() == to)?;
    let moved = order.remove(fi);
    order.insert(ti, moved);

    let mut out: Vec<usize> = Vec::with_capacity(keys.len());
    for g in &order {
        out.extend((0..keys.len()).filter(|&i| keys[i].as_ref() == Some(*g)));
    }
    out.extend((0..keys.len()).filter(|&i| keys[i].is_none()));
    Some(out)
}

fn group_names(roots: &[&PathBuf]) -> Vec<String> {
    let comps: Vec<Vec<String>> = roots
        .iter()
        .map(|r| {
            r.components()
                .filter(|c| matches!(c, std::path::Component::Normal(_)))
                .map(|c| c.as_os_str().to_string_lossy().to_string())
                .collect()
        })
        .collect();
    let mut depth = vec![1usize; roots.len()];
    loop {
        let names: Vec<String> = comps
            .iter()
            .zip(&depth)
            .enumerate()
            .map(|(i, (c, &d))| {
                if c.is_empty() {
                    roots[i].display().to_string()
                } else {
                    c[c.len().saturating_sub(d)..].join("/")
                }
            })
            .collect();
        let mut grew = false;
        for i in 0..names.len() {
            let collides = names
                .iter()
                .enumerate()
                .any(|(j, n)| j != i && *n == names[i]);
            if collides && depth[i] < comps[i].len() {
                depth[i] += 1;
                grew = true;
            }
        }
        if !grew {
            return names;
        }
    }
}

/// Whether a `+N −M` is a button, and what it opens if it is.
///
/// One function because the setting is one setting: the sidebar's counts and
/// the Info panel's `changes` row are the same number about the same working
/// tree, and "Open diff preview from sidebar counts" turning one of them into
/// plain text while the other stayed clickable would be a setting that half
/// works.
pub(crate) fn diff_click_cwd<T>(cfg: &Config, target: Option<T>) -> Option<T> {
    cfg.sidebar_diff_preview.then_some(target).flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sidebar_controls_show_the_rendered_title_sizes() {
        let mut config = Config::default();
        assert_eq!(sidebar_title_sizes(&config), (13., 13.));
        config.sidebar_group_font_offset = 1;
        config.sidebar_session_font_offset = -1;
        assert_eq!(sidebar_title_sizes(&config), (14., 12.));
        config.ui_font_size = 20.;
        assert_eq!(sidebar_title_sizes(&config), (14., 15.25));
    }

    #[test]
    fn sidebar_distinguishes_unknown_from_idle_and_read_results() {
        use crate::core::cli_agent::AgentStatus;
        for (agent, unread, icon) in [
            (Some(AgentStatus::Working), false, Some("working")),
            (Some(AgentStatus::Waiting), false, Some("input")),
            (Some(AgentStatus::Done), true, Some("done")),
            (Some(AgentStatus::Done), false, None),
            (Some(AgentStatus::Idle), false, None),
            (None, false, Some("unknown")),
        ] {
            let state = StatusIndicator::of_agent(agent, unread);
            for dark in [false, true] {
                assert_eq!(
                    SidebarStatus::resolve(state, dark).map(|s| s.path),
                    icon.map(|name| match name {
                        "unknown" => "icons/status/unknown.svg".to_owned(),
                        _ => format!("icons/status/sidebar-{name}.svg"),
                    })
                    .as_deref()
                );
            }
        }
    }

    #[test]
    fn folded_dots_put_waiting_sessions_ahead_of_the_overflow() {
        use StatusIndicator::*;
        let states = [Working, Done, Working, Done, Blocked, Unknown, Idle];
        let dots = folded_statuses(states.into_iter());
        assert_eq!(dots.len(), 7);
        assert_eq!(dots[..4], [Blocked, Working, Working, Done]);
        assert_eq!(folded_color(dots[0], false), gpui::rgb(Blocked.rgb(false)));
    }

    #[test]
    fn reading_a_completion_frees_the_row_and_turns_the_folded_dot_gray() {
        use crate::core::cli_agent::AgentStatus;
        for dark in [false, true] {
            for unread in [true, false, true] {
                let state = StatusIndicator::of_agent(Some(AgentStatus::Done), unread);
                assert_eq!(SidebarStatus::resolve(state, dark).is_some(), unread);
                let neutral = gpui::rgb(StatusIndicator::Unknown.rgb(dark));
                assert_eq!(folded_color(state, dark) == neutral, !unread);
            }
        }
    }

    #[test]
    fn sidebar_input_matches_the_waiting_avatar_in_both_themes() {
        let waiting = StatusIndicator::of_status(crate::core::cli_agent::AgentStatus::Waiting);
        for dark in [false, true] {
            let status = SidebarStatus::resolve(waiting, dark).unwrap();
            assert_eq!(status.color, gpui::rgb(waiting.rgb(dark)));
        }
    }

    #[test]
    fn narrow_rows_keep_the_icon_without_shortening_the_localized_label() {
        let width = row_metrics::AVATAR + row_metrics::META_GAP + 80.;
        let limit = width + row_metrics::GAP + 5. * 16.;
        assert_eq!(sidebar_status_label_width(limit, 80., 16.), Some(width));
        assert_eq!(sidebar_status_label_width(limit - 1., 80., 16.), None);
        assert_eq!(sidebar_status_label_width(limit, 80., 20.), None);
    }

    #[test]
    fn sidebar_activity_steps_through_compact_labels_and_calendar_dates() {
        let at = DateTime::parse_from_rfc3339("2026-11-16T14:30:00+08:00").unwrap();
        let now = |age| at + chrono::TimeDelta::milliseconds(age);
        assert_eq!(
            activity_label(&now(MINUTE_MS - 1), &at),
            (None, Some(at.timestamp_millis() + MINUTE_MS))
        );
        assert_eq!(
            activity_label(&now(MINUTE_MS), &at),
            (
                Some("1m".into()),
                Some(at.timestamp_millis() + 2 * MINUTE_MS)
            )
        );
        for (age, label) in [(3 * MINUTE_MS, "3m"), (HOUR_MS, "1h"), (2 * DAY_MS, "2d")] {
            assert_eq!(activity_label(&now(age), &at).0.as_deref(), Some(label));
        }
        assert_eq!(
            activity_label(&now(7 * DAY_MS), &at),
            (Some("11/16".into()), None)
        );
    }

    fn p(s: &str) -> PathBuf {
        PathBuf::from(s)
    }

    #[test]
    fn folders_show_the_group_state_without_an_arrow() {
        assert_eq!(group_folder_icon(false), "icons/folder-open.svg");
        assert_eq!(group_folder_icon(true), "icons/folder-closed.svg");
    }

    #[gpui::test]
    fn ssh_group_icons_follow_the_same_settings_as_project_groups(cx: &mut gpui::TestAppContext) {
        use crate::ui::app::{Tab, test_window::harness};
        use crate::ui::pane::Pane;

        let (app, mut vcx) = harness(cx);
        vcx.simulate_resize(size(px(800.), px(600.)));
        let ssh_key = ssh_hop_group_key("dev-box");
        app.update(&mut vcx, |app, cx| {
            cx.global_mut::<Config>().sidebar_grouping = SidebarGrouping::Repo;
            app.tabs = [p("/w/project"), ssh_key.clone()]
                .into_iter()
                .map(|group| {
                    let tab = Tab::new(Pane::Empty);
                    *tab.sidebar_group.borrow_mut() = Some(group);
                    tab
                })
                .collect();
            app.active = 0;
            cx.notify();
        });

        for collapsed in [false, true] {
            for icons in [SidebarProjectIcons::Auto, SidebarProjectIcons::Folder] {
                app.update(&mut vcx, |_, cx| {
                    let cfg = cx.global_mut::<Config>();
                    cfg.sidebar_project_icons = icons;
                    cfg.sidebar_collapsed_groups = if collapsed {
                        ["/w/project".into(), ssh_key.to_string_lossy().into_owned()]
                            .into_iter()
                            .collect()
                    } else {
                        Default::default()
                    };
                    cx.notify();
                });
                vcx.run_until_parked();
                for (group, chevron, mark) in [
                    (0, "sidebar-group-chevron-0", "sidebar-group-mark-0"),
                    (1, "sidebar-group-chevron-1", "sidebar-group-mark-1"),
                ] {
                    assert_eq!(
                        vcx.debug_bounds(chevron).is_some(),
                        icons == SidebarProjectIcons::Auto,
                        "group={group}, collapsed={collapsed}, icons={icons:?}"
                    );
                    assert!(
                        vcx.debug_bounds(mark).is_some(),
                        "group={group}, collapsed={collapsed}, icons={icons:?}"
                    );
                }
            }
        }
    }

    #[gpui::test]
    fn hover_actions_leave_the_right_chevron_available_for_folding(cx: &mut gpui::TestAppContext) {
        use crate::ui::app::{Tab, test_window::harness};
        use crate::ui::pane::Pane;

        let (app, mut vcx) = harness(cx);
        vcx.simulate_resize(size(px(800.), px(600.)));
        app.update(&mut vcx, |app, cx| {
            cx.global_mut::<Config>().sidebar_grouping = SidebarGrouping::Repo;
            let tab = Tab::new(Pane::Empty);
            *tab.sidebar_group.borrow_mut() = Some(p("/w/project"));
            app.tabs = vec![tab, Tab::new(Pane::Empty)];
            app.active = 0;
            cx.notify();
        });
        vcx.run_until_parked();

        let arrow = vcx.debug_bounds("sidebar-group-chevron-0").unwrap();
        vcx.simulate_mouse_move(arrow.center(), None, gpui::Modifiers::none());
        vcx.run_until_parked();
        let actions = vcx.debug_bounds("sidebar-group-actions-0").unwrap();
        assert!(actions.size.width > px(0.) && actions.right() <= arrow.left());
        assert_eq!(actions.size.height, px(28.));
        // Pane::Empty has just a 16px avatar on the metadata line.
        // A branch or working directory uses an 18px text line instead.
        let height = vcx.debug_bounds("sidebar-tab-row-0").unwrap().size.height;
        assert!(
            (px(48.)..=px(50.)).contains(&height),
            "row height {height:?}"
        );
        let pin = vcx.debug_bounds("sidebar-group-pin-0").unwrap();
        assert_eq!(pin.size, size(px(20.), px(20.)));
        vcx.simulate_click(pin.center(), gpui::Modifiers::none());
        vcx.run_until_parked();
        assert!(app.read_with(&vcx, |_, cx| {
            !cx.global::<Config>().sidebar_pinned_groups.is_empty()
        }));
        assert!(vcx.debug_bounds("sidebar-tab-row-0").is_some());
        assert_eq!(vcx.debug_bounds("sidebar-group-chevron-0"), Some(arrow));
        vcx.simulate_click(arrow.center(), gpui::Modifiers::none());
        vcx.run_until_parked();
        assert!(vcx.debug_bounds("sidebar-tab-row-0").is_none());
        assert!(vcx.debug_bounds("sidebar-tab-row-1").is_some());

        vcx.simulate_click(
            arrow.center(),
            gpui::Modifiers {
                alt: true,
                ..Default::default()
            },
        );
        vcx.run_until_parked();
        assert!(vcx.debug_bounds("sidebar-tab-row-0").is_some());
        assert!(vcx.debug_bounds("sidebar-tab-row-1").is_none());
    }

    #[gpui::test]
    fn logo_arrows_reveal_on_hover_and_keyboard_focus_without_shifting_summary(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::core::cli_agent::{AgentSessionState, AgentStatus, CLIAgent};
        use crate::daemon::protocol::DaemonMsg;
        use crate::ui::app::{Tab, test_window::harness};
        use crate::ui::pane::{Pane, PaneSlot};
        use gpui::Focusable;

        let (app, mut vcx) = harness(cx);
        vcx.simulate_resize(size(px(800.), px(600.)));
        let project = p("/w/very-long-project-name-for-stability");
        let project_key = project.to_string_lossy().into_owned();
        let other = p("/w/other");
        let _daemon = app.update_in(&mut vcx, |app, window, cx| {
            let cfg = cx.global_mut::<Config>();
            cfg.sidebar_width = 180.;
            cfg.sidebar_grouping = SidebarGrouping::Repo;
            cfg.sidebar_project_icons = SidebarProjectIcons::Auto;
            cfg.sidebar_collapsed_groups = [project_key.clone()].into_iter().collect();
            let (view, mut daemon) = crate::terminal::view::quiet_test_pane(1, window, cx);
            DaemonMsg::Agent(Some(CLIAgent::Codex))
                .encode(&mut daemon)
                .unwrap();
            DaemonMsg::AgentStatus(Some(AgentSessionState {
                status: AgentStatus::Waiting,
                rich: true,
                ..Default::default()
            }))
            .encode(&mut daemon)
            .unwrap();
            let first = Tab::new(Pane::leaf(PaneSlot::Ready(view)));
            *first.sidebar_group.borrow_mut() = Some(project.clone());
            let second = Tab::new(Pane::Empty);
            *second.sidebar_group.borrow_mut() = Some(other);
            app.tabs = vec![first, second];
            app.active = 1;
            cx.notify();
            daemon
        });
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            vcx.run_until_parked();
            let ready = app.read_with(&vcx, |app, cx| {
                app.tabs[0].focused_agent_badge(None, cx).indicator()
                    == Some(StatusIndicator::Blocked)
            });
            if ready {
                app.update(&mut vcx, |_, cx| cx.notify());
                vcx.run_until_parked();
                if vcx.debug_bounds("sidebar-group-dots-0").is_some() {
                    break;
                }
            }
            assert!(
                std::time::Instant::now() < deadline,
                "waiting for daemon agent status"
            );
            std::thread::yield_now();
        }

        // At rest: chevron slot is reserved, glyph and hover actions are hidden.
        let rest_arrow = vcx.debug_bounds("sidebar-group-chevron-0").unwrap();
        let rest_title = vcx.debug_bounds("sidebar-group-title-0").unwrap();
        let rest_count = vcx.debug_bounds("sidebar-group-count-0").unwrap();
        let rest_dots = vcx.debug_bounds("sidebar-group-dots-0").unwrap();
        assert!(vcx.debug_bounds("sidebar-group-chevron-glyph-0").is_none());
        assert!(vcx.debug_bounds("sidebar-group-pin-0").is_none());

        // Hover over the title: arrow and actions appear with zero layout shift.
        vcx.simulate_mouse_move(rest_title.center(), None, gpui::Modifiers::none());
        vcx.run_until_parked();
        assert!(vcx.debug_bounds("sidebar-group-chevron-glyph-0").is_some());
        assert!(vcx.debug_bounds("sidebar-group-pin-0").is_some());
        assert_eq!(vcx.debug_bounds("sidebar-group-title-0"), Some(rest_title));
        assert_eq!(vcx.debug_bounds("sidebar-group-count-0"), Some(rest_count));
        assert_eq!(vcx.debug_bounds("sidebar-group-dots-0"), Some(rest_dots));
        assert_eq!(
            vcx.debug_bounds("sidebar-group-chevron-0"),
            Some(rest_arrow)
        );

        // Moving pointer away hides them again.
        vcx.simulate_mouse_move(point(px(700.), px(400.)), None, gpui::Modifiers::none());
        vcx.run_until_parked();
        assert!(vcx.debug_bounds("sidebar-group-chevron-glyph-0").is_none());
        assert!(vcx.debug_bounds("sidebar-group-pin-0").is_none());

        // Mouse click toggles folding without stealing focus from the previous control.
        let search_focus =
            app.read_with(&vcx, |app, cx| app.sidebar_search.read(cx).focus_handle(cx));
        vcx.update(|window, cx| search_focus.focus(window, cx));
        vcx.run_until_parked();
        vcx.simulate_click(rest_title.center(), gpui::Modifiers::none());
        vcx.run_until_parked();
        assert!(app.read_with(&vcx, |_, cx| {
            !cx.global::<Config>()
                .sidebar_collapsed_groups
                .contains(&project_key)
        }));
        vcx.update(|window, _| assert!(search_focus.is_focused(window)));

        // Refold for keyboard-focus stability checks.
        app.update(&mut vcx, |_, cx| {
            cx.global_mut::<Config>()
                .sidebar_collapsed_groups
                .insert(project_key.clone());
            cx.notify();
        });
        vcx.run_until_parked();
        vcx.update(|window, cx| search_focus.focus(window, cx));
        vcx.run_until_parked();

        let mut reached = false;
        for _ in 0..20 {
            vcx.simulate_keystrokes("tab");
            if vcx.debug_bounds("sidebar-group-chevron-glyph-0").is_some() {
                reached = true;
                break;
            }
        }
        assert!(reached, "Tab navigation should reach the logo group header");
        assert!(vcx.debug_bounds("sidebar-group-pin-0").is_some());
        assert_eq!(vcx.debug_bounds("sidebar-group-title-0"), Some(rest_title));
        assert_eq!(vcx.debug_bounds("sidebar-group-count-0"), Some(rest_count));
        assert_eq!(vcx.debug_bounds("sidebar-group-dots-0"), Some(rest_dots));
        assert_eq!(
            vcx.debug_bounds("sidebar-group-chevron-0"),
            Some(rest_arrow)
        );

        let space = gpui::Keystroke::parse("space").unwrap();
        vcx.simulate_event(gpui::KeyDownEvent {
            keystroke: space.clone(),
            is_held: false,
            prefer_character_input: false,
        });
        vcx.simulate_event(gpui::KeyUpEvent { keystroke: space });
        assert!(app.read_with(&vcx, |_, cx| {
            !cx.global::<Config>()
                .sidebar_collapsed_groups
                .contains(&project_key)
        }));

        // Tabbing into the header's action buttons keeps arrow and actions visible.
        vcx.simulate_keystrokes("tab");
        assert!(vcx.debug_bounds("sidebar-group-chevron-glyph-0").is_some());
        assert!(vcx.debug_bounds("sidebar-group-pin-0").is_some());

        // Tabbing past the remaining actions hides them again.
        for _ in 0..3 {
            vcx.simulate_keystrokes("tab");
        }
        assert!(vcx.debug_bounds("sidebar-group-chevron-glyph-0").is_none());

        // Folder mode never adds a trailing arrow, even on hover.
        app.update(&mut vcx, |_, cx| {
            cx.global_mut::<Config>().sidebar_project_icons = SidebarProjectIcons::Folder;
            cx.notify();
        });
        vcx.run_until_parked();
        vcx.simulate_mouse_move(rest_title.center(), None, gpui::Modifiers::none());
        vcx.run_until_parked();
        assert!(vcx.debug_bounds("sidebar-group-chevron-0").is_none());
        assert!(vcx.debug_bounds("sidebar-group-chevron-glyph-0").is_none());
    }

    #[gpui::test]
    fn sidebar_diff_counts_align_with_the_right_edge_without_clipping_branches(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::core::cli_agent::{AgentSessionState, AgentStatus, CLIAgent};
        use crate::daemon::protocol::DaemonMsg;
        use crate::terminal::git_status::RepoSnapshot;
        use crate::ui::app::{Tab, test_window::harness};
        use crate::ui::host_ops::HostId;
        use crate::ui::pane::{Pane, PaneSlot};

        let (app, mut vcx) = harness(cx);
        vcx.simulate_resize(size(px(800.), px(600.)));
        let alpha = p("/w/alpha");
        let beta = p("/w/beta");
        let _daemons = app.update_in(&mut vcx, |app, window, cx| {
            let cfg = cx.global_mut::<Config>();
            cfg.sidebar_width = 340.;
            cfg.sidebar_grouping = SidebarGrouping::Repo;
            cfg.sidebar_project_icons = SidebarProjectIcons::Auto;
            let git = cx.global_mut::<GitStatusCache>();
            git.finish_probe(
                HostId::LOCAL,
                &alpha,
                Some(RepoSnapshot {
                    root: alpha.clone(),
                    home: alpha.clone(),
                    branch: "main".into(),
                    counts: Some((12, 3)),
                }),
            );
            git.finish_probe(
                HostId::LOCAL,
                &beta,
                Some(RepoSnapshot {
                    root: beta.clone(),
                    home: beta.clone(),
                    branch: "feature/sidebar-hover-arrows-alignment".into(),
                    counts: Some((18, 4)),
                }),
            );
            assert!(git.begin_probe(HostId::LOCAL, &alpha));
            assert!(git.begin_probe(HostId::LOCAL, &beta));
            let mut daemons = Vec::new();
            let mut tabs = Vec::new();
            for (i, repo) in [alpha.clone(), beta.clone()].into_iter().enumerate() {
                let (view, mut daemon) =
                    crate::terminal::view::quiet_test_pane(i as u64 + 1, window, cx);
                DaemonMsg::Cwd(repo.clone()).encode(&mut daemon).unwrap();
                DaemonMsg::Agent(Some(CLIAgent::Kimi))
                    .encode(&mut daemon)
                    .unwrap();
                DaemonMsg::AgentStatus(Some(AgentSessionState {
                    status: AgentStatus::Waiting,
                    rich: true,
                    ..Default::default()
                }))
                .encode(&mut daemon)
                .unwrap();
                let tab = Tab::new(Pane::leaf(PaneSlot::Ready(view)));
                *tab.sidebar_group.borrow_mut() = Some(repo);
                tabs.push(tab);
                daemons.push(daemon);
            }
            app.tabs = tabs;
            app.active = 0;
            cx.notify();
            daemons
        });

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            vcx.run_until_parked();
            let state = app.read_with(&vcx, |app, cx| {
                app.tabs
                    .iter()
                    .map(|tab| {
                        let cwd = tab
                            .pane
                            .first_leaf()
                            .and_then(|leaf| leaf.terminal().map(|v| v.read(cx).cwd()));
                        let git_cwd = tab.pane.first_leaf().and_then(|leaf| {
                            leaf.terminal()
                                .map(|v| v.read(cx).git_status_cwd().map(Path::to_path_buf))
                        });
                        let git = tab.git_status(None, cx);
                        let badge = tab.focused_agent_badge(None, cx).indicator();
                        (cwd, git_cwd, git, badge)
                    })
                    .collect::<Vec<_>>()
            });
            let cwds_ready = state.iter().all(|(cwd, _, _, badge)| {
                matches!(cwd, Some(Some(_))) && *badge == Some(StatusIndicator::Blocked)
            });
            if cwds_ready {
                vcx.executor()
                    .advance_clock(std::time::Duration::from_millis(350));
                app.update(&mut vcx, |_, cx| cx.notify());
                vcx.run_until_parked();
                let missing: Vec<_> = [
                    "sidebar-diff-0",
                    "sidebar-diff-1",
                    "sidebar-status-0",
                    "sidebar-status-1",
                    "sidebar-branch-0",
                    "sidebar-branch-1",
                ]
                .into_iter()
                .filter(|selector| vcx.debug_bounds(selector).is_none())
                .collect();
                if missing.is_empty() {
                    break;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "missing={missing:?} state={state:?}"
                );
            } else {
                assert!(
                    std::time::Instant::now() < deadline,
                    "cwds not ready state={state:?}"
                );
            }
            std::thread::yield_now();
        }

        // Wide sidebar: counts align directly beneath line 1's status on the right edge.
        let branch0 = vcx.debug_bounds("sidebar-branch-0").unwrap();
        let branch1 = vcx.debug_bounds("sidebar-branch-1").unwrap();
        let diff0 = vcx.debug_bounds("sidebar-diff-0").unwrap();
        let diff1 = vcx.debug_bounds("sidebar-diff-1").unwrap();
        let status0 = vcx.debug_bounds("sidebar-status-0").unwrap();
        let status1 = vcx.debug_bounds("sidebar-status-1").unwrap();
        assert_eq!(diff0.right(), status0.right());
        assert_eq!(diff1.right(), status1.right());
        assert!(diff0.left() > branch0.right() + px(40.));
        assert!(diff0.left() >= branch0.right());
        assert!(diff1.left() >= branch1.right());

        // Hovering the row leaves the diff counts anchored in place.
        vcx.simulate_mouse_move(branch0.center(), None, gpui::Modifiers::none());
        vcx.run_until_parked();
        assert_eq!(vcx.debug_bounds("sidebar-diff-0"), Some(diff0));
        vcx.simulate_mouse_move(point(px(700.), px(400.)), None, gpui::Modifiers::none());
        vcx.run_until_parked();

        // Narrow sidebar: counts stay right-aligned without overlapping either branch.
        app.update(&mut vcx, |_, cx| {
            cx.global_mut::<Config>().sidebar_width = 180.;
            cx.notify();
        });
        vcx.run_until_parked();
        let narrow_branch0 = vcx.debug_bounds("sidebar-branch-0").unwrap();
        let narrow_branch1 = vcx.debug_bounds("sidebar-branch-1").unwrap();
        let narrow_diff0 = vcx.debug_bounds("sidebar-diff-0").unwrap();
        let narrow_diff1 = vcx.debug_bounds("sidebar-diff-1").unwrap();
        let narrow_status0 = vcx.debug_bounds("sidebar-status-0").unwrap();
        let narrow_status1 = vcx.debug_bounds("sidebar-status-1").unwrap();
        assert_eq!(narrow_diff0.right(), narrow_status0.right());
        assert_eq!(narrow_diff1.right(), narrow_status1.right());
        assert!(narrow_branch0.size.width > px(0.));
        assert!(narrow_diff0.left() >= narrow_branch0.right());
        assert!(narrow_diff1.left() >= narrow_branch1.right());
    }

    #[gpui::test]
    fn only_logo_mode_has_trailing_arrows(cx: &mut gpui::TestAppContext) {
        use crate::ui::app::{Tab, test_window::harness};
        use crate::ui::pane::Pane;

        let (app, mut vcx) = harness(cx);
        vcx.simulate_resize(size(px(800.), px(600.)));
        app.update(&mut vcx, |app, cx| {
            cx.global_mut::<Config>().sidebar_grouping = SidebarGrouping::Repo;
            let tab = Tab::new(Pane::Empty);
            *tab.sidebar_group.borrow_mut() = Some(p("/w/project"));
            app.tabs = vec![tab, Tab::new(Pane::Empty)];
            app.active = 0;
            cx.notify();
        });

        for icons in [SidebarProjectIcons::Auto, SidebarProjectIcons::Folder] {
            app.update(&mut vcx, |_, cx| {
                let cfg = cx.global_mut::<Config>();
                cfg.sidebar_project_icons = icons;
                cx.notify();
            });
            vcx.run_until_parked();
            let axis = vcx
                .debug_bounds("workspace-head-avatar")
                .unwrap()
                .center()
                .x;
            assert_eq!(
                vcx.debug_bounds("sidebar-search-icon").unwrap().center().x,
                axis
            );
            let mark = vcx.debug_bounds("sidebar-group-mark-0").unwrap();
            let project = vcx.debug_bounds("sidebar-group-chevron-0");
            let scratch = vcx.debug_bounds("sidebar-group-chevron-1");
            assert_eq!(project.is_some(), icons == SidebarProjectIcons::Auto);
            assert_eq!(mark.center().x, axis);
            assert_eq!(scratch.is_some(), project.is_some());
            if icons == SidebarProjectIcons::Folder {
                assert_eq!(mark.size.width, px(row_metrics::CHEVRON));
                continue;
            }
            if let Some(arrow) = project {
                let row = vcx.debug_bounds("sidebar-tab-row-0").unwrap();
                assert!(arrow.center().x > row.center().x);
                assert_eq!(arrow.center().x, scratch.unwrap().center().x);
            }
            let header = vcx.debug_bounds("sidebar-group-title-0").unwrap();
            let session = vcx.debug_bounds("sidebar-tab-title-0").unwrap();
            let scratch_header = vcx.debug_bounds("sidebar-group-title-1").unwrap();
            let scratch_session = vcx.debug_bounds("sidebar-tab-title-1").unwrap();
            assert_eq!(session.left(), scratch_session.left());
            assert_eq!(scratch_header.left(), scratch_session.left());
            assert_eq!(header.left(), session.left());
        }
    }

    #[gpui::test]
    fn grouped_rows_indent_their_contents_but_keep_the_full_click_target(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::ui::app::{Tab, test_window::harness};
        use crate::ui::pane::Pane;

        let (app, mut vcx) = harness(cx);
        vcx.simulate_resize(size(px(800.), px(600.)));
        app.update(&mut vcx, |app, cx| {
            cx.global_mut::<Config>().sidebar_grouping = SidebarGrouping::Repo;
            app.tabs = [Some(p("/w/project")), Some(p("/w/project")), None]
                .into_iter()
                .map(|group| {
                    let tab = Tab::new(Pane::Empty);
                    *tab.sidebar_group.borrow_mut() = group;
                    tab
                })
                .collect();
            app.active = 0;
            cx.notify();
        });
        vcx.run_until_parked();

        let grouped_row = vcx.debug_bounds("sidebar-tab-row-0").unwrap();
        let grouped_project = vcx.debug_bounds("sidebar-tab-avatar-0").unwrap();
        let grouped_scratch = vcx.debug_bounds("sidebar-tab-avatar-2").unwrap();
        let second_row = vcx.debug_bounds("sidebar-tab-row-1").unwrap();
        vcx.simulate_click(
            point(second_row.left() + px(2.), second_row.center().y),
            gpui::Modifiers::none(),
        );
        vcx.run_until_parked();
        assert_eq!(app.read_with(&vcx, |app, _| app.active), 1);

        app.update(&mut vcx, |_, cx| {
            cx.global_mut::<Config>().sidebar_grouping = SidebarGrouping::None;
            cx.notify();
        });
        vcx.run_until_parked();
        let flat_row = vcx.debug_bounds("sidebar-tab-row-0").unwrap();
        let flat_project = vcx.debug_bounds("sidebar-tab-avatar-0").unwrap();
        let flat_scratch = vcx.debug_bounds("sidebar-tab-avatar-2").unwrap();
        assert_eq!(grouped_row.left(), flat_row.left());
        assert_eq!(grouped_row.size.width, flat_row.size.width);
        assert_eq!(
            grouped_project.left() - flat_project.left(),
            px(row_metrics::GROUP_INDENT)
        );
        assert_eq!(
            grouped_scratch.left() - flat_scratch.left(),
            px(row_metrics::GROUP_INDENT)
        );
    }

    #[gpui::test]
    fn remote_windows_ignore_local_pins_and_cannot_change_them(cx: &mut gpui::TestAppContext) {
        use crate::core::session::{
            RemoteRef, RemoteTarget, WindowView, WindowViews, WorkspaceId, WorkspaceStore,
        };
        use crate::ui::app::{Tab, test_window::harness};
        use crate::ui::pane::Pane;

        let (app, mut vcx) = harness(cx);
        app.update(&mut vcx, |app, cx| {
            let pinned = vec!["/w/alpha".to_string(), "/w/empty".to_string()];
            let cfg = cx.global_mut::<Config>();
            cfg.tab_bar_position = crate::core::config::TabBarPosition::Left;
            cfg.sidebar_pinned_groups = pinned.clone();
            app.tabs = ["/w/beta", "/w/alpha"]
                .map(|key| {
                    let tab = Tab::new(Pane::Empty);
                    *tab.sidebar_group.borrow_mut() = Some(p(key));
                    tab
                })
                .into();
            app.sidebar_dir_cache
                .borrow_mut()
                .insert(p("/w/empty"), true);
            assert_eq!(app.visual_tab_order(cx), vec![1, 0]);

            let remote = WindowView::on_remote(RemoteRef::new(
                RemoteTarget::Alias {
                    alias: "build-box".into(),
                },
                WorkspaceId::new(),
            ));
            app.workspace = remote.id;
            WorkspaceStore::install_for_test(
                cx,
                WindowViews {
                    views: vec![remote],
                    active: None,
                },
            );

            assert_eq!(app.visual_tab_order(cx), vec![0, 1]);
            let sections = app.sidebar_sections(&app.sidebar_group_keys(cx), cx);
            assert_eq!(sections.len(), 2, "local empty pins stay hidden remotely");
            assert!(sections.iter().all(|section| !section.pinned));
            app.toggle_pin_group("/w/remote", cx);
            app.toggle_pin_group("/w/alpha", cx);
            assert_eq!(cx.global::<Config>().sidebar_pinned_groups, pinned);
        });
    }

    #[test]
    fn custom_group_titles_override_derived_names_by_key() {
        let mut cfg = Config::default();
        let repo = Some(p("/w/hitty"));
        assert_eq!(
            effective_group_name(&cfg, &repo, "hitty".into()),
            "hitty",
            "no entry: the derived name stands"
        );

        cfg.sidebar_group_names
            .insert(group_name_key(&repo), "mine".into());
        cfg.sidebar_group_names
            .insert(group_name_key(&None), "inbox".into());
        assert_eq!(effective_group_name(&cfg, &repo, "hitty".into()), "mine");
        assert_eq!(
            effective_group_name(&cfg, &None, "Scratch".into()),
            "inbox",
            "the scratch group renames through the \"\" key"
        );
        assert_eq!(
            effective_group_name(&cfg, &Some(p("/w/other")), "other".into()),
            "other",
            "an entry only covers its own group"
        );
    }

    #[test]
    fn diff_preview_setting_gates_the_click_target() {
        let mut cfg = Config::default();
        assert!(cfg.sidebar_diff_preview, "default is today's behaviour");
        assert_eq!(
            diff_click_cwd(&cfg, Some(p("/w/repo"))),
            Some(p("/w/repo")),
            "enabled: the counts are a click target"
        );

        cfg.sidebar_diff_preview = false;
        assert_eq!(
            diff_click_cwd(&cfg, Some(p("/w/repo"))),
            None,
            "disabled: no cwd, so no cursor and no toggle_diff_overlay"
        );
    }

    #[test]
    fn diff_click_target_needs_a_repo_either_way() {
        let mut cfg = Config::default();
        assert_eq!(diff_click_cwd::<PathBuf>(&cfg, None), None);
        cfg.sidebar_diff_preview = false;
        assert_eq!(diff_click_cwd::<PathBuf>(&cfg, None), None);
    }

    #[test]
    fn a_probed_non_repo_groups_by_folder_only_in_the_fallback_mode() {
        let cwd = p("/w/plain");
        assert_eq!(
            resolved_group(SidebarGrouping::RepoOrDirectory, Some(None), &cwd),
            Some(Some(p("/w/plain")))
        );
        assert_eq!(
            resolved_group(SidebarGrouping::Repo, Some(None), &cwd),
            Some(None),
            "under Repo a probed non-repo still falls to Scratch"
        );
        // Never probed: no decision in either mode, so the tab keeps the
        // group it already has instead of bouncing through Scratch.
        assert_eq!(resolved_group(SidebarGrouping::Repo, None, &cwd), None);
        assert_eq!(
            resolved_group(SidebarGrouping::RepoOrDirectory, None, &cwd),
            None
        );
    }

    #[test]
    fn a_known_repo_home_wins_over_the_folder_in_both_modes() {
        for mode in [SidebarGrouping::Repo, SidebarGrouping::RepoOrDirectory] {
            assert_eq!(
                resolved_group(mode, Some(Some(p("/w/repo"))), &p("/w/repo/sub")),
                Some(Some(p("/w/repo")))
            );
        }
    }

    #[gpui::test]
    fn ssh_exit_rejoins_the_cached_repo_before_the_git_poll(cx: &mut gpui::TestAppContext) {
        use crate::daemon::protocol::DaemonMsg;
        use crate::terminal::git_status::RepoSnapshot;
        use crate::ui::app::{Tab, test_window::harness};
        use crate::ui::host_ops::HostId;
        use crate::ui::pane::{Pane, PaneSlot};

        let (app, mut vcx) = harness(cx);
        app.update_in(&mut vcx, |app, window, cx| {
            cx.global_mut::<Config>().sidebar_grouping = SidebarGrouping::Repo;
            let cwd = p("/w/project/src");
            let repo = p("/w/project");
            cx.global_mut::<GitStatusCache>().finish_probe(
                HostId::LOCAL,
                &cwd,
                Some(RepoSnapshot {
                    root: repo.clone(),
                    home: repo.clone(),
                    branch: "main".into(),
                    counts: None,
                }),
            );
            let (view, mut daemon) = crate::terminal::view::quiet_test_pane(1, window, cx);
            let tab = Tab::new(Pane::leaf(PaneSlot::Ready(view.clone())));
            *tab.sidebar_group.borrow_mut() = Some(ssh_hop_group_key("dev"));
            app.tabs = vec![tab];
            DaemonMsg::RemoteContext(None).encode(&mut daemon).unwrap();
            DaemonMsg::Cwd(cwd.clone()).encode(&mut daemon).unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while view.read(cx).cwd().as_ref() != Some(&cwd) {
                assert!(
                    std::time::Instant::now() < deadline,
                    "waiting for daemon cwd"
                );
                std::thread::yield_now();
            }
            assert!(view.read(cx).git_status_cwd().is_none());
            assert_eq!(app.sidebar_group_keys(cx), vec![Some(repo)]);
        });
    }

    #[test]
    fn an_in_pane_ssh_hop_is_not_the_local_repo() {
        assert!(in_pane_ssh_hop(true, Some(RemoteKind::Ssh)));
        assert!(in_pane_ssh_hop(true, Some(RemoteKind::NativeSsh)));
        assert!(
            !in_pane_ssh_hop(true, Some(RemoteKind::Wsl)),
            "WSL still has a path this machine can read"
        );
        assert!(!in_pane_ssh_hop(true, None));
        assert!(
            !in_pane_ssh_hop(false, Some(RemoteKind::Ssh)),
            "a remote workspace probes git on that host"
        );
    }

    #[test]
    fn an_ssh_group_key_round_trips_its_target() {
        let key = ssh_hop_group_key("deploy@prod-web");
        assert_eq!(ssh_hop_group_target(&key), Some("deploy@prod-web"));
        assert_eq!(group_name_key(&Some(key)), "ssh:deploy@prod-web");
        assert!(ssh_hop_group_target(&p("/w/repo")).is_none());
    }

    #[test]
    fn sections_place_ssh_groups_between_local_groups_and_scratch() {
        let keys = vec![
            Some(p("/w/beta")),
            None,
            Some(ssh_hop_group_key("dev-box")),
            Some(p("/w/alpha")),
            Some(ssh_hop_group_key("prod-web")),
            Some(ssh_hop_group_key("dev-box")),
        ];
        let sections = sidebar_sections(&keys, &[], &[]);
        let shape: Vec<(Option<PathBuf>, Option<String>, Vec<usize>)> = sections
            .into_iter()
            .map(|s| (s.key, s.name, s.tabs))
            .collect();
        assert_eq!(
            shape,
            vec![
                (Some(p("/w/beta")), Some("beta".into()), vec![0]),
                (Some(p("/w/alpha")), Some("alpha".into()), vec![3]),
                (
                    Some(ssh_hop_group_key("dev-box")),
                    Some("dev-box".into()),
                    vec![2, 5]
                ),
                (
                    Some(ssh_hop_group_key("prod-web")),
                    Some("prod-web".into()),
                    vec![4]
                ),
                (None, Some("Scratch".into()), vec![1]),
            ]
        );

        // A stale SSH key hand-edited into the pin list must not pin
        // anything: the pinned probe would treat it as a directory.
        let pinned = vec![ssh_hop_group_key("dev-box").to_string_lossy().into_owned()];
        let sections = sidebar_sections(&keys, &pinned, &[]);
        assert!(sections.iter().all(|section| !section.pinned));
    }

    #[gpui::test]
    fn ssh_groups_cannot_be_pinned(cx: &mut gpui::TestAppContext) {
        use crate::ui::app::test_window::harness;

        let (app, mut vcx) = harness(cx);
        app.update(&mut vcx, |app, cx| {
            app.toggle_pin_group("ssh:dev-box", cx);
            assert!(
                cx.global::<Config>().sidebar_pinned_groups.is_empty(),
                "the SSH group guard refuses the pin before it reaches config"
            );
        });
    }

    #[test]
    fn sections_order_groups_by_first_appearance_scratch_last() {
        let keys = vec![
            Some(p("/w/beta")),
            None,
            Some(p("/w/alpha")),
            Some(p("/w/beta")),
        ];
        let sections = sidebar_sections(&keys, &[], &[]);
        let shape: Vec<(Option<PathBuf>, Option<String>, Vec<usize>, bool)> = sections
            .into_iter()
            .map(|s| (s.key, s.name, s.tabs, s.pinned))
            .collect();
        assert_eq!(
            shape,
            vec![
                (Some(p("/w/beta")), Some("beta".into()), vec![0, 3], false),
                (Some(p("/w/alpha")), Some("alpha".into()), vec![2], false),
                (None, Some("Scratch".into()), vec![1], false),
            ]
        );

        let flat = sidebar_sections(&[None, None], &[], &[]);
        assert_eq!(flat.len(), 1);
        assert_eq!(flat[0].name, None);
        assert_eq!(flat[0].tabs, vec![0, 1]);
        assert!(!flat[0].pinned);
    }

    #[test]
    fn sections_place_pinned_groups_first_in_stored_order_and_keep_empty_ones_on_local() {
        let keys = vec![
            Some(p("/w/beta")),
            None,
            Some(p("/w/alpha")),
            Some(p("/w/gamma")),
        ];
        let pinned = vec![
            "/w/gamma".to_string(),
            "".to_string(),
            "/w/absent".to_string(),
            "/w/alpha".to_string(),
            "/w/gamma".to_string(),
        ];

        let local_sections = sidebar_sections(&keys, &pinned, &[p("/w/absent")]);
        let local_shape: Vec<(Option<PathBuf>, Option<String>, Vec<usize>, bool)> = local_sections
            .into_iter()
            .map(|s| (s.key, s.name, s.tabs, s.pinned))
            .collect();
        assert_eq!(
            local_shape,
            vec![
                (Some(p("/w/gamma")), Some("gamma".into()), vec![3], true),
                (Some(p("/w/absent")), Some("absent".into()), vec![], true),
                (Some(p("/w/alpha")), Some("alpha".into()), vec![2], true),
                (Some(p("/w/beta")), Some("beta".into()), vec![0], false),
                (None, Some("Scratch".into()), vec![1], false),
            ]
        );

        let remote_sections = sidebar_sections(&keys, &pinned, &[]);
        let remote_shape: Vec<(Option<PathBuf>, Option<String>, Vec<usize>, bool)> =
            remote_sections
                .into_iter()
                .map(|s| (s.key, s.name, s.tabs, s.pinned))
                .collect();
        assert_eq!(
            remote_shape,
            vec![
                (Some(p("/w/gamma")), Some("gamma".into()), vec![3], true),
                (Some(p("/w/alpha")), Some("alpha".into()), vec![2], true),
                (Some(p("/w/beta")), Some("beta".into()), vec![0], false),
                (None, Some("Scratch".into()), vec![1], false),
            ],
            "a pin changes order without adding a directory"
        );

        let remote_flat = sidebar_sections(&[None, None], &["/w/absent".into()], &[]);
        assert_eq!(remote_flat.len(), 1);
        assert_eq!(remote_flat[0].name, None);
        assert_eq!(remote_flat[0].tabs, vec![0, 1]);
    }

    #[test]
    fn an_empty_folder_stays_between_its_neighbors_and_can_move() {
        let (a, b, c) = (p("/w/alpha"), p("/w/beta"), p("/w/gamma"));
        let keys = [
            Some(a.clone()),
            Some(c.clone()),
            Some(ssh_hop_group_key("host")),
        ];
        let remembered = [a.clone(), b.clone(), c.clone()];
        let sections = sidebar_sections(&keys, &[], &remembered);
        assert_eq!(sections[1].key.as_ref(), Some(&b));
        assert!(sections[1].tabs.is_empty());
        assert_eq!(sections[3].key, keys[2]);
        let with_session = [Some(a.clone()), Some(c.clone()), Some(b.clone())];
        assert_eq!(
            sidebar_sections(&with_session, &[], &remembered)[1]
                .key
                .as_ref(),
            Some(&b)
        );
        let (tabs, folders) = reordered_local_folder_groups(&sections, &b, &c).unwrap();
        assert_eq!(tabs, [0, 1, 2]);
        assert_eq!(folders, [a, c, b]);
    }

    #[test]
    fn reordered_pinned_moves_within_pinned_list() {
        let pinned = vec![
            "/w/alpha".to_string(),
            "/w/beta".to_string(),
            "/w/gamma".to_string(),
        ];
        assert_eq!(
            reordered_pinned(&pinned, &p("/w/gamma"), &p("/w/alpha")),
            Some(vec![
                "/w/gamma".to_string(),
                "/w/alpha".to_string(),
                "/w/beta".to_string(),
            ])
        );
        assert_eq!(
            reordered_pinned(&pinned, &p("/w/alpha"), &p("/w/alpha")),
            None
        );
        assert_eq!(
            reordered_pinned(&pinned, &p("/w/unknown"), &p("/w/alpha")),
            None
        );
    }

    /// The badge on a row and the tab ⌘N opens are two readings of one order,
    /// taken in two places. Grouping makes them diverge from `self.tabs`
    /// order — tab 3 sits in the second row here — so if they are ever read
    /// off different things, the badge names a chord that opens another tab.
    #[test]
    fn a_row_badge_names_the_chord_that_opens_that_row() {
        let keys = vec![
            Some(p("/w/beta")),
            None,
            Some(p("/w/alpha")),
            Some(p("/w/beta")),
        ];
        let pinned = vec!["/w/alpha".to_string()];
        // What `visual_tab_order` returns for a left tab bar.
        let order: Vec<usize> = sidebar_sections(&keys, &pinned, &[])
            .into_iter()
            .flat_map(|s| s.tabs)
            .collect();
        assert_eq!(order, vec![2, 0, 3, 1]);

        let mut badge_pos = vec![0usize; keys.len()];
        for (n, i) in order.iter().copied().enumerate() {
            badge_pos[i] = n;
        }
        for (row, tab) in order.iter().copied().enumerate() {
            // ActivateTabN → activate_visual(N - 1) → order[N - 1].
            let chord = tab_badge_label(badge_pos[tab]);
            let opens = order[badge_pos[tab]];
            assert_eq!(
                opens, tab,
                "row {row} badges ⌘{chord}, which opens tab {opens}"
            );
        }
    }

    #[test]
    fn reordered_rows_moves_within_the_group_only() {
        let keys = vec![
            Some(p("/w/alpha")),
            Some(p("/w/beta")),
            Some(p("/w/alpha")),
            None,
        ];
        let alpha = Some(p("/w/alpha"));
        assert_eq!(
            reordered_rows(
                &keys,
                &sidebar_sections(&keys, &[], &[]),
                &alpha,
                &[0, 2],
                0,
                1
            ),
            Some(vec![2, 0, 1, 3])
        );
        assert_eq!(
            reordered_rows(
                &keys,
                &sidebar_sections(&keys, &[], &[]),
                &alpha,
                &[0, 2],
                1,
                0
            ),
            Some(vec![2, 0, 1, 3])
        );
        assert_eq!(
            reordered_rows(
                &keys,
                &sidebar_sections(&keys, &[], &[]),
                &alpha,
                &[0, 2],
                1,
                1
            ),
            None
        );
    }

    #[test]
    fn reordered_rows_leaves_filtered_out_rows_alone() {
        let keys = vec![Some(p("/w/a")), Some(p("/w/a")), Some(p("/w/a"))];
        let a = Some(p("/w/a"));
        assert_eq!(
            reordered_rows(&keys, &sidebar_sections(&keys, &[], &[]), &a, &[0, 2], 0, 1),
            Some(vec![1, 2, 0])
        );
    }

    #[test]
    fn regrouped_order_moves_the_group_into_the_target_slot() {
        let keys = vec![
            Some(p("/w/alpha")),
            None,
            Some(p("/w/beta")),
            Some(p("/w/alpha")),
            Some(p("/w/gamma")),
        ];
        assert_eq!(
            regrouped_order(&keys, &p("/w/gamma"), &p("/w/alpha")),
            Some(vec![4, 0, 3, 2, 1])
        );
        assert_eq!(
            regrouped_order(&keys, &p("/w/alpha"), &p("/w/gamma")),
            Some(vec![2, 4, 0, 3, 1])
        );
    }

    #[test]
    fn regrouped_order_ignores_self_and_unknown_roots() {
        let keys = vec![Some(p("/w/alpha")), Some(p("/w/beta"))];
        assert_eq!(regrouped_order(&keys, &p("/w/alpha"), &p("/w/alpha")), None);
        assert_eq!(regrouped_order(&keys, &p("/w/gone"), &p("/w/beta")), None);
        assert_eq!(regrouped_order(&keys, &p("/w/alpha"), &p("/w/gone")), None);
    }

    #[test]
    fn group_names_disambiguate_only_the_collisions() {
        let (a, b, c) = (
            p("/home/u/work/app"),
            p("/home/u/fork/app"),
            p("/home/u/hitty"),
        );
        let names = group_names(&[&a, &b, &c]);
        assert_eq!(names, vec!["work/app", "fork/app", "hitty"]);
    }

    #[test]
    fn group_names_handle_suffix_roots() {
        let (short, long) = (p("/app"), p("/x/app"));
        let names = group_names(&[&short, &long]);
        assert_eq!(names, vec!["app", "x/app"]);
    }

    #[gpui::test]
    fn closing_the_last_session_leaves_its_unpinned_directory_in_the_sidebar(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::core::session::{WindowView, WindowViews};
        use crate::ui::app::{Tab, test_window::harness};
        use crate::ui::pane::Pane;
        use hitty_core::core::machine::LayoutDelta;

        let (app, mut vcx) = harness(cx);
        vcx.simulate_resize(size(px(900.), px(600.)));
        let root = tempfile::tempdir().unwrap();
        app.update(&mut vcx, |app, cx| {
            WorkspaceStore::install_for_test(
                cx,
                WindowViews {
                    views: vec![WindowView {
                        id: app.workspace,
                        ..WindowView::default()
                    }],
                    active: Some(app.workspace),
                },
            );
        });

        // Exercise both a close made in the window and one received from the daemon.
        for (via_daemon, placeholder) in [(false, "sidebar-ghost-0"), (true, "sidebar-ghost-1")] {
            let path = root.path().join(placeholder);
            std::fs::create_dir(&path).unwrap();
            vcx.update(|window, cx| {
                app.update(cx, |app, cx| {
                    cx.global_mut::<Config>().sidebar_grouping = SidebarGrouping::RepoOrDirectory;
                    let tab = Tab::new(Pane::Empty);
                    *tab.sidebar_group.borrow_mut() = Some(path.clone());
                    let id = tab.tree_id.get();
                    app.tabs.push(tab);
                    if via_daemon {
                        assert!(app.apply_layout_delta(
                            &LayoutDelta::TabClosed { tab: id },
                            window,
                            cx
                        ));
                    } else {
                        app.close_tab(0, window, cx);
                    }
                    assert!(app.tabs.is_empty());
                    assert!(cx.global::<Config>().sidebar_pinned_groups.is_empty());
                });
            });
            vcx.run_until_parked();
            app.read_with(&vcx, |app, cx| {
                let section = app
                    .sidebar_sections(&[], cx)
                    .into_iter()
                    .find(|section| section.key.as_deref() == Some(path.as_path()))
                    .expect("the directory keeps its sidebar section");
                assert!(section.tabs.is_empty());
                assert!(!section.pinned);
                assert!(app.sidebar_open(cx));
            });
            assert!(vcx.debug_bounds("session-sidebar").is_some());
            assert!(vcx.debug_bounds(placeholder).is_some());
        }
    }

    #[gpui::test]
    fn a_folder_stays_open_when_its_session_changes_directories(cx: &mut gpui::TestAppContext) {
        use crate::core::session::{WindowView, WindowViews};
        use crate::ui::app::{Tab, test_window::harness};
        use crate::ui::pane::Pane;

        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        let (app, mut vcx) = harness(cx);
        vcx.simulate_resize(size(px(900.), px(600.)));
        app.update(&mut vcx, |app, cx| {
            cx.global_mut::<Config>().sidebar_grouping = SidebarGrouping::RepoOrDirectory;
            WorkspaceStore::install_for_test(
                cx,
                WindowViews {
                    views: vec![WindowView {
                        id: app.workspace,
                        ..WindowView::default()
                    }],
                    active: Some(app.workspace),
                },
            );
            let tab = Tab::new(Pane::Empty);
            *tab.sidebar_group.borrow_mut() = Some(first.path().to_path_buf());
            app.tabs.push(tab);
            cx.notify();
        });
        vcx.run_until_parked();
        assert!(vcx.debug_bounds("sidebar-tab-row-0").is_some());
        app.update(&mut vcx, |app, cx| {
            *app.tabs[0].sidebar_group.borrow_mut() = Some(second.path().to_path_buf());
            cx.notify();
        });
        vcx.run_until_parked();
        assert!(vcx.debug_bounds("sidebar-ghost-0").is_some());
        assert!(vcx.debug_bounds("sidebar-tab-row-0").is_some());
    }

    #[gpui::test]
    fn toggling_pin_leaves_the_same_empty_folder_and_placeholder(cx: &mut gpui::TestAppContext) {
        use crate::core::session::{
            RemoteRef, RemoteTarget, WindowView, WindowViews, WorkspaceId, WorkspaceStore,
        };
        use crate::ui::app::test_window::harness;

        let (app, mut vcx) = harness(cx);
        vcx.simulate_resize(size(px(900.), px(600.)));
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path();
        let key = path.to_string_lossy();

        app.update(&mut vcx, |app, cx| {
            let cfg = cx.global_mut::<Config>();
            cfg.tab_bar_position = crate::core::config::TabBarPosition::Left;
            cfg.sidebar_grouping = SidebarGrouping::Repo;
            cfg.sidebar_pinned_groups = vec![key.to_string()];
            // Pin metadata alone has no directory membership.
            assert!(!app.sidebar_open(cx));
            assert!(!app.left_panel_open(cx));
            WorkspaceStore::install_for_test(
                cx,
                WindowViews {
                    views: vec![WindowView {
                        id: app.workspace,
                        sidebar_folders: Some(vec![path.to_path_buf()]),
                        ..WindowView::default()
                    }],
                    active: Some(app.workspace),
                },
            );
            assert!(app.sidebar_open(cx));
            assert!(app.left_panel_open(cx));
            cx.notify();
        });
        vcx.run_until_parked();
        assert!(
            vcx.debug_bounds("session-sidebar").is_some(),
            "left sidebar renders local folders at 0 sessions"
        );
        assert!(vcx.debug_bounds("sidebar-ghost-0").is_some());

        // Flat grouping hides directory groups, so 0 tabs hides the sidebar again.
        app.update(&mut vcx, |app, cx| {
            cx.global_mut::<Config>().sidebar_grouping = SidebarGrouping::None;
            assert!(!app.sidebar_open(cx));
            cx.global_mut::<Config>().sidebar_grouping = SidebarGrouping::RepoOrDirectory;
            assert!(app.sidebar_open(cx));

            app.toggle_pin_group(&key, cx);
            assert!(app.sidebar_open(cx));
            assert!(!app.sidebar_sections(&[], cx)[0].pinned);
        });
        vcx.run_until_parked();
        assert!(vcx.debug_bounds("sidebar-ghost-0").is_some());

        app.update(&mut vcx, |app, cx| {
            // Remote windows never render local folders.
            let mut remote = WindowView::on_remote(RemoteRef::new(
                RemoteTarget::Alias {
                    alias: "build-box".into(),
                },
                WorkspaceId::new(),
            ));
            remote.sidebar_folders = Some(vec![path.to_path_buf()]);
            app.workspace = remote.id;
            WorkspaceStore::install_for_test(
                cx,
                WindowViews {
                    views: vec![remote],
                    active: None,
                },
            );
            assert!(!app.sidebar_open(cx));
        });
    }
}
