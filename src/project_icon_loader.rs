//! Local-only project artwork. Run on a worker and pass only decoded pixels to GPUI.
use image::{ImageFormat, ImageReader, RgbaImage};
use resvg::{tiny_skia, usvg};
use std::{fs, io::Read as _, path::Path};

const MAX_BYTES: u64 = 512 * 1024;

pub(crate) fn discover(root: &Path, size: u32) -> Option<RgbaImage> {
    if !root.is_absolute() || !(1..=96).contains(&size) {
        return None;
    }
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        let Some(Component::Prefix(drive)) = root.components().next() else {
            return None;
        };
        if !matches!(drive.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)) {
            return None; // No UNC roots or device paths.
        }
    }
    if !plain_metadata(root)?.is_dir() {
        return None;
    }
    for directory in ["", "public", "app", "src/app", "assets"] {
        let Some(dir) = Path::new(directory)
            .iter()
            .try_fold(root.to_owned(), |dir, name| {
                let path = dir.join(name);
                plain_metadata(&path)?.is_dir().then_some(path)
            })
        else {
            continue;
        };
        for name in [
            "logo.svg",
            "logo.png",
            "app-icon.svg",
            "app-icon.png",
            "icon.svg",
            "icon.png",
            "favicon.svg",
            "favicon.png",
            "favicon.ico",
        ] {
            let Some(bytes) = read_icon(&dir.join(name)) else {
                continue;
            };
            let image = match name.rsplit('.').next()? {
                "svg" => svg(&bytes, size),
                "png" => raster(&bytes, ImageFormat::Png, size),
                _ => raster(&bytes, ImageFormat::Ico, size),
            };
            if let Some(image) = image.filter(|img| img.pixels().any(|p| p[3] != 0)) {
                return Some(image);
            }
        }
    }
    None
}

fn raster(bytes: &[u8], format: ImageFormat, size: u32) -> Option<RgbaImage> {
    let mut reader = ImageReader::with_format(std::io::Cursor::new(bytes), format);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(2048);
    limits.max_image_height = Some(2048);
    limits.max_alloc = Some(32 * 1024 * 1024);
    reader.limits(limits);
    let image = reader.decode().ok()?.thumbnail(size, size).into_rgba8();
    let mut canvas = RgbaImage::new(size, size);
    image::imageops::replace(
        &mut canvas,
        &image,
        ((size - image.width()) / 2).into(),
        ((size - image.height()) / 2).into(),
    );
    Some(canvas)
}

fn plain_metadata(path: &Path) -> Option<fs::Metadata> {
    let meta = fs::symlink_metadata(path).ok()?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt as _;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return None;
        }
    }
    (!meta.is_symlink()).then_some(meta)
}

// LocalHost::read_file checks the length before reading, but can't bound a
// growing file or distinguish a regular file from a pipe.
fn read_icon(path: &Path) -> Option<Vec<u8>> {
    let meta = plain_metadata(path)?;
    if !meta.is_file() || meta.len() > MAX_BYTES {
        return None;
    }
    let mut bytes = Vec::new();
    let mut options = fs::File::options();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt as _;
        options.custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.read(true).open(path).ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= MAX_BYTES).then_some(bytes)
}

fn svg(bytes: &[u8], size: u32) -> Option<RgbaImage> {
    // Parse plain XML without SVGZ or DTD expansion. Skip features that
    // replicate subtrees or create independent images and render targets.
    use usvg::roxmltree::{Document, ParsingOptions};
    let doc = Document::parse_with_options(
        std::str::from_utf8(bytes).ok()?,
        ParsingOptions {
            nodes_limit: 1024,
            ..Default::default()
        },
    )
    .ok()?;
    for node in doc.descendants().filter(|n| n.is_element()) {
        if node.ancestors().nth(32).is_some()
            || matches!(
                node.tag_name().name(),
                "image" | "use" | "filter" | "pattern" | "marker" | "mask" | "script"
            )
            || node.attributes().any(|a| a.name() == "href")
        {
            return None;
        }
    }
    let options = usvg::Options {
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_data: Box::new(|_, _, _| None),
            resolve_string: Box::new(|_, _| None),
        },
        ..Default::default()
    };
    let tree = usvg::Tree::from_xmltree(&doc, &options).ok()?;
    let (w, h) = (tree.size().width(), tree.size().height());
    if w.max(h) > 4096. {
        return None;
    }
    let mut pixmap = tiny_skia::Pixmap::new(size, size)?;
    let scale = size as f32 / w.max(h);
    let transform = tiny_skia::Transform::from_scale(scale, scale).post_translate(
        (size as f32 - w * scale) / 2.,
        (size as f32 - h * scale) / 2.,
    );
    resvg::render(&tree, transform, &mut pixmap.as_mut());
    Some(RgbaImage::from_fn(size, size, |x, y| {
        let c = pixmap.pixel(x, y).unwrap().demultiply();
        image::Rgba([c.red(), c.green(), c.blue(), c.alpha()])
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn a_linked_directory_cannot_supply_an_outside_logo() {
        let project = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        fs::write(
            outside.path().join("logo.svg"),
            include_bytes!("../assets/logo.svg"),
        )
        .unwrap();
        let link = project.path().join("public");
        #[cfg(unix)]
        std::os::unix::fs::symlink(outside.path(), &link).unwrap();
        #[cfg(windows)]
        assert!(
            std::process::Command::new("cmd.exe")
                .args(["/d", "/c", "mklink", "/j"])
                .arg(&link)
                .arg(outside.path())
                .output()
                .unwrap()
                .status
                .success()
        );
        assert!(discover(project.path(), 18).is_none());
    }

    #[test]
    fn oversized_or_non_self_contained_artwork_leaves_the_fallback_visible() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        RgbaImage::from_pixel(4096, 1, image::Rgba([255; 4]))
            .save(root.join("logo.png"))
            .unwrap();
        let mut large = include_bytes!("../assets/logo.svg").to_vec();
        large.resize(1024 * 1024, b' ');
        fs::write(root.join("icon.svg"), large).unwrap();
        for content in [
            r#"<image href="file:///outside.png" width="18" height="18"/>"#,
            r#"<rect width="18" height="18"/><image href="data:image/png;base64,AAAA"/>"#,
            r#"<rect opacity="0" width="18" height="18"/>"#,
        ] {
            let svg = format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" width="18" height="18">{content}</svg>"#
            );
            fs::write(root.join("logo.svg"), svg).unwrap();
            assert!(discover(root, 18).is_none(), "{content}");
        }
    }

    #[test]
    fn discovery_skips_bad_artwork_and_ignores_unrelated_subtrees() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        fs::create_dir_all(root.join("vendor/public")).unwrap();
        fs::write(
            root.join("vendor/public/logo.svg"),
            include_bytes!("../assets/logo.svg"),
        )
        .unwrap();
        fs::write(root.join("logo.svg"), "broken").unwrap();
        assert!(discover(root, 18).is_none());

        for path in [
            "app-icon.png",
            "public/favicon.ico",
            "app/icon.png",
            "src/app/icon.png",
            "assets/app-icon.png",
        ] {
            let target = root.join(path);
            fs::create_dir_all(target.parent().unwrap()).unwrap();
            let bytes: &[u8] = if path.ends_with(".ico") {
                include_bytes!("../assets/favicon.ico")
            } else {
                include_bytes!("../assets/app-icon.png")
            };
            fs::write(&target, bytes).unwrap();
            let image = discover(root, 18).unwrap_or_else(|| panic!("missing {path}"));
            assert_eq!(image.dimensions(), (18, 18));
            fs::remove_file(target).unwrap();
        }
    }

    #[test]
    fn a_local_assets_logo_is_rendered_in_color_at_device_size() {
        let project = tempfile::tempdir().unwrap();
        let assets = project.path().join("assets");
        fs::create_dir(&assets).unwrap();
        fs::write(
            assets.join("logo.svg"),
            include_bytes!("../assets/logo.svg"),
        )
        .unwrap();
        let icon = discover(project.path(), 36).expect("project logo");
        assert_eq!(icon.dimensions(), (36, 36));
        assert!(icon.pixels().any(|p| p.0 == [0xff, 0x5f, 0xa2, 255]));
    }
}
