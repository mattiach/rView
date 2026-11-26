//! SVG/SVGZ via resvg, rasterised in sRGB so that the longest side equals `target`.

use super::{DecodeError, DecodedImage, Pixels, SizeU, SourceColor, SourceMeta, check_memory, check_size, corrupt};
use crate::formats::Format;
use resvg::{tiny_skia, usvg};
use std::sync::{Arc, OnceLock};

/// System fonts are loaded lazily, only for SVGs that contain text.
fn fontdb() -> Arc<usvg::fontdb::Database> {
    static DB: OnceLock<Arc<usvg::fontdb::Database>> = OnceLock::new();
    DB.get_or_init(|| {
        let mut db = usvg::fontdb::Database::new();
        db.load_system_fonts();
        Arc::new(db)
    })
    .clone()
}

pub fn decode(bytes: &[u8], target: u32) -> Result<DecodedImage, DecodeError> {
    let data = if bytes.starts_with(&[0x1F, 0x8B]) {
        std::borrow::Cow::Owned(usvg::decompress_svgz(bytes).map_err(corrupt)?)
    } else {
        std::borrow::Cow::Borrowed(bytes)
    };
    let mut opt = usvg::Options {
        // only images embedded as `data:` URLs: an href naming a file would read any local path,
        // and a UNC path (\\host\share) would connect to that host and hand it the user's NTLM
        // credentials
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_data: usvg::ImageHrefResolver::default_data_resolver(),
            resolve_string: Box::new(|_, _| None),
        },
        ..Default::default()
    };
    if memchr_text(&data) {
        opt.fontdb = fontdb();
    }
    let tree = usvg::Tree::from_data(&data, &opt).map_err(corrupt)?;
    let s = tree.size();
    let scale = target.max(1) as f32 / s.width().max(s.height());
    let w = (s.width() * scale).round().max(1.0) as u32;
    let h = (s.height() * scale).round().max(1.0) as u32;
    check_size(w, h)?;
    check_memory(w, h, w as u64 * h as u64 * 8)?;
    let mut pixmap = tiny_skia::Pixmap::new(w, h).ok_or(DecodeError::TooLarge { w, h })?;
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    // tiny-skia is premultiplied: convert to straight alpha.
    let pixels = pixmap.pixels().iter().flat_map(|p| {
        let c = p.demultiply();
        [c.red(), c.green(), c.blue(), c.alpha()]
    });
    Ok(DecodedImage {
        format: Format::Svg,
        size: SizeU { w, h },
        pixels: Pixels::Rgba8(pixels.collect()),
        color: SourceColor {
            icc: None,
            assumed: true,
            hdr: false,
        },
        meta: SourceMeta::default(),
    })
}

fn memchr_text(data: &[u8]) -> bool {
    data.windows(5).any(|w| w == b"<text")
}

#[cfg(test)]
mod tests {
    fn first_pixel(href: &str) -> Vec<u8> {
        let svg = format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" xmlns:xlink=\"http://www.w3.org/1999/xlink\" width=\"4\" height=\"4\"><image width=\"4\" height=\"4\" xlink:href=\"{href}\"/></svg>"
        );
        let d = super::decode(svg.as_bytes(), 4).unwrap();
        crate::color::rgba8(d.pixels)[..4].to_vec()
    }

    #[test]
    fn images_only_from_data_urls() {
        let mut png = Vec::new();
        image::RgbaImage::from_pixel(4, 4, image::Rgba([200, 10, 10, 255]))
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let file = std::env::temp_dir().join(format!("rview-svg-href-{}.png", std::process::id()));
        std::fs::write(&file, &png).unwrap();
        let data = crate::dataurl::encode(&png, crate::formats::Format::Png).unwrap();
        assert_eq!(first_pixel(&data), [200, 10, 10, 255], "embedded image drawn");
        assert_eq!(
            first_pixel(&file.display().to_string()),
            [0, 0, 0, 0],
            "local file not read"
        );
        let verbatim = format!(r"\\?\{}", file.display());
        assert_eq!(first_pixel(&verbatim), [0, 0, 0, 0], "verbatim path not read");
        let _ = std::fs::remove_file(&file);
    }
}
