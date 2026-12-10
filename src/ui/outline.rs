use gpui::{
    AnyElement, Context, Entity, EntityId, FontWeight, SharedString, Window, div, prelude::*, px,
    rems,
};
use gpui_component::{ActiveTheme as _, h_flex, v_flex};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;

use crate::core::config::RightPanelTab;
use crate::ui::{
    app::HittyApp,
    i18n::{L10nKey, t},
};

/// Headings a Markdown preview needs before its outline is worth taking the
/// panel for. A one-heading document — `CONTEXT.md` and its like — would put a
/// single row where the file tree was, which costs the reader more than it
/// gives them.
const FOLLOW_MIN_HEADINGS: usize = 2;

#[derive(Clone, Debug, PartialEq, serde::Deserialize)]
pub(crate) struct Heading {
    pub depth: u8,
    pub text: String,
    pub anchor: String,
}

/// A Markdown preview in front of the reader, with everything an outline
/// entry for it is built from.
struct FrontMarkdown {
    path: PathBuf,
    /// The file's editing state — the identity an entry's click is checked
    /// against, so a row can never navigate a document that replaced it.
    owner: EntityId,
    /// What the headings are parsed from.
    source: SharedString,
    reading: Entity<crate::ui::markdown_preview::MarkdownPreview>,
}

#[derive(Default)]
pub(crate) struct OutlineState {
    markdown: Option<(EntityId, SharedString)>,
    headings: Arc<Vec<(Heading, usize)>>,
    list: Option<gpui::ListState>,
    list_rem: Option<gpui::Pixels>,
    loading: bool,
    active_anchor: Option<String>,
    revealed_anchor: Option<String>,
    /// Whether the panel is showing Outline for the document in front because
    /// of the follow rather than because the reader asked for it. Decided once
    /// a frame by [`HittyApp::sync_outline_follow`], and the one answer
    /// [`HittyApp::right_panel_shown_tab`] hands out.
    pub(crate) follow_showing: bool,
    #[cfg(any(windows, target_os = "macos"))]
    html_key: Option<(EntityId, EntityId, u64)>,
    #[cfg(any(windows, target_os = "macos"))]
    html_headings: Vec<Heading>,
    #[cfg(any(windows, target_os = "macos"))]
    html_pending: bool,
}

// The pinned renderer does not expose its heading AST. Use its exact parser
// and anchor convention, then confirm each anchor against the rendered AST.
fn markdown_headings(source: &str) -> Vec<Heading> {
    use html5ever::tendril::TendrilSink as _;
    use markup5ever_rcdom::{Handle, NodeData, RcDom};

    fn html_block(node: &Handle) -> Option<bool> {
        let NodeData::Element { name, .. } = &node.data else {
            return None;
        };
        Some(matches!(
            name.local.as_ref(),
            "address"
                | "article"
                | "aside"
                | "blockquote"
                | "body"
                | "br"
                | "details"
                | "dialog"
                | "dd"
                | "div"
                | "dl"
                | "dt"
                | "fieldset"
                | "figcaption"
                | "figure"
                | "footer"
                | "form"
                | "h1"
                | "h2"
                | "h3"
                | "h4"
                | "h5"
                | "h6"
                | "head"
                | "header"
                | "hgroup"
                | "hr"
                | "html"
                | "li"
                | "link"
                | "main"
                | "meta"
                | "nav"
                | "ol"
                | "option"
                | "p"
                | "pre"
                | "script"
                | "section"
                | "source"
                | "table"
                | "td"
                | "th"
                | "title"
                | "tr"
                | "ul"
        ))
    }
    // The renderer minifies HTML before parsing it. In particular, trailing
    // spaces inside an inline element are trimmed even before following text.
    fn html_text(
        node: &Handle,
        trim_left: bool,
        trim_right: bool,
        preserve: bool,
        text: &mut String,
    ) {
        match &node.data {
            NodeData::Text { contents } => {
                let contents = contents.borrow();
                if preserve {
                    text.push_str(&contents);
                    return;
                }
                let mut contents: &str = &contents;
                if trim_left || text.ends_with(' ') {
                    contents = contents.trim_start_matches(|c: char| c.is_ascii_whitespace());
                }
                if trim_right {
                    contents = contents.trim_end_matches(|c: char| c.is_ascii_whitespace());
                }
                let mut space = false;
                for c in contents.chars() {
                    if c.is_ascii_whitespace() {
                        if !space {
                            text.push(' ');
                        }
                        space = true;
                    } else {
                        text.push(c);
                        space = false;
                    }
                }
            }
            NodeData::Element { name, .. }
                if matches!(name.local.as_ref(), "img" | "script" | "style") => {}
            NodeData::Element { name, .. } if name.local.as_ref() == "br" => {
                while text.ends_with(' ') {
                    text.pop();
                }
                text.push('\n');
            }
            _ => {
                let children = node.children.borrow();
                let preserve = matches!(&node.data, NodeData::Element { name, .. }
                    if matches!(name.local.as_ref(), "pre" | "textarea"));
                for (index, child) in children.iter().enumerate() {
                    let left = if index == 0 {
                        html_block(node).unwrap_or(false) || trim_left
                    } else {
                        children[..index]
                            .iter()
                            .rev()
                            .find_map(html_block)
                            .unwrap_or(trim_left)
                    };
                    let right = children[index + 1..]
                        .iter()
                        .find_map(html_block)
                        .unwrap_or(true);
                    html_text(child, left, right, preserve, text);
                }
            }
        }
    }

    fn visit_html(node: &Handle, used: &mut HashSet<String>, headings: &mut Vec<Heading>) {
        if let NodeData::Element { name, .. } = &node.data {
            let tag = name.local.as_ref();
            if let Some(depth) = ["h1", "h2", "h3", "h4", "h5", "h6"]
                .iter()
                .position(|name| *name == tag)
            {
                let mut text = String::new();
                html_text(node, true, true, false, &mut text);
                push_heading(depth as u8 + 1, text.trim().to_owned(), used, headings);
                return;
            }
            // Match the renderer's block containers. Table cells and inline
            // containers do not emit independently navigable heading blocks.
            if !matches!(
                tag,
                "html"
                    | "body"
                    | "head"
                    | "address"
                    | "article"
                    | "aside"
                    | "blockquote"
                    | "details"
                    | "summary"
                    | "dialog"
                    | "div"
                    | "dl"
                    | "fieldset"
                    | "figcaption"
                    | "figure"
                    | "footer"
                    | "form"
                    | "header"
                    | "main"
                    | "nav"
                    | "ol"
                    | "ul"
                    | "li"
                    | "p"
                    | "pre"
                    | "section"
            ) {
                return;
            }
        }
        for child in node.children.borrow().iter() {
            visit_html(child, used, headings);
        }
    }

    // Match Paragraph::text in the pinned renderer: formatting contributes
    // its children, images contribute no text, and inline HTML tags are not
    // literal heading text. mdast's Display instead retains those tags.
    fn heading_text(node: &markdown::mdast::Node, text: &mut String) {
        use markdown::mdast::Node;
        match node {
            Node::Text(node) => text.push_str(&node.value.replace('\n', " ")),
            Node::InlineCode(node) => text.push_str(&node.value),
            Node::InlineMath(node) => text.push_str(&node.value),
            Node::Break(_) => text.push('\n'),
            Node::FootnoteReference(node) => {
                text.push_str(&format!("[{}]", node.identifier));
            }
            Node::Html(node) => {
                let name = node
                    .value
                    .trim()
                    .trim_start_matches('<')
                    .split(|c: char| c.is_ascii_whitespace() || c == '/' || c == '>')
                    .next()
                    .unwrap_or_default();
                if name.eq_ignore_ascii_case("br") {
                    text.push('\n');
                }
            }
            Node::Heading(_)
            | Node::Emphasis(_)
            | Node::Strong(_)
            | Node::Delete(_)
            | Node::Link(_)
            | Node::LinkReference(_) => {
                for child in node.children().into_iter().flatten() {
                    heading_text(child, text);
                }
            }
            _ => {}
        }
    }
    fn push_heading(
        depth: u8,
        text: String,
        used: &mut HashSet<String>,
        headings: &mut Vec<Heading>,
    ) {
        let base: String = text
            .trim()
            .to_lowercase()
            .chars()
            .filter_map(|c| {
                if c.is_whitespace() {
                    Some('-')
                } else if c.is_alphanumeric() || c == '-' || c == '_' {
                    Some(c)
                } else {
                    None
                }
            })
            .collect();
        let mut anchor = base.clone();
        let mut suffix = 1;
        while !used.insert(anchor.clone()) {
            anchor = format!("{base}-{suffix}");
            suffix += 1;
        }
        headings.push(Heading {
            depth,
            text: text.replace('\n', " "),
            anchor,
        });
    }
    fn visit(
        node: &markdown::mdast::Node,
        used: &mut HashSet<String>,
        headings: &mut Vec<Heading>,
    ) {
        use markdown::mdast::Node;
        match node {
            Node::Heading(heading) => {
                let mut text = String::new();
                heading_text(node, &mut text);
                push_heading(heading.depth, text, used, headings);
            }
            Node::Html(html) => {
                let dom = html5ever::parse_document(RcDom::default(), Default::default())
                    .one(html.value.as_str());
                visit_html(&dom.document, used, headings);
            }
            Node::Root(_) | Node::Blockquote(_) | Node::List(_) | Node::ListItem(_) => {
                for child in node.children().into_iter().flatten() {
                    visit(child, used, headings);
                }
            }
            _ => {}
        }
    }
    let mut headings = Vec::new();
    if let Ok(node) = markdown::to_mdast(source, &markdown::ParseOptions::gfm()) {
        visit(&node, &mut HashSet::new(), &mut headings);
    }
    headings
}

impl HittyApp {
    #[cfg(feature = "markdown-visual-tests")]
    pub(crate) fn markdown_outline_for_profile(&self, cx: &gpui::App) -> Option<usize> {
        let front = self.front_markdown_preview(cx)?;
        let outline = &self.right_panel.outline;
        (!outline.loading
            && outline
                .markdown
                .as_ref()
                .is_some_and(|(owner, source)| *owner == front.owner && *source == front.source))
        .then_some(outline.headings.len())
    }

    pub(crate) fn render_panel_outline(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let title = self.panel_title(t(L10nKey::PanelOutlineTitle), None, None, window, cx);
        if self.document_front() == Some(crate::ui::app::OverlayTop::Code) {
            if let Some(front) = self.front_markdown_preview(cx) {
                self.sync_markdown_outline(front.owner, front.source.clone(), &front.reading, cx);
                let headings = self.right_panel.outline.headings.clone();
                let active = front.reading.read(cx).outline_heading(&headings, cx);
                let reveal = active != self.right_panel.outline.revealed_anchor;
                self.right_panel.outline.active_anchor = active.clone();
                self.right_panel.outline.revealed_anchor = active.clone();
                let filename = front
                    .path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_string();
                if headings.is_empty() {
                    let body = v_flex()
                        .px_2()
                        .py_1()
                        .gap_1()
                        .child(
                            div()
                                .px_2()
                                .py_1()
                                .text_size(rems(12. / 16.))
                                .text_color(cx.theme().muted_foreground)
                                .truncate()
                                .child(filename),
                        )
                        .child(self.panel_empty(
                            t(if self.right_panel.outline.loading {
                                L10nKey::PanelLoading
                            } else {
                                L10nKey::PanelOutlineEmpty
                            }),
                            None,
                            cx,
                        ));
                    return self.panel_scroll(body.into_any_element(), title);
                }
                let first_layout = self.right_panel.outline.list.is_none();
                let count = headings.len() + 1;
                let list = self
                    .right_panel
                    .outline
                    .list
                    .get_or_insert_with(|| {
                        gpui::ListState::new(count, gpui::ListAlignment::Top, px(128.))
                            .measure_all()
                    })
                    .clone();
                if self.right_panel.outline.list_rem != Some(window.rem_size()) {
                    self.right_panel.outline.list_rem = Some(window.rem_size());
                    list.remeasure();
                }
                if reveal
                    && let Some(index) = headings
                        .iter()
                        .position(|(heading, _)| Some(heading.anchor.as_str()) == active.as_deref())
                {
                    if first_layout {
                        list.scroll_to(gpui::ListOffset {
                            item_ix: if index == 0 { 0 } else { index + 1 },
                            offset_in_item: px(0.),
                        });
                    } else {
                        list.scroll_to_reveal_item(index + 1);
                    }
                }
                let owner = front.owner;
                let reading = front.reading;
                let app = cx.weak_entity();
                let rows = gpui::list(list.clone(), move |index, _, cx| {
                    let row = if index == 0 {
                        div()
                            .px_2()
                            .py_1()
                            .text_size(rems(12. / 16.))
                            .text_color(cx.theme().muted_foreground)
                            .truncate()
                            .child(filename.clone())
                            .into_any_element()
                    } else {
                        let heading = headings[index - 1].0.clone();
                        let selected = Some(heading.anchor.as_str()) == active.as_deref();
                        app.update(cx, |_, cx| {
                            Self::markdown_outline_row(
                                heading,
                                selected,
                                owner,
                                reading.clone(),
                                cx,
                            )
                        })
                        .unwrap_or_else(|_| div().into_any_element())
                    };
                    div().pb_1().child(row).into_any_element()
                })
                .size_full()
                .pt_1();
                let viewport = self.right_panel.scroll.clone();
                viewport.set_offset(Default::default());
                let scrollbar = gpui_component::scroll::Scrollbar::vertical(
                    &super::markdown_preview::ListScrollHandle {
                        list,
                        viewport: viewport.clone(),
                    },
                );
                return v_flex()
                    .flex_1()
                    .min_h_0()
                    .child(title)
                    .child(
                        div()
                            .id("right-panel-body")
                            .flex_1()
                            .min_h_0()
                            .relative()
                            .px_2()
                            .track_scroll(&viewport)
                            .child(rows)
                            .child(
                                div()
                                    .absolute()
                                    .inset_0()
                                    .child(scrollbar.id("right-panel-body-scrollbar")),
                            ),
                    )
                    .into_any_element();
            }
            #[cfg(any(windows, target_os = "macos"))]
            if let Some(html) = self.editor.html.clone() {
                let current = self
                    .tab_code()
                    .and_then(|code| code.active_file())
                    .is_some_and(|file| {
                        file.preview
                            && file.input.entity_id() == html.read(cx).owner
                            && file.path == html.read(cx).path
                    });
                if current && html.read(cx).ready() {
                    self.sync_html_outline(&html, cx);
                    let generation = html.read(cx).outline_generation();
                    let owner = html.read(cx).owner;
                    let entries = self.right_panel.outline.html_headings.clone();
                    let mut body = v_flex().px_2().py_1().gap_1();
                    for (ix, heading) in entries.iter().enumerate() {
                        let heading = heading.clone();
                        let target = html.clone();
                        body = body.child(
                            div()
                                .id(("outline-html", ix))
                                .debug_selector(move || format!("outline-html-{ix}"))
                                .pl(px(8. + f32::from(heading.depth.saturating_sub(1)) * 12.))
                                .pr_2()
                                .py_1()
                                .rounded(px(5.))
                                .text_size(rems(13. / 16.))
                                .truncate()
                                .cursor_pointer()
                                .hover(|s| s.bg(cx.theme().secondary))
                                .child(heading.text.clone())
                                .on_click(cx.listener(move |app, _, window, cx| {
                                    if !app
                                        .tab_code()
                                        .and_then(|code| code.active_file())
                                        .is_some_and(|file| {
                                            file.preview && file.input.entity_id() == owner
                                        })
                                    {
                                        return;
                                    }
                                    let result =
                                        target.read(cx).navigate_heading(&heading, generation, cx);
                                    if let Ok(receiver) = result {
                                        cx.spawn_in(window, async move |_app, cx| {
                                            if html_reply(receiver).await.as_deref()
                                                == Some("false")
                                            {
                                                let _ = cx.update(|window, cx| {
                                                    use gpui_component::WindowExt as _;
                                                    window.push_notification(
                                                        t(L10nKey::PanelOutlineUnavailable),
                                                        cx,
                                                    );
                                                });
                                            }
                                        })
                                        .detach();
                                    }
                                })),
                        );
                    }
                    if entries.is_empty() {
                        body =
                            body.child(self.panel_empty(t(L10nKey::PanelOutlineEmpty), None, cx));
                    }
                    return self.panel_scroll(body.into_any_element(), title);
                }
            }
            return self.panel_scroll(
                self.panel_empty(t(L10nKey::PanelOutlineEmpty), None, cx),
                title,
            );
        }
        if self.document_front().is_some() {
            return self.panel_scroll(
                self.panel_empty(t(L10nKey::PanelOutlineEmpty), None, cx),
                title,
            );
        }
        let leaf = self
            .tabs
            .get(self.active)
            .and_then(|tab| tab.detail_pane(window, cx));
        if leaf
            .as_ref()
            .is_some_and(|leaf| leaf.read(cx).agent().is_some())
        {
            let body = self
                .turns_section(leaf.as_ref(), false, cx)
                .unwrap_or_else(|| self.panel_empty(t(L10nKey::PanelOutlineEmpty), None, cx));
            return self.panel_scroll(body, title);
        }
        if let Some(leaf) = leaf.as_ref() {
            let commands = leaf.read(cx).terminal.command_entries();
            if !commands.is_empty() {
                let mut body = v_flex().px_2().py_1().gap_1();
                for entry in commands {
                    let target = leaf.clone();
                    let valid = entry.row.is_some();
                    let id = entry.id;
                    body = body.child(
                        div()
                            .id(("outline-command", id as usize))
                            .debug_selector(move || format!("outline-command-{id}"))
                            .px_2()
                            .py_1()
                            .rounded(px(5.))
                            .text_size(rems(13. / 16.))
                            .text_color(if valid {
                                cx.theme().foreground
                            } else {
                                cx.theme().muted_foreground
                            })
                            .when(valid, |el| {
                                el.cursor_pointer().hover(|s| s.bg(cx.theme().secondary))
                            })
                            .child(div().truncate().child(entry.text))
                            .child(
                                div()
                                    .text_size(rems(11. / 16.))
                                    .text_color(cx.theme().muted_foreground)
                                    .child(match (entry.done, entry.exit) {
                                        (true, Some(code)) => format!("exit {code}"),
                                        (true, None) => t(L10nKey::PanelAgentDone).into(),
                                        (false, _) => t(L10nKey::PanelAgentWorking).into(),
                                    }),
                            )
                            .on_click(cx.listener(move |app, _, window, cx| {
                                let current = app
                                    .tabs
                                    .get(app.active)
                                    .and_then(|tab| tab.detail_pane(window, cx));
                                if current.as_ref().map(|pane| pane.entity_id())
                                    != Some(target.entity_id())
                                {
                                    return;
                                }
                                if !target.update(cx, |view, cx| view.scroll_to_command(id, cx)) {
                                    use gpui_component::WindowExt as _;
                                    window
                                        .push_notification(t(L10nKey::PanelOutlineUnavailable), cx);
                                }
                            })),
                    );
                }
                return self.panel_scroll(body.into_any_element(), title);
            }
        }
        let body = self.panel_empty(t(L10nKey::PanelOutlineEmpty), None, cx);
        self.panel_scroll(body, title)
    }

    fn markdown_outline_row(
        heading: Heading,
        selected: bool,
        owner: EntityId,
        target: Entity<crate::ui::markdown_preview::MarkdownPreview>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let anchor = heading.anchor.clone();
        let selector = format!("outline-heading-{}", heading.anchor);
        let active_selector = format!("outline-active-heading-{}", heading.anchor);
        h_flex()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector.clone())
            .items_center()
            .gap_2()
            .pl(px(8. + f32::from(heading.depth.saturating_sub(1)) * 12.))
            .pr_2()
            .py_1()
            .rounded(px(5.))
            .cursor_pointer()
            .when(selected, |row| {
                row.bg(cx.theme().list_active)
                    .font_weight(FontWeight::SEMIBOLD)
            })
            .when(!selected, |row| {
                row.hover(|style| style.bg(cx.theme().secondary))
            })
            .child(
                div()
                    .flex_none()
                    .text_size(rems(10. / 16.))
                    .text_color(cx.theme().muted_foreground)
                    .child(format!("H{}", heading.depth)),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(rems(13. / 16.))
                    .when(selected, |label| {
                        label.debug_selector(move || active_selector.clone())
                    })
                    .child(heading.text),
            )
            .on_click(cx.listener(move |app, _, _, cx| {
                if app
                    .tab_code()
                    .and_then(|code| code.active_file())
                    .is_some_and(|file| file.input.entity_id() == owner && file.preview)
                {
                    target.update(cx, |preview, cx| {
                        preview.navigate_anchor(anchor.clone(), cx)
                    });
                }
            }))
            .into_any_element()
    }

    /// Decides, once a frame, whether the Outline is showing for the document
    /// in front of the reader.
    ///
    /// The headings are parsed whether or not the panel is open: a mode the
    /// reader asks for is weighed against them, and the outline is ready the
    /// moment the panel opens.
    ///
    /// Called before anything draws, so the tiles, the panel and every other
    /// reader of the mode see the same panel. Nothing is written to the
    /// configuration: the reader's chosen mode is only ever theirs.
    pub(crate) fn sync_outline_follow(&mut self, cx: &mut Context<Self>) {
        let front = self.front_markdown_preview(cx);
        if !self.outline_follow_declined()
            && let Some(front) = front.as_ref()
        {
            self.sync_markdown_outline(front.owner, front.source.clone(), &front.reading, cx);
        }
        let follow = if self.outline_follow_declined() || !self.right_panel_open(cx) {
            false
        } else if front.is_some() {
            match self.markdown_outline_len() {
                Some(headings) => headings >= FOLLOW_MIN_HEADINGS,
                // Still parsing. Hold what the reader is looking at rather
                // than showing them their chosen tab for those frames.
                None => self.right_panel.outline.follow_showing,
            }
        } else {
            false
        };
        self.right_panel.outline.follow_showing = follow;
        if !self.right_panel_open(cx)
            || self.right_panel_shown_tab() != RightPanelTab::Outline
            || front.is_none()
        {
            self.right_panel.outline.revealed_anchor = None;
        }
    }

    /// Called after the cached reading view lays out, including frames that
    /// scroll without rendering the application. Only a section change needs
    /// to invalidate the surrounding panel.
    pub(crate) fn sync_markdown_outline_position(
        &mut self,
        owner: EntityId,
        reading: &crate::ui::markdown_preview::MarkdownPreview,
        cx: &mut Context<Self>,
    ) {
        if !self.right_panel_open(cx)
            || self.right_panel_shown_tab() != RightPanelTab::Outline
            || self.document_front() != Some(crate::ui::app::OverlayTop::Code)
            || !self
                .tab_code()
                .and_then(|code| code.active_file())
                .is_some_and(|file| file.preview && file.input.entity_id() == owner)
            || !self
                .right_panel
                .outline
                .markdown
                .as_ref()
                .is_some_and(|(id, source)| {
                    *id == owner && *source == reading.text.read(cx).source()
                })
        {
            return;
        }
        let active = reading.outline_heading(&self.right_panel.outline.headings, cx);
        if active != self.right_panel.outline.active_anchor {
            self.right_panel.outline.active_anchor = active;
            cx.notify();
        }
    }

    /// Hands the panel back to the reader's choice, for as long as this
    /// session's document column holds a document.
    pub(crate) fn decline_outline_follow(&mut self, cx: &gpui::App) {
        if self.outline_follow_claims(cx)
            && let Some(code) = self.tab_code_mut()
        {
            code.outline_follow_declined = true;
        }
        self.right_panel.outline.follow_showing = false;
    }

    /// Whether the reader of this session's documents has overruled the
    /// follow. The flag belongs to the session tab, so one session's choice
    /// neither leaks into another nor ends when this one is merely hidden.
    fn outline_follow_declined(&self) -> bool {
        self.tab_code()
            .is_some_and(|code| code.outline_follow_declined)
    }

    /// Whether the follow would take the panel for the document in front of
    /// the reader — what a mode they ask for has to outrank.
    ///
    /// Reading a document whose headings would never claim the panel is not
    /// overridden by asking for another mode, so switching to the file tree to
    /// open the next file still shows that file's outline. One whose headings
    /// have not been parsed yet counts as claiming one: the request may be
    /// what opens the panel, and the follow would take it straight back.
    fn outline_follow_claims(&self, cx: &gpui::App) -> bool {
        let Some(front) = self.front_markdown_preview(cx) else {
            return false;
        };
        let outline = &self.right_panel.outline;
        let parsed = !outline.loading
            && outline
                .markdown
                .as_ref()
                .is_some_and(|(id, source)| *id == front.owner && *source == front.source);
        if !parsed {
            return true;
        }
        self.markdown_outline_len()
            .is_some_and(|headings| headings >= FOLLOW_MIN_HEADINGS)
    }

    /// The Markdown preview in front of the reader. Only a preview counts: in
    /// source mode there is no reading view for an entry to navigate.
    fn front_markdown_preview(&self, cx: &gpui::App) -> Option<FrontMarkdown> {
        if self.document_front() != Some(crate::ui::app::OverlayTop::Code) {
            return None;
        }
        let file = self.tab_code().and_then(|code| code.active_file())?;
        // A reading view exists for Markdown alone (`editor_install_file`).
        let reading = file.reading.clone()?;
        if !file.preview {
            return None;
        }
        let source = reading.read(cx).text.read(cx).source();
        Some(FrontMarkdown {
            path: file.path.clone(),
            owner: file.input.entity_id(),
            source,
            reading,
        })
    }

    /// How many entries the Outline would draw for the document in front, or
    /// `None` while its headings are still being parsed.
    fn markdown_outline_len(&self) -> Option<usize> {
        (!self.right_panel.outline.loading).then_some(self.right_panel.outline.headings.len())
    }

    fn sync_markdown_outline(
        &mut self,
        owner: EntityId,
        source: SharedString,
        reading: &Entity<crate::ui::markdown_preview::MarkdownPreview>,
        cx: &mut Context<Self>,
    ) {
        let key = (owner, source.clone());
        if self.right_panel.outline.markdown.as_ref() == Some(&key) {
            return;
        }
        self.right_panel.outline.markdown = Some(key.clone());
        self.right_panel.outline.headings = Default::default();
        self.right_panel.outline.list = None;
        self.right_panel.outline.list_rem = None;
        self.right_panel.outline.loading = true;
        self.right_panel.outline.active_anchor = None;
        self.right_panel.outline.revealed_anchor = None;
        let task = cx.background_spawn(async move { markdown_headings(&source) });
        let reading = reading.clone();
        cx.spawn(async move |app, cx| {
            let headings = task.await;
            let _ = app.update(cx, |app, cx| {
                if app.right_panel.outline.markdown.as_ref() != Some(&key)
                    || reading.read(cx).text.read(cx).source() != key.1
                {
                    return;
                }
                // Resolve each anchor once per parsed document. Scrolling only
                // needs the cached block index and current painted bounds.
                let text = reading.read(cx).text.read(cx);
                app.right_panel.outline.headings = Arc::new(
                    headings
                        .into_iter()
                        .filter_map(|heading| {
                            text.anchor_index(&heading.anchor)
                                .map(|index| (heading, index))
                        })
                        .collect(),
                );
                app.right_panel.outline.loading = false;
                cx.notify();
            });
        })
        .detach();
    }

    #[cfg(any(windows, target_os = "macos"))]
    fn sync_html_outline(
        &mut self,
        html: &Entity<super::html_preview::HtmlPreview>,
        cx: &mut Context<Self>,
    ) {
        let key = (
            html.entity_id(),
            html.read(cx).owner,
            html.read(cx).outline_generation(),
        );
        if self.right_panel.outline.html_key != Some(key) {
            self.right_panel.outline.html_key = Some(key);
            self.right_panel.outline.html_headings.clear();
            self.right_panel.outline.html_pending = false;
        }
        if self.right_panel.outline.html_pending {
            return;
        }
        let Ok(receiver) = html.read(cx).outline_headings(cx) else {
            return;
        };
        self.right_panel.outline.html_pending = true;
        cx.spawn(async move |app, cx| {
            let headings = html_reply(receiver)
                .await
                .filter(|json| json.len() <= 2 * 1024 * 1024)
                .and_then(|json| serde_json::from_str::<Vec<Heading>>(&json).ok())
                .unwrap_or_default()
                .into_iter()
                .filter(|h| (1..=6).contains(&h.depth))
                .take(2000)
                .collect::<Vec<_>>();
            let _ = app.update(cx, |app, cx| {
                if app.right_panel.outline.html_key != Some(key) {
                    return;
                }
                if app.right_panel.outline.html_headings != headings {
                    app.right_panel.outline.html_headings = headings;
                    cx.notify();
                }
            });
            smol::Timer::after(std::time::Duration::from_millis(750)).await;
            let _ = app.update(cx, |app, cx| {
                if app.right_panel.outline.html_key != Some(key) {
                    return;
                }
                app.right_panel.outline.html_pending = false;
                if app.right_panel_visible && app.right_panel_shown_tab() == RightPanelTab::Outline
                {
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

#[cfg(any(windows, target_os = "macos"))]
async fn html_reply(receiver: smol::channel::Receiver<String>) -> Option<String> {
    use smol::future::FutureExt as _;
    async { receiver.recv().await.ok() }
        .or(async {
            smol::Timer::after(std::time::Duration::from_secs(3)).await;
            None
        })
        .await
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn markdown_outline_handles_nested_unicode_duplicates_and_code_fences() {
        let source = "# **标题** `code`\n\n## 标题 code\n\n> ### Nested\n\n```md\n# Not a heading\n```\n\nSetext\n------\n";
        let entries = markdown_headings(source);
        assert_eq!(
            entries
                .iter()
                .map(|h| (h.depth, h.text.as_str(), h.anchor.as_str()))
                .collect::<Vec<_>>(),
            [
                (1, "标题 code", "标题-code"),
                (2, "标题 code", "标题-code-1"),
                (3, "Nested", "nested"),
                (2, "Setext", "setext")
            ]
        );
    }

    #[gpui::test]
    fn command_outline_click_scrolls_without_switching_sessions(cx: &mut gpui::TestAppContext) {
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
            app.right_panel_visible = true;
            app.right_panel_tab = crate::core::config::RightPanelTab::Outline;
            cx.notify();
            (view, stream)
        });
        DaemonMsg::Agent(Some(crate::core::cli_agent::CLIAgent::Claude))
            .encode(&mut stream)
            .unwrap();
        let prompt = format!(
            "\x1b]777;notify;{};{{\"v\":1,\"agent\":\"claude\",\"event\":\"prompt-submit\",\"prompt\":\"Earlier Agent turn\"}}\x07",
            crate::core::cli_agent::AGENT_EVENT_SENTINEL
        );
        DaemonMsg::Output(prompt.into_bytes())
            .encode(&mut stream)
            .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            vcx.run_until_parked();
            if view.read_with(&vcx, |view, _| {
                view.agent().is_some() && !view.agent_turns().is_empty()
            }) {
                break;
            }
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        DaemonMsg::Agent(None).encode(&mut stream).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while view.read_with(&vcx, |view, _| view.agent().is_some()) {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        app.update_in(&mut vcx, |_, _, cx| cx.notify());
        vcx.run_until_parked();
        let mut output = b"\x1b]133;A\x07$ example\r\n\x1b]133;C;example\x07".to_vec();
        output.extend_from_slice("line\r\n".repeat(100).as_bytes());
        output.extend_from_slice(b"\x1b]133;D;0\x07");
        DaemonMsg::Output(output).encode(&mut stream).unwrap();
        let before = app.read_with(&vcx, |app, _| (app.tabs.len(), app.active));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let target = loop {
            vcx.run_until_parked();
            app.update_in(&mut vcx, |_, _, cx| cx.notify());
            if let Some(bounds) = vcx.debug_bounds("outline-command-0") {
                break bounds;
            }
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(10));
        };
        vcx.simulate_click(target.center(), gpui::Modifiers::none());
        vcx.run_until_parked();
        app.read_with(&vcx, |app, _| {
            assert_eq!((app.tabs.len(), app.active), before)
        });
        view.read_with(&vcx, |view, _| {
            let offset = view.terminal.term.lock().grid().display_offset();
            assert!(
                offset > 0,
                "command should remain navigable: {:?}",
                view.terminal.command_entries()
            );
            assert!(view.agent().is_none());
            assert_eq!(
                view.agent_turns().len(),
                1,
                "Info keeps historical Agent turns"
            );
        });
    }
}
