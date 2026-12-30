//! Project marks in the session sidebar. Remote groups supply only their label.
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use gpui::{
    AnyElement, Context, FontWeight, ImageSource, RenderImage, Window, div, img, prelude::*, px,
    rgb,
};
use gpui_component::{ActiveTheme as _, Icon};

use super::{app::HittyApp, presets::surface_is_dark};

pub(super) const SIZE: f32 = 18.;
// Light ink and background, then dark ink and background.
const COLORS: [[u32; 4]; 6] = [
    [0x087763, 0xd4f1e8, 0x74d9c9, 0x173f3c],
    [0x4562b7, 0xdee8ff, 0x9fbaff, 0x25385f],
    [0xb91769, 0xfbe0ee, 0xff91c9, 0x552743],
    [0x965316, 0xffead0, 0xffc27c, 0x533924],
    [0x7443b9, 0xede2ff, 0xc7a4ff, 0x402d5c],
    [0x9c433c, 0xffdfda, 0xffa99e, 0x542e2e],
];

pub(crate) fn project_icon(
    local_root: Option<&Path>,
    name: &str,
    window: &Window,
    cx: &mut Context<HittyApp>,
) -> AnyElement {
    project_icon_sized(local_root, name, SIZE, window, cx)
}

pub(crate) fn project_icon_sized(
    local_root: Option<&Path>,
    name: &str,
    size_px: f32,
    window: &Window,
    cx: &mut Context<HittyApp>,
) -> AnyElement {
    let device = (size_px * window.scale_factor()).round().clamp(1., 96.) as u32;
    if let Some(image) = local_root.and_then(|root| cached_logo(root, device, cx)) {
        return img(ImageSource::Render(image))
            .size(px(size_px))
            .flex_none()
            .into_any_element();
    }
    let tile = div()
        .size(px(size_px))
        .flex_none()
        .flex()
        .items_center()
        .justify_center();
    let Some(mark) = initials(name) else {
        return tile
            .text_color(cx.theme().muted_foreground)
            .child(Icon::empty().path("icons/folder.svg").size(px(size_px)))
            .into_any_element();
    };
    let hash = name.chars().fold(0u32, |hash, ch| {
        hash.wrapping_mul(31).wrapping_add(ch as u32)
    });
    let palette = COLORS[hash as usize % COLORS.len()];
    let index = if surface_is_dark(cx.theme().sidebar) {
        2
    } else {
        0
    };
    let font_px = if mark.chars().count() == 1 {
        size_px * 12. / SIZE
    } else {
        size_px * 10. / SIZE
    };
    tile.rounded(px((size_px * 5. / SIZE).round()))
        .bg(rgb(palette[index + 1]))
        .text_color(rgb(palette[index]))
        .font_weight(FontWeight::BOLD)
        .text_size(px(font_px))
        .line_height(gpui::relative(1.))
        .child(mark)
        .into_any_element()
}

const REFRESH: Duration = Duration::from_secs(30);
const MAX_JOBS: usize = 4;

#[derive(Default)]
struct LogoCache {
    entries: HashMap<(PathBuf, u32), Entry>,
    jobs: usize,
}

impl gpui::Global for LogoCache {}

#[derive(Default)]
struct Entry {
    image: Option<Arc<RenderImage>>,
    // None while loading. Keep the previous image visible during refresh.
    checked: Option<Instant>,
}

fn cached_logo(root: &Path, size: u32, cx: &mut Context<HittyApp>) -> Option<Arc<RenderImage>> {
    let key = (root.to_owned(), size);
    let cache = cx.default_global::<LogoCache>();
    let mut evicted = None;
    if let Some(entry) = cache.entries.get(&key) {
        if cache.jobs >= MAX_JOBS || entry.checked.is_none_or(|at| at.elapsed() < REFRESH) {
            return entry.image.clone();
        }
    } else if cache.jobs >= MAX_JOBS {
        return None;
    } else if cache.entries.len() >= 128 {
        // Never evict a pending or fresh lookup, even if the list exceeds
        // the cache limit. Otherwise repainting would start it again.
        let oldest = cache
            .entries
            .iter()
            .filter_map(|(key, entry)| Some((key, entry.checked?)))
            .filter(|(_, at)| at.elapsed() >= REFRESH)
            .min_by_key(|(_, at)| *at)?
            .0
            .clone();
        evicted = cache.entries.remove(&oldest)?.image;
    }
    cache.jobs += 1;
    let entry = cache.entries.entry(key.clone()).or_default();
    entry.checked = None;
    let previous = entry.image.clone();
    if let Some(old) = evicted {
        cx.defer(move |cx| cx.drop_image(old, None));
    }
    cx.spawn(async move |_, cx| {
        let root = key.0.clone();
        let image = cx
            .background_executor()
            .spawn(async move {
                let mut pixels = crate::project_icon_loader::discover(&root, size)?;
                // GPUI expects straight-alpha BGRA.
                for pixel in pixels.pixels_mut() {
                    pixel.0.swap(0, 2);
                }
                Some(Arc::new(RenderImage::new([image::Frame::new(pixels)])))
            })
            .await;
        cx.update_global::<LogoCache, _>(|cache, cx| {
            let saturated = cache.jobs == MAX_JOBS;
            cache.jobs -= 1;
            let entry = cache.entries.get_mut(&key).unwrap();
            entry.checked = Some(Instant::now());
            let changed = entry.image.as_ref().and_then(|i| i.as_bytes(0))
                != image.as_ref().and_then(|i| i.as_bytes(0));
            if changed {
                if let Some(old) = entry.image.take() {
                    cx.drop_image(old, None);
                }
                entry.image = image;
            }
            if changed || saturated {
                cx.refresh_windows();
            }
        });
    })
    .detach();
    previous
}

pub(crate) fn initials(name: &str) -> Option<String> {
    use regex::Regex;
    use std::sync::LazyLock;
    static CJK: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^[\p{Han}\p{Hiragana}\p{Katakana}\p{Hangul}]").unwrap());
    let name = icu_normalizer::ComposingNormalizer::new_nfkc().normalize(name);
    let mut words = name
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty());
    let word = words.next()?;
    let mut chars = word.chars();
    let first = chars.next()?;
    if CJK.is_match(word) {
        return Some(first.to_string());
    }
    let second = chars
        .next()
        .filter(|ch| first.is_alphabetic() && ch.is_ascii_digit())
        .or_else(|| words.next_back()?.chars().next());
    Some(
        std::iter::once(first)
            .chain(second)
            .flat_map(char::to_uppercase)
            .take(2)
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_marks_use_word_initials_digits_and_single_cjk_characters() {
        for (name, mark) in [
            ("notion-kit", "NK"),
            ("web-studio", "WS"),
            ("playground", "P"),
            ("t3-app", "T3"),
            ("ｔ３-app", "T3"),
            ("微信读书", "微"),
            ("東京-app", "東"),
            ("one_two-three", "OT"),
        ] {
            assert_eq!(initials(name).as_deref(), Some(mark), "{name}");
        }
        assert_eq!(initials("  .--  "), None);
    }
}
