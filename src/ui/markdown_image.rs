//! Interactive lightbox viewer and zoom controls for Markdown images.

use crate::ui::i18n::{L10nKey, t};
use gpui::{
    App, AvailableSpace, Bounds, BoxShadow, Context, ElementId, ImageFormat, ImageSource,
    MouseButton, ObjectFit, Pixels, Point, Render, ScrollDelta, ScrollHandle, ScrollWheelEvent,
    SharedString, StyledImage as _, Window, canvas, div, hsla, img, point, prelude::*, px,
};
use gpui_component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, WindowExt as _,
    button::{Button, ButtonCustomVariant, ButtonVariants as _},
    scroll::{Scrollbar, ScrollbarShow},
};
use std::sync::Arc;
use std::time::Duration;

const MIN_ZOOM: f32 = 0.25;
const MAX_ZOOM: f32 = 8.;
const ZOOM_STEP: f32 = 1.25;
const DOUBLE_CLICK_ZOOM: f32 = 2.;

/// Minimum natural pixel dimensions for showing a corner zoom button above an
/// inline or block image, so compact status badges and small icons stay clean.
pub(crate) const INLINE_ACTION_MIN_WIDTH: u32 = 64;
pub(crate) const INLINE_ACTION_MIN_HEIGHT: u32 = 48;

pub(crate) fn show_inline_action(natural_size: Option<(u32, u32)>) -> bool {
    natural_size.is_none_or(|(width, height)| {
        width >= INLINE_ACTION_MIN_WIDTH && height >= INLINE_ACTION_MIN_HEIGHT
    })
}

pub(crate) fn image_dimensions(bytes: &[u8], format: ImageFormat) -> Option<(u32, u32)> {
    if matches!(format, ImageFormat::Svg) {
        return svg_dimensions(bytes).map(|(w, h)| (w.round() as u32, h.round() as u32));
    }
    image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?
        .into_dimensions()
        .ok()
        .filter(|(w, h)| *w > 0 && *h > 0)
}

fn svg_dimensions(bytes: &[u8]) -> Option<(f32, f32)> {
    let source = std::str::from_utf8(bytes).ok()?;
    let doc = resvg::usvg::roxmltree::Document::parse(source).ok()?;
    let root = doc.root_element();
    if let Some(view_box) = root.attribute("viewBox") {
        let mut values = view_box
            .split(|c: char| c.is_whitespace() || c == ',')
            .filter(|s| !s.is_empty())
            .skip(2);
        if let (Some(width), Some(height)) = (
            values.next().and_then(|v| v.parse::<f32>().ok()),
            values.next().and_then(|v| v.parse::<f32>().ok()),
        ) && width > 0.
            && height > 0.
            && width.is_finite()
            && height.is_finite()
        {
            return Some((width, height));
        }
    }
    let parse_len = |name| {
        let raw = root.attribute(name)?.trim();
        let value = raw.strip_suffix("px").unwrap_or(raw).parse::<f32>().ok()?;
        (value > 0. && value.is_finite()).then_some(value)
    };
    Some((parse_len("width")?, parse_len("height")?))
}

// One retained RGBA raster per viewer: at most 32 MiB and 4096px on either axis.
fn raster_scale(bytes: &[u8], requested: f32) -> f32 {
    let Some((width, height)) = svg_dimensions(bytes) else {
        return requested;
    };
    let smooth = gpui::SMOOTH_SVG_SCALE_FACTOR;
    requested
        .min(4096. / width.max(height) / smooth)
        .min((8_388_608. / (width * height)).sqrt() / smooth)
}

pub(crate) fn inline_zoom_button(id: impl Into<ElementId>, cx: &App) -> Button {
    let theme = super::markdown_preview::current(cx).theme;
    let palette = theme.palette(cx.theme().mode.is_dark());
    Button::new(id)
        .icon(IconName::Maximize)
        .ghost()
        .xsmall()
        .border_1()
        .bg(super::markdown_preview::color(palette.paper).opacity(0.92))
        .border_color(super::markdown_preview::color(palette.border))
        .text_color(super::markdown_preview::color(palette.foreground))
        .tooltip(t(L10nKey::MarkdownZoomImage))
}

pub(crate) fn open_image(
    image: ImageSource,
    _title: SharedString,
    natural_size: Option<(u32, u32)>,
    window: &mut Window,
    cx: &mut App,
) -> gpui::Entity<ImageViewer> {
    let viewer = cx.new(|cx| ImageViewer::new(image, natural_size, cx));
    let dialog_viewer = viewer.clone();
    window.open_dialog(cx, move |dialog, window, _| {
        let viewer = dialog_viewer.clone();
        let viewport = window.viewport_size();
        dialog
            .width(viewport.width)
            .h(viewport.height)
            .margin_top(px(0.))
            .p_0()
            .bg(gpui::transparent_black())
            .border_0()
            .rounded_none()
            .close_button(false)
            .overlay(false)
            .keyboard(true)
            .content(move |content, _, _| content.p_0().gap_0().size_full().child(viewer.clone()))
    });
    let focus = viewer.update(cx, |viewer, cx| {
        viewer
            .focus
            .get_or_insert_with(|| cx.focus_handle())
            .clone()
    });
    window.focus(&focus, cx);
    viewer
}

pub(crate) struct ImageViewer {
    image: ImageSource,
    display_image: ImageSource,
    owned_svg_raster: bool,
    rasterized_svg_scale: f32,
    requested_svg_scale: f32,
    svg_generation: u64,
    svg_task: Option<gpui::Task<()>>,
    zoom: f32,
    pan: Point<Pixels>,
    scroll: ScrollHandle,
    width: Pixels,
    height: Pixels,
    natural_width: Pixels,
    natural_height: Pixels,
    base_width: Pixels,
    base_height: Pixels,
    drag: Option<Point<Pixels>>,
    drag_start: Point<Pixels>,
    dragged: bool,
    down_on_image: bool,
    down_on_backdrop: bool,
    focus: Option<gpui::FocusHandle>,
    viewport: Bounds<Pixels>,
}

impl ImageViewer {
    pub(super) fn new(
        image: ImageSource,
        natural_size: Option<(u32, u32)>,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.on_release(|this, cx| {
            if this.owned_svg_raster {
                this.display_image.remove_asset(cx);
            }
        })
        .detach();
        Self::new_detached(image, natural_size)
    }

    fn new_detached(image: ImageSource, natural_size: Option<(u32, u32)>) -> Self {
        let (natural_width, natural_height) = natural_size
            .filter(|(w, h)| *w > 0 && *h > 0)
            .map(|(w, h)| (px(w as f32), px(h as f32)))
            .unwrap_or((px(0.), px(0.)));
        Self {
            display_image: image.clone(),
            image,
            owned_svg_raster: false,
            rasterized_svg_scale: 1.,
            requested_svg_scale: 1.,
            svg_generation: 0,
            svg_task: None,
            zoom: 1.,
            pan: point(px(0.), px(0.)),
            scroll: ScrollHandle::new(),
            width: px(0.),
            height: px(0.),
            natural_width,
            natural_height,
            base_width: px(0.),
            base_height: px(0.),
            drag: None,
            drag_start: Default::default(),
            dragged: false,
            down_on_image: false,
            down_on_backdrop: false,
            focus: None,
            viewport: Default::default(),
        }
    }

    fn schedule_svg_raster(&mut self, display_scale: f32, window: &Window, cx: &mut Context<Self>) {
        let ImageSource::Image(svg) = &self.image else {
            return;
        };
        if svg.format != ImageFormat::Svg {
            return;
        }
        let scale_limit = raster_scale(&svg.bytes, f32::MAX);
        if !(scale_limit > 1.) {
            return;
        }
        let raw_scale = (window.scale_factor() * display_scale).min(scale_limit);
        if !raw_scale.is_finite() {
            return;
        }
        // Quantize to 0.5x steps and only rasterize off the UI thread when the
        // requested scale meaningfully exceeds the current raster resolution.
        let target_scale = ((raw_scale * 2.).ceil() / 2.).clamp(1., scale_limit);
        if target_scale <= self.rasterized_svg_scale * 1.15
            || (target_scale - self.requested_svg_scale).abs() < 0.01
        {
            return;
        }
        self.requested_svg_scale = target_scale;
        self.svg_generation = self.svg_generation.wrapping_add(1);
        let generation = self.svg_generation;
        let bytes: Arc<[u8]> = svg.bytes.clone().into();
        let renderer = cx.svg_renderer();
        self.svg_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(40))
                .await;
            let rendered = cx
                .background_executor()
                .spawn(async move { renderer.render_single_frame(&bytes, target_scale) })
                .await;
            if let Ok(image) = rendered {
                let _ = this.update(cx, |this, cx| {
                    if this.svg_generation != generation {
                        return;
                    }
                    if this.owned_svg_raster {
                        this.display_image.remove_asset(cx);
                    }
                    this.display_image = ImageSource::Render(image);
                    this.owned_svg_raster = true;
                    this.rasterized_svg_scale = target_scale;
                    cx.notify();
                });
            }
        }));
    }

    fn offset(&self) -> Point<Pixels> {
        self.scroll.offset() + self.pan
    }

    fn center_offset(&self, zoom: f32) -> Point<Pixels> {
        point(
            (self.width - self.base_width * zoom).max(px(0.)) / 2.,
            (self.height - self.base_height * zoom).max(px(0.)) / 2.,
        )
    }

    fn image_bounds(&self) -> Bounds<Pixels> {
        let origin = self.viewport.origin + self.offset() + self.center_offset(self.zoom);
        Bounds::new(
            origin,
            gpui::size(self.base_width * self.zoom, self.base_height * self.zoom),
        )
    }

    fn scroll_limit(&self) -> Point<Pixels> {
        point(
            (self.base_width * self.zoom - self.width).max(px(0.)),
            (self.base_height * self.zoom - self.height).max(px(0.)),
        )
    }

    fn set_scroll_offset(&mut self, offset: Point<Pixels>) {
        let max = self.scroll_limit();
        self.pan = point(
            if max.x == px(0.) {
                offset.x.clamp(-self.width / 2., self.width / 2.)
            } else {
                px(0.)
            },
            if max.y == px(0.) {
                offset.y.clamp(-self.height / 2., self.height / 2.)
            } else {
                px(0.)
            },
        );
        self.scroll.set_offset(point(
            offset.x.clamp(-max.x, px(0.)),
            offset.y.clamp(-max.y, px(0.)),
        ));
    }

    fn pan_by(&mut self, delta: Point<Pixels>) -> bool {
        let old = self.offset();
        self.set_scroll_offset(old + delta);
        self.offset() != old
    }

    fn zoom_by(&mut self, factor: f32) {
        self.zoom_at(factor, self.viewport.center());
    }

    fn zoom_at(&mut self, factor: f32, position: Point<Pixels>) {
        let previous = self.zoom;
        let anchor = position - self.viewport.origin;
        let image_point = (anchor - self.offset() - self.center_offset(previous)) / previous;
        self.zoom = (self.zoom * factor).clamp(MIN_ZOOM, MAX_ZOOM);
        let center = self.center_offset(self.zoom);
        self.pan = point(px(0.), px(0.));
        self.set_scroll_offset(anchor - image_point * self.zoom - center);
    }

    fn toggle_double_click_zoom(&mut self, position: Point<Pixels>) {
        if (self.zoom - 1.).abs() < 0.05 {
            self.zoom_at(DOUBLE_CLICK_ZOOM / self.zoom, position);
        } else {
            self.reset();
        }
    }

    fn reset(&mut self) {
        self.zoom = 1.;
        self.pan = point(px(0.), px(0.));
        self.scroll.set_offset(point(px(0.), px(0.)));
    }

    fn on_key_down(&mut self, event: &gpui::KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.modifiers.control
            || event.keystroke.modifiers.platform
            || event.keystroke.modifiers.alt
        {
            return;
        }
        match event.keystroke.key.as_str() {
            "+" | "=" => self.zoom_by(ZOOM_STEP),
            "-" => self.zoom_by(1. / ZOOM_STEP),
            "0" => self.reset(),
            "home" => self
                .scroll
                .set_offset(point(self.scroll.offset().x, px(0.))),
            "up" => {
                self.pan_by(point(px(0.), px(64.)));
            }
            "down" => {
                self.pan_by(point(px(0.), px(-64.)));
            }
            "left" => {
                self.pan_by(point(px(64.), px(0.)));
            }
            "right" => {
                self.pan_by(point(px(-64.), px(0.)));
            }
            "pageup" => {
                self.pan_by(point(px(0.), self.height * 0.9));
            }
            "pagedown" | "space" => {
                self.pan_by(point(px(0.), -self.height * 0.9));
            }
            "end" => {
                self.pan_by(point(px(0.), px(-1_000_000.)));
            }
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn on_wheel(&mut self, event: &ScrollWheelEvent, cx: &mut Context<Self>) {
        let delta = match event.delta {
            ScrollDelta::Pixels(delta) => delta,
            ScrollDelta::Lines(delta) => point(px(delta.x * 20.), px(delta.y * 20.)),
        };
        if delta.y != px(0.)
            && (!event.modifiers.shift || event.modifiers.control || event.modifiers.platform)
        {
            self.zoom_at(1.1_f32.powf(f32::from(delta.y) / 40.), event.position);
        } else {
            let delta = if event.modifiers.shift && delta.x == px(0.) {
                point(delta.y, px(0.))
            } else {
                delta
            };
            self.pan_by(delta);
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn pill_icon_button(
        id: &'static str,
        icon: impl Into<Icon>,
        tooltip: &'static str,
        size: Pixels,
        variant: ButtonCustomVariant,
    ) -> Button {
        Button::new(id)
            .debug_selector(move || id.into())
            .icon(icon)
            .custom(variant)
            .rounded_full()
            .with_size(size)
            .tooltip(tooltip)
    }
}

impl Render for ImageViewer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focus = self.focus.get_or_insert_with(|| cx.focus_handle()).clone();
        let scale = window.rem_size() / px(16.);
        if self.natural_width <= px(0.) || self.natural_height <= px(0.) {
            let mut probe = img(self.image.clone()).into_any_element();
            let probed = probe.layout_as_root(AvailableSpace::min_size(), window, cx);
            if probed.width > px(0.) && probed.height > px(0.) {
                self.natural_width = probed.width;
                self.natural_height = probed.height;
            }
        }
        let viewport_size = window.viewport_size();
        let width = if self.width > px(0.) {
            self.width
        } else {
            viewport_size.width
        };
        let height = if self.height > px(0.) {
            self.height
        } else {
            viewport_size.height
        };
        self.width = width;
        self.height = height;

        // Keep clean breathing room around the image and clear the bottom pill.
        let margin_x = (width * 0.06).clamp(px(24. * scale), px(72. * scale));
        let margin_y = (height * 0.08).clamp(px(36. * scale), px(80. * scale));
        let available_width = (width - margin_x * 2.).max(px(64.));
        let available_height = (height - margin_y * 2.).max(px(64.));
        let (nat_w, nat_h) = if self.natural_width > px(0.) && self.natural_height > px(0.) {
            (self.natural_width, self.natural_height)
        } else {
            (
                available_width,
                (available_width / 1.5).min(available_height),
            )
        };
        let fit_scale = (available_width / nat_w)
            .min(available_height / nat_h)
            .min(1.);
        self.base_width = (nat_w * fit_scale).max(px(1.));
        self.base_height = (nat_h * fit_scale).max(px(1.));

        let scaled_width = self.base_width * self.zoom;
        let scaled_height = self.base_height * self.zoom;
        let display_scale = if self.natural_width > px(0.) {
            scaled_width / self.natural_width
        } else {
            self.zoom
        };
        self.schedule_svg_raster(display_scale, window, cx);

        let pill_scale = scale
            .min(width / px(260.))
            .min(height / px(180.))
            .clamp(0.7, 1.35);
        let btn_size = px(28. * pill_scale);
        let pill_bg = hsla(0., 0., 0.11, 0.86);
        let pill_border = hsla(0., 0., 1., 0.15);
        let pill_fg = hsla(0., 0., 0.96, 0.92);
        let pill_shadow = vec![BoxShadow {
            color: hsla(0., 0., 0., 0.36),
            offset: point(px(0.), px(8.)),
            blur_radius: px(24.),
            spread_radius: px(0.),
            inset: false,
        }];

        let pill_variant = ButtonCustomVariant::new(cx)
            .color(gpui::transparent_black())
            .foreground(pill_fg)
            .hover(hsla(0., 0., 1., 0.14))
            .active(hsla(0., 0., 1., 0.22));
        let close_variant = ButtonCustomVariant::new(cx)
            .color(pill_bg)
            .foreground(pill_fg)
            .hover(hsla(0., 0., 0.22, 0.92))
            .active(hsla(0., 0., 0.28, 0.96));

        let zoom_percent = format!("{}%", (self.zoom * 100.).round() as u32);
        let zoom_out = Self::pill_icon_button(
            "image-zoom-out",
            IconName::Minus,
            t(L10nKey::MarkdownImageZoomOut),
            btn_size,
            pill_variant,
        )
        .disabled(self.zoom <= MIN_ZOOM + 0.001)
        .on_click(cx.listener(|this, _, _, cx| {
            cx.stop_propagation();
            this.zoom_by(1. / ZOOM_STEP);
            cx.notify();
        }));
        let zoom_reset = Button::new("image-zoom-reset")
            .debug_selector(|| "image-zoom-reset".into())
            .custom(pill_variant)
            .rounded_full()
            .h(btn_size)
            .min_w(px(48. * pill_scale))
            .px(px(8. * pill_scale))
            .text_size(px(12. * pill_scale))
            .tooltip(t(L10nKey::MarkdownImageResetZoom))
            .label(zoom_percent)
            .on_click(cx.listener(|this, _, _, cx| {
                cx.stop_propagation();
                this.reset();
                cx.notify();
            }));
        let zoom_in = Self::pill_icon_button(
            "image-zoom-in",
            IconName::Plus,
            t(L10nKey::MarkdownImageZoomIn),
            btn_size,
            pill_variant,
        )
        .disabled(self.zoom >= MAX_ZOOM - 0.001)
        .on_click(cx.listener(|this, _, _, cx| {
            cx.stop_propagation();
            this.zoom_by(ZOOM_STEP);
            cx.notify();
        }));
        let reset_icon = Self::pill_icon_button(
            "image-zoom-fit",
            Icon::default().path("icons/diagram-reset.svg"),
            t(L10nKey::MarkdownImageResetZoom),
            btn_size,
            pill_variant,
        )
        .on_click(cx.listener(|this, _, _, cx| {
            cx.stop_propagation();
            this.reset();
            cx.notify();
        }));

        let bottom_pill = div()
            .id("image-viewer-toolbar")
            .debug_selector(|| "image-viewer-toolbar".into())
            .flex()
            .items_center()
            .gap(px(2. * pill_scale))
            .h(px(38. * pill_scale))
            .px(px(6. * pill_scale))
            .rounded_full()
            .bg(pill_bg)
            .border_1()
            .border_color(pill_border)
            .shadow(pill_shadow.clone())
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(zoom_out)
            .child(zoom_reset)
            .child(zoom_in)
            .child(
                div()
                    .w(px(1.))
                    .h(px(14. * pill_scale))
                    .mx(px(3. * pill_scale))
                    .bg(hsla(0., 0., 1., 0.16)),
            )
            .child(reset_icon);

        let close_button = div()
            .absolute()
            .top(px(16. * pill_scale))
            .right(px(16. * pill_scale))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                Button::new("image-viewer-close")
                    .debug_selector(|| "image-viewer-close".into())
                    .icon(IconName::Close)
                    .custom(close_variant)
                    .rounded_full()
                    .with_size(px(34. * pill_scale))
                    .border_1()
                    .border_color(pill_border)
                    .shadow(pill_shadow)
                    .on_click(|_, window, cx| {
                        cx.stop_propagation();
                        window.close_dialog(cx);
                    }),
            );

        let center = self.center_offset(self.zoom);
        let image_shadow = vec![BoxShadow {
            color: hsla(0., 0., 0., 0.45),
            offset: point(px(0.), px(12.)),
            blur_radius: px(36.),
            spread_radius: px(0.),
            inset: false,
        }];
        let content = div()
            .id("image-viewer-content")
            .debug_selector(|| "image-viewer-content".into())
            .absolute()
            .left(self.pan.x + center.x)
            .top(self.pan.y + center.y)
            .w(scaled_width)
            .h(scaled_height)
            .rounded(px(6.))
            .shadow(image_shadow)
            .child(
                img(self.display_image.clone())
                    .id("image-viewer-image")
                    .debug_selector(|| "image-viewer-image".into())
                    .absolute()
                    .top_0()
                    .left_0()
                    .min_w_0()
                    .min_h_0()
                    .w(scaled_width)
                    .h(scaled_height)
                    .rounded(px(6.))
                    .object_fit(ObjectFit::Contain),
            );
        let scroll_content = div()
            .id("image-viewer-scroll")
            .size_full()
            .overflow_scroll()
            .track_scroll(&self.scroll)
            .child(
                div()
                    .relative()
                    .flex_none()
                    .w(scaled_width.max(width))
                    .h(scaled_height.max(height))
                    .child(content),
            );

        let owner = cx.weak_entity();
        let wheel_owner = owner.clone();
        let scrim = hsla(0., 0., 0.04, 0.80);

        div()
            .id("image-viewer-dialog")
            .debug_selector(|| "image-viewer-dialog".into())
            .relative()
            .size_full()
            .bg(scrim)
            .child(
                div()
                    .id("image-viewer-viewport")
                    .debug_selector(|| "image-viewer-viewport".into())
                    .relative()
                    .track_focus(&focus)
                    .key_context("ImageViewer")
                    .cursor(if self.drag.is_some() {
                        gpui::CursorStyle::ClosedHand
                    } else if self.zoom > 1.01 {
                        gpui::CursorStyle::OpenHand
                    } else {
                        gpui::CursorStyle::Arrow
                    })
                    .size_full()
                    .overflow_hidden()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, event: &gpui::MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            window.focus(this.focus.as_ref().unwrap(), cx);
                            this.down_on_image = this.image_bounds().contains(&event.position);
                            this.down_on_backdrop = !this.down_on_image;
                            this.drag_start = event.position;
                            this.dragged = false;
                            if event.click_count == 2 && this.down_on_image {
                                this.drag = None;
                                this.toggle_double_click_zoom(event.position);
                                cx.notify();
                                return;
                            }
                            if this.down_on_image {
                                this.drag = Some(event.position);
                            }
                            cx.notify();
                        }),
                    )
                    .on_mouse_move(cx.listener(|this, event: &gpui::MouseMoveEvent, _, cx| {
                        if event.pressed_button != Some(MouseButton::Left) {
                            this.drag = None;
                            return;
                        }
                        if let Some(previous) = this.drag {
                            let distance = event.position - this.drag_start;
                            this.dragged |= distance.x.abs() > px(3.) || distance.y.abs() > px(3.);
                            this.drag = Some(event.position);
                            let moved = this.pan_by(event.position - previous);
                            cx.stop_propagation();
                            if moved {
                                cx.notify();
                            }
                        }
                    }))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, event: &gpui::MouseUpEvent, window, cx| {
                            let close =
                                !this.dragged && this.down_on_backdrop && event.click_count == 1;
                            this.drag = None;
                            this.down_on_image = false;
                            this.down_on_backdrop = false;
                            if close {
                                cx.stop_propagation();
                                window.close_dialog(cx);
                                return;
                            }
                            cx.notify();
                        }),
                    )
                    .on_key_down(cx.listener(Self::on_key_down))
                    .child(scroll_content)
                    .child(
                        div().absolute().top_0().left_0().size_full().child(
                            Scrollbar::new(&self.scroll)
                                .id("image-viewer-scrollbar")
                                .scrollbar_show(ScrollbarShow::Scrolling),
                        ),
                    )
                    .child(
                        canvas(
                            move |bounds, _, cx| {
                                let _ = owner.update(cx, |this, cx| {
                                    this.viewport = bounds;
                                    if this.width != bounds.size.width
                                        || this.height != bounds.size.height
                                    {
                                        this.width = bounds.size.width;
                                        this.height = bounds.size.height;
                                        cx.notify();
                                    }
                                });
                            },
                            move |bounds, _, window, _| {
                                let owner = wheel_owner.clone();
                                window.on_mouse_event(
                                    move |event: &ScrollWheelEvent, phase, _, cx| {
                                        if phase == gpui::DispatchPhase::Capture
                                            && bounds.contains(&event.position)
                                        {
                                            let _ = owner
                                                .update(cx, |this, cx| this.on_wheel(event, cx));
                                        }
                                    },
                                );
                            },
                        )
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full(),
                    ),
            )
            .child(close_button)
            .child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom(px(20. * pill_scale))
                    .flex()
                    .justify_center()
                    .child(bottom_pill),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_png(width: u32, height: u32) -> Vec<u8> {
        let image = image::RgbaImage::from_fn(width, height, |x, y| {
            image::Rgba([(x % 255) as u8, (y % 255) as u8, 180, 255])
        });
        let mut bytes = Vec::new();
        image
            .write_to(
                &mut std::io::Cursor::new(&mut bytes),
                image::ImageFormat::Png,
            )
            .unwrap();
        bytes
    }

    #[test]
    fn image_dimensions_reads_png_and_svg_sizes() {
        let png = sample_png(320, 180);
        assert_eq!(image_dimensions(&png, ImageFormat::Png), Some((320, 180)));
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 640 360"><rect width="640" height="360"/></svg>"#;
        assert_eq!(image_dimensions(svg, ImageFormat::Svg), Some((640, 360)));
        assert!(!show_inline_action(Some((120, 20))));
        assert!(show_inline_action(Some((320, 180))));
    }

    #[test]
    fn zoom_preserves_pointer_anchor_and_double_click_toggles() {
        let mut viewer = ImageViewer::new_detached("photo.png".into(), Some((400, 300)));
        viewer.viewport =
            gpui::Bounds::new(point(px(50.), px(80.)), gpui::size(px(800.), px(600.)));
        viewer.width = px(800.);
        viewer.height = px(600.);
        viewer.base_width = px(400.);
        viewer.base_height = px(300.);

        let pointer = point(px(350.), px(280.));
        let before =
            (pointer - viewer.viewport.origin - viewer.offset() - viewer.center_offset(1.))
                / viewer.zoom;
        viewer.zoom_at(2.0, pointer);
        let after = (pointer
            - viewer.viewport.origin
            - viewer.offset()
            - viewer.center_offset(viewer.zoom))
            / viewer.zoom;
        assert!((before.x - after.x).abs() < px(0.01));
        assert!((before.y - after.y).abs() < px(0.01));

        viewer.reset();
        assert_eq!(viewer.zoom, 1.);
        viewer.toggle_double_click_zoom(pointer);
        assert!((viewer.zoom - DOUBLE_CLICK_ZOOM).abs() < 0.001);
        viewer.toggle_double_click_zoom(pointer);
        assert_eq!(viewer.zoom, 1.);
    }

    #[gpui::test]
    fn image_viewer_buttons_wheel_double_click_and_keyboard_zoom(cx: &mut gpui::TestAppContext) {
        let (_, mut vcx) = crate::ui::app::test_window::harness(cx);
        vcx.simulate_resize(gpui::size(px(1000.), px(800.)));
        let png = sample_png(600, 400);
        vcx.update(|window, cx| {
            super::super::markdown_preview::init(Default::default(), cx);
            open_image(
                ImageSource::Image(Arc::new(gpui::Image::from_bytes(ImageFormat::Png, png))),
                "Sample screenshot".into(),
                Some((600, 400)),
                window,
                cx,
            );
        });
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });

        let initial = vcx.debug_bounds("image-viewer-image").unwrap();
        let toolbar = vcx.debug_bounds("image-viewer-toolbar").unwrap();
        let viewport = vcx.debug_bounds("image-viewer-viewport").unwrap();
        assert!(
            toolbar.center().y > viewport.center().y,
            "floating zoom pill must sit at the bottom of the lightbox"
        );
        let zoom_in = vcx.debug_bounds("image-zoom-in").unwrap();

        // Click Zoom In (+) button.
        vcx.simulate_click(zoom_in.center(), gpui::Modifiers::none());
        vcx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        let enlarged = vcx.debug_bounds("image-viewer-image").unwrap();
        assert!(
            (enlarged.size.width - initial.size.width * ZOOM_STEP).abs() <= px(1.5),
            "zoom-in button must scale the image by 1.25x"
        );

        // Click Zoom Out (-) button twice to shrink below initial size.
        let zoom_out = vcx.debug_bounds("image-zoom-out").unwrap();
        vcx.simulate_click(zoom_out.center(), gpui::Modifiers::none());
        vcx.simulate_click(zoom_out.center(), gpui::Modifiers::none());
        vcx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        let shrunk = vcx.debug_bounds("image-viewer-image").unwrap();
        assert!(
            shrunk.size.width < initial.size.width,
            "zoom-out button must shrink the image"
        );

        // Click Reset button to restore 100%.
        let zoom_reset = vcx.debug_bounds("image-zoom-reset").unwrap();
        vcx.simulate_click(zoom_reset.center(), gpui::Modifiers::none());
        vcx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(
            (vcx.debug_bounds("image-viewer-image").unwrap().size.width - initial.size.width).abs()
                <= px(1.5)
        );

        // Double-click inside the image zooms to 200%, and double-click again resets to 100%.
        let image_bounds = vcx.debug_bounds("image-viewer-image").unwrap();
        vcx.simulate_event(gpui::MouseDownEvent {
            position: image_bounds.center(),
            button: MouseButton::Left,
            modifiers: gpui::Modifiers::none(),
            click_count: 2,
            first_mouse: false,
        });
        vcx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        let doubled = vcx.debug_bounds("image-viewer-image").unwrap();
        assert!(
            (doubled.size.width - initial.size.width * DOUBLE_CLICK_ZOOM).abs() <= px(1.5),
            "double-click on the image must toggle to 2x zoom"
        );

        vcx.simulate_event(gpui::MouseDownEvent {
            position: image_bounds.center(),
            button: MouseButton::Left,
            modifiers: gpui::Modifiers::none(),
            click_count: 2,
            first_mouse: false,
        });
        vcx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(
            (vcx.debug_bounds("image-viewer-image").unwrap().size.width - initial.size.width).abs()
                <= px(1.5),
            "second double-click must reset to 100%"
        );

        // Wheel zoom and keyboard '+' / '-' / '0'.
        let viewport = vcx.debug_bounds("image-viewer-viewport").unwrap();
        vcx.simulate_event(ScrollWheelEvent {
            position: viewport.center(),
            delta: ScrollDelta::Lines(point(0., 2.)),
            modifiers: gpui::Modifiers::none(),
            touch_phase: gpui::TouchPhase::Moved,
        });
        vcx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(
            vcx.debug_bounds("image-viewer-image").unwrap().size.width > initial.size.width,
            "wheel up must enlarge the image"
        );

        vcx.simulate_keystrokes("0");
        vcx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(
            (vcx.debug_bounds("image-viewer-image").unwrap().size.width - initial.size.width).abs()
                <= px(1.5),
            "'0' key must reset zoom"
        );

        // Clicking the backdrop outside the image closes the lightbox.
        let backdrop_point = point(viewport.left() + px(8.), viewport.top() + px(8.));
        vcx.simulate_click(backdrop_point, gpui::Modifiers::none());
        vcx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(
            vcx.debug_bounds("image-viewer-dialog").is_none(),
            "clicking the backdrop must close the lightbox"
        );
    }

    #[gpui::test]
    fn svg_zoom_rerasterizes_off_the_ui_thread_without_blocking_open(
        cx: &mut gpui::TestAppContext,
    ) {
        let (_, mut vcx) = crate::ui::app::test_window::harness(cx);
        vcx.simulate_resize(gpui::size(px(1000.), px(800.)));
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="200" height="100" viewBox="0 0 200 100"><rect width="200" height="100" fill="blue"/></svg>"#;
        let viewer = vcx.update(|window, cx| {
            super::super::markdown_preview::init(Default::default(), cx);
            open_image(
                ImageSource::Image(Arc::new(gpui::Image::from_bytes(
                    ImageFormat::Svg,
                    svg.to_vec(),
                ))),
                "Vector diagram".into(),
                Some((200, 100)),
                window,
                cx,
            )
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        // Opening at 1x reuses GPUI's cached image rather than rasterizing synchronously.
        viewer.read_with(&vcx, |viewer, _| {
            assert!(!viewer.owned_svg_raster);
            assert_eq!(viewer.rasterized_svg_scale, 1.);
        });

        // Zooming in schedules background rasterization without blocking the UI draw.
        let zoom_in = vcx.debug_bounds("image-zoom-in").unwrap();
        vcx.simulate_click(zoom_in.center(), gpui::Modifiers::none());
        vcx.simulate_click(zoom_in.center(), gpui::Modifiers::none());
        vcx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        viewer.read_with(&vcx, |viewer, _| {
            assert!(viewer.requested_svg_scale > 1.);
            assert!(viewer.svg_task.is_some());
        });

        // Once the debounce and background raster finish, the sharp raster replaces display_image.
        vcx.executor().advance_clock(Duration::from_millis(60));
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        viewer.read_with(&vcx, |viewer, _| {
            assert!(viewer.owned_svg_raster);
            assert!(viewer.rasterized_svg_scale > 1.);
        });
    }

    #[gpui::test]
    fn large_svg_open_does_not_panic_and_pill_slip_does_not_close(cx: &mut gpui::TestAppContext) {
        let (_, mut vcx) = crate::ui::app::test_window::harness(cx);
        vcx.simulate_resize(gpui::size(px(1000.), px(800.)));
        let large_svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="3000" height="2000" viewBox="0 0 3000 2000"><rect width="3000" height="2000" fill="teal"/></svg>"#;
        let viewer = vcx.update(|window, cx| {
            super::super::markdown_preview::init(Default::default(), cx);
            open_image(
                ImageSource::Image(Arc::new(gpui::Image::from_bytes(
                    ImageFormat::Svg,
                    large_svg.to_vec(),
                ))),
                "Large SVG".into(),
                Some((3000, 2000)),
                window,
                cx,
            )
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        viewer.read_with(&vcx, |viewer, _| {
            assert!(!viewer.owned_svg_raster);
            assert!(viewer.svg_task.is_none());
        });

        // Pressing on the bottom pill and releasing on the backdrop must not close the viewer.
        let toolbar = vcx.debug_bounds("image-viewer-toolbar").unwrap();
        let viewport = vcx.debug_bounds("image-viewer-viewport").unwrap();
        let backdrop_point = point(viewport.left() + px(8.), viewport.top() + px(8.));
        vcx.simulate_event(gpui::MouseDownEvent {
            position: toolbar.center(),
            button: MouseButton::Left,
            modifiers: gpui::Modifiers::none(),
            click_count: 1,
            first_mouse: false,
        });
        vcx.simulate_event(gpui::MouseUpEvent {
            position: backdrop_point,
            button: MouseButton::Left,
            modifiers: gpui::Modifiers::none(),
            click_count: 1,
        });
        vcx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(
            vcx.debug_bounds("image-viewer-dialog").is_some(),
            "releasing on the backdrop after pressing on the toolbar must keep the lightbox open"
        );
    }
}
