//! Decoding to a normalised `DecodedImage`: RGBA, straight alpha, orientation applied.

mod icns;
pub(crate) mod image_rs;
mod jxl;
mod legacy;
mod svg;
pub mod wic;

use crate::formats::Format;
use std::sync::Arc;

/// Refuse images above 2 gigapixels, checked from the header before decoding.
pub const MAX_PIXELS: u64 = 2_000_000_000;
/// And above 2^26 pixels per side: a row of 16-bit RGBA then still fits the u32 byte counts of
/// the GPU uploads and the clipboard.
pub const MAX_SIDE: u32 = 1 << 26;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct SizeU {
    pub w: u32,
    pub h: u32,
}

#[derive(Clone, Debug)]
pub enum Pixels {
    Rgba8(Vec<u8>),
    Rgba16(Vec<u16>),
}

#[derive(Clone, Debug, Default)]
pub struct SourceColor {
    /// Embedded ICC profile; `None` = sRGB.
    pub icc: Option<Arc<[u8]>>,
    /// True when no profile was found and sRGB is assumed.
    pub assumed: bool,
    /// HDR / float content shown as SDR.
    pub hdr: bool,
}

#[derive(Clone, Debug, Default)]
pub struct SourceMeta {
    /// The decoder looked for EXIF (`exif` = None then really means "none"); SVG, icns and WIC
    /// containers kamadak-exif doesn't know (JPEG XR) don't read it.
    pub exif_read: bool,
    pub exif: Option<Vec<u8>>,
    pub has_xmp: bool,
    pub has_iptc: bool,
}

#[derive(Clone, Debug)]
pub struct DecodedImage {
    pub format: Format,
    pub size: SizeU,
    pub pixels: Pixels,
    pub color: SourceColor,
    pub meta: SourceMeta,
}

#[derive(Debug, thiserror::Error)]
pub enum DecodeError {
    #[error("Unsupported or unrecognised image format")]
    Unsupported,
    #[error("{0}")]
    Corrupt(String),
    #[error("Image is too large ({w} x {h}); the limits are 2 gigapixels and 67,108,864 pixels per side")]
    TooLarge { w: u32, h: u32 },
    #[error("Not enough memory to open this image ({w} x {h}). Close other programs or images and try again.")]
    NotEnoughMemory { w: u32, h: u32 },
    #[error("The {codec} codec is not installed. Get it from the Microsoft Store: {store_url}")]
    CodecMissing {
        codec: &'static str,
        store_url: &'static str,
    },
}

impl DecodeError {
    /// Numeric code shown as "(Error <n>)" in the viewer.
    pub fn code(&self) -> u32 {
        match self {
            DecodeError::Unsupported => 1,
            DecodeError::Corrupt(_) => 2,
            DecodeError::TooLarge { .. } | DecodeError::NotEnoughMemory { .. } => 3,
            DecodeError::CodecMissing { .. } => 4,
        }
    }
}

pub(crate) fn corrupt(e: impl std::fmt::Display) -> DecodeError {
    DecodeError::Corrupt(e.to_string())
}

pub(crate) fn check_size(w: u32, h: u32) -> Result<(), DecodeError> {
    if w == 0 || h == 0 {
        return Err(DecodeError::Corrupt("Image has zero size".into()));
    }
    if w as u64 * h as u64 > MAX_PIXELS || w.max(h) > MAX_SIDE {
        return Err(DecodeError::TooLarge { w, h });
    }
    Ok(())
}

const MEMORY_MARGIN: u64 = 256 << 20;

#[cfg(test)]
thread_local! {
    static AVAILABLE: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

fn available_memory() -> Option<u64> {
    #[cfg(test)]
    if let Some(v) = AVAILABLE.get() {
        return Some(v);
    }
    crate::cache::available_memory()
}

pub(crate) fn check_memory(w: u32, h: u32, bytes: u64) -> Result<(), DecodeError> {
    match available_memory() {
        Some(avail) if bytes.saturating_add(MEMORY_MARGIN) > avail => Err(DecodeError::NotEnoughMemory { w, h }),
        _ => Ok(()),
    }
}

#[derive(Clone, Copy, Debug)]
pub struct DecodeOptions {
    /// Target for the longest side of vector images (largest monitor side).
    pub svg_target: u32,
}

impl Default for DecodeOptions {
    fn default() -> Self {
        DecodeOptions { svg_target: 2048 }
    }
}

/// Cheap header facts: format and displayed size (orientation applied).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Header {
    pub format: Format,
    pub size: SizeU,
}

/// Read only the header. `None` when the format has no cheap header path (SVG/ICNS, or unknown).
/// Format from the content, except TIFF-based camera raws (DNG, NEF, CR2, ARW, …): their magic is
/// plain TIFF, and the TIFF decoder would show their embedded thumbnail (or label them TIFF, which
/// later phases treat as overwritable). A `.dng` that is really a JPEG stays a JPEG.
pub(crate) fn resolve_format(bytes: &[u8], ext_format: Option<Format>) -> Option<Format> {
    match (Format::sniff(bytes), ext_format) {
        (Some(Format::Tiff), Some(Format::Raw)) => Some(Format::Raw),
        (sniffed, ext) => sniffed.or(ext),
    }
}

pub fn probe(bytes: &[u8], ext_format: Option<Format>) -> Option<Header> {
    guarded(None, || probe_unguarded(bytes, ext_format))
}

fn guarded<T>(fallback: T, f: impl FnOnce() -> T) -> T {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).unwrap_or(fallback)
}

pub(crate) fn internal_error() -> DecodeError {
    DecodeError::Corrupt("The decoder stopped on an internal error".into())
}

fn probe_unguarded(bytes: &[u8], ext_format: Option<Format>) -> Option<Header> {
    let format = resolve_format(bytes, ext_format)?;
    let (w, h) = match format {
        Format::Jxl => jxl::probe(bytes)?,
        Format::Heif | Format::Avif | Format::Jxr | Format::Raw => wic::probe(bytes)?,
        Format::Svg | Format::Icns | Format::Project => return None,
        Format::Wbmp | Format::Xbm | Format::Xpm => legacy::probe(bytes, format)?,
        _ => image_rs::probe(bytes, format).or_else(|| wic::probe(bytes))?,
    };
    Some(Header {
        format,
        size: SizeU { w, h },
    })
}

/// Reduced-cost preview for big files: JPEG via WIC DCT scaling to ≥ `min_side`, JPEG XL
/// from the first progressive passes. `None` = no cheap preview for this format.
pub fn decode_preview(bytes: &[u8], format: Format, min_side: u32) -> Option<DecodedImage> {
    guarded(None, || decode_preview_unguarded(bytes, format, min_side))
}

fn decode_preview_unguarded(bytes: &[u8], format: Format, min_side: u32) -> Option<DecodedImage> {
    match format {
        Format::Jpeg => wic::decode_jpeg_scaled(bytes, min_side).ok(),
        Format::Jxl => jxl::decode_preview(bytes),
        _ => None,
    }
}

/// Decode a whole file held in memory. `ext_format` comes from the file extension and is used
/// only when the magic bytes are not recognised.
pub fn decode(bytes: &[u8], ext_format: Option<Format>, opts: &DecodeOptions) -> Result<DecodedImage, DecodeError> {
    guarded(Err(internal_error()), || decode_unguarded(bytes, ext_format, opts))
}

fn decode_unguarded(
    bytes: &[u8],
    ext_format: Option<Format>,
    opts: &DecodeOptions,
) -> Result<DecodedImage, DecodeError> {
    let format = resolve_format(bytes, ext_format).ok_or(DecodeError::Unsupported)?;
    match format {
        Format::Jxl => jxl::decode(bytes),
        Format::Svg => svg::decode(bytes, opts.svg_target),
        Format::Icns => icns::decode(bytes),
        Format::Project => decode_project(bytes, opts),
        Format::Wbmp | Format::Xbm | Format::Xpm => legacy::decode(bytes, format),
        Format::Heif | Format::Avif | Format::Jxr | Format::Raw => wic::decode(bytes, format),
        // Rust decoders first; WIC as fallback for exotic JPEG/TIFF/DDS and for CUR.
        Format::Jpeg | Format::Tiff | Format::Dds | Format::Cur => {
            image_rs::decode(bytes, format).or_else(|e| match e {
                DecodeError::TooLarge { .. } | DecodeError::NotEnoughMemory { .. } => Err(e),
                _ => wic::decode(bytes, format).map_err(|_| e),
            })
        }
        _ => image_rs::decode(bytes, format),
    }
}

/// A `.rvm` is shown as its flattened document, in the document's colour space.
fn decode_project(bytes: &[u8], opts: &DecodeOptions) -> Result<DecodedImage, DecodeError> {
    use crate::project::ProjectError;
    let p = crate::project::read(bytes, opts).map_err(|e| match e {
        ProjectError::Original(e) => e,
        ProjectError::TooLarge => DecodeError::Corrupt(e.to_string()),
        e => DecodeError::Corrupt(e.to_string()),
    })?;
    let src = crate::export::DocSource::new(p.image, Arc::from(Vec::new()));
    let flat = crate::export::flatten(&p.doc, &src);
    Ok(DecodedImage {
        format: Format::Project,
        size: SizeU { w: flat.w, h: flat.h },
        pixels: flat.pixels,
        color: SourceColor {
            assumed: flat.icc.is_none(),
            icc: flat.icc,
            hdr: false,
        },
        meta: SourceMeta::default(),
    })
}

/// Expand interleaved samples with `ch` channels (1 gray, 2 gray+alpha, 3 rgb, 4 rgba) to RGBA.
pub(crate) fn expand_to_rgba<T: Copy>(src: &[T], ch: usize, opaque: T) -> Vec<T> {
    if ch == 4 {
        return src.to_vec();
    }
    let mut out = Vec::with_capacity(src.len() / ch * 4);
    for px in src.chunks_exact(ch) {
        match ch {
            1 => out.extend_from_slice(&[px[0], px[0], px[0], opaque]),
            2 => out.extend_from_slice(&[px[0], px[0], px[0], px[1]]),
            _ => out.extend_from_slice(&[px[0], px[1], px[2], opaque]),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_decoder_panic_is_an_error() {
        let r: Result<DecodedImage, DecodeError> = guarded(Err(internal_error()), || panic!("decoder bug"));
        assert!(matches!(r, Err(DecodeError::Corrupt(_))));
        assert_eq!(guarded(None::<Header>, || panic!("probe bug")), None);
        assert_eq!(guarded(Some(1), || Some(2)), Some(2), "no panic: the result itself");
    }

    fn with_available<T>(bytes: Option<u64>, f: impl FnOnce() -> T) -> T {
        AVAILABLE.set(bytes);
        let r = f();
        AVAILABLE.set(None);
        r
    }

    #[test]
    fn refused_before_decoding_when_memory_is_short() {
        let (w, h) = (2000u32, 1500u32);
        let encode = |img: image::DynamicImage, f: image::ImageFormat| {
            let mut b = Vec::new();
            img.write_to(&mut std::io::Cursor::new(&mut b), f).unwrap();
            b
        };
        let files = [
            encode(image::RgbaImage::new(w, h).into(), image::ImageFormat::Png),
            encode(image::RgbImage::new(w, h).into(), image::ImageFormat::Jpeg),
        ];
        let opts = DecodeOptions::default();
        for bytes in &files {
            let short = with_available(Some(MEMORY_MARGIN + (1 << 20)), || decode(bytes, None, &opts));
            match short {
                Err(e @ DecodeError::NotEnoughMemory { .. }) => assert_eq!(e.code(), 3),
                other => panic!("expected NotEnoughMemory, got {:?}", other.map(|d| d.size)),
            }
            let enough = with_available(Some(MEMORY_MARGIN + (1 << 30)), || decode(bytes, None, &opts));
            assert_eq!(enough.unwrap().size, SizeU { w, h });
        }
    }

    #[test]
    fn a_jpeg_preview_must_be_reduced() {
        let mut jpeg = Vec::new();
        image::DynamicImage::from(image::RgbImage::new(600, 400))
            .write_to(&mut std::io::Cursor::new(&mut jpeg), image::ImageFormat::Jpeg)
            .unwrap();
        let p = decode_preview(&jpeg, Format::Jpeg, 100).expect("1/2 or less still covers 100 px");
        assert!(p.size.w < 600, "{:?}", p.size);
        assert!(
            decode_preview(&jpeg, Format::Jpeg, 400).is_none(),
            "600 / 2 < 400: no preview, only the full decode"
        );
    }

    #[test]
    fn an_export_is_refused_when_memory_is_short() {
        let (w, h) = (2000u32, 1500u32);
        let flat = crate::export::Flat {
            w,
            h,
            pixels: Pixels::Rgba8(vec![255; w as usize * h as usize * 4]),
            icc: None,
        };
        let o = crate::export::ExportOptions {
            format: crate::export::ExportFormat::Png,
            jpeg_quality: 90,
            background: [255; 3],
            flatten: false,
            dpi: None,
            size: None,
            preset: crate::settings::MetadataPreset::StripAll,
        };
        let short = with_available(Some(MEMORY_MARGIN + (1 << 20)), || {
            crate::export::encode(&flat, None, &o)
        });
        assert!(
            matches!(short, Err(crate::export::ExportError::NotEnoughMemory(2000, 1500))),
            "{:?}",
            short.err()
        );
        let enough = with_available(Some(MEMORY_MARGIN + (1 << 30)), || {
            crate::export::encode(&flat, None, &o)
        });
        assert!(enough.is_ok());
    }

    #[test]
    fn a_tiny_bilevel_png_is_refused_before_allocating() {
        let side = 20000u32;
        let mut file = Vec::new();
        {
            let mut e = png::Encoder::new(&mut file, side, side);
            e.set_color(png::ColorType::Grayscale);
            e.set_depth(png::BitDepth::One);
            let mut writer = e.write_header().unwrap();
            writer
                .write_image_data(&vec![0u8; side as usize / 8 * side as usize])
                .unwrap();
            writer.finish().unwrap();
        }
        assert!(file.len() < 1 << 20, "{} bytes", file.len());
        let r = with_available(Some(MEMORY_MARGIN + (3 << 29)), || {
            decode(&file, None, &DecodeOptions::default()).map(|d| d.size)
        });
        assert!(
            matches!(r, Err(DecodeError::NotEnoughMemory { w: 20000, h: 20000 })),
            "{r:?}"
        );
    }
}
