//! Writing an [`HdrImage`] back out, preserving what makes it HDR.
//!
//! The convention coming in is the pipeline's: fp16 linear, 1.0 = 203 cd/m^2, in the image's
//! NATIVE primaries. What each format does with that differs:
//!
//! - Formats that can declare their own color space (AVIF, PNG via cICP, JXL, HEIC) keep the
//!   native primaries and say so in the file, so nothing is thrown away.
//! - Formats that cannot (JPEG, WebP, TIFF, BMP, and plain SDR PNG) are sRGB by definition, so
//!   wider primaries are converted to BT.709 on the way out.
//!
//! HDR is encoded as PQ: 10-bit for AVIF and HEIC, 16-bit for PNG and JXL.

use std::path::Path;

use half::f16;

use crate::color::{srgb_oetf, to_bt709, Primaries};
use crate::decode::HdrImage;

#[derive(Debug)]
pub enum EncodeError {
    /// The extension is known but cannot hold this image (HDR into an SDR-only format).
    NotHdrCapable(String),
    Unsupported(String),
    Empty,
    Io(std::io::Error),
    Backend(String),
}

impl std::fmt::Display for EncodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            EncodeError::NotHdrCapable(e) => write!(f, "{} can't hold HDR: save as AVIF, PNG or JXL", e.to_uppercase()),
            EncodeError::Unsupported(e) => write!(f, "encoding to .{e} is not supported yet"),
            EncodeError::Empty => write!(f, "crop/rotate produced an empty image"),
            EncodeError::Io(e) => write!(f, "{e}"),
            EncodeError::Backend(m) => write!(f, "{m}"),
        }
    }
}

impl std::error::Error for EncodeError {}

/// A rectangle in image pixels. An empty one means the whole image.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Crop {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

impl Crop {
    pub fn is_empty(&self) -> bool {
        self.w == 0 || self.h == 0
    }
}

/// Can this extension be written at all, and can it carry HDR?
pub fn can_encode_extension(ext: &str, hdr: bool) -> bool {
    match ext.to_lowercase().as_str() {
        "avif" | "png" | "jxl" | "heic" | "heif" => true,
        "jpg" | "jpeg" | "webp" | "tiff" | "tif" | "bmp" => !hdr,
        _ => false,
    }
}

/// Inverse PQ (SMPTE ST 2084): linear fraction of 10000 cd/m^2 -> encoded [0,1].
fn pq_inverse(l: f32) -> f32 {
    let l = l.clamp(0.0, 1.0);
    const M1: f32 = 0.1593017578125;
    const M2: f32 = 78.84375;
    const C1: f32 = 0.8359375;
    const C2: f32 = 18.8515625;
    const C3: f32 = 18.6875;
    let lp = l.powf(M1);
    ((C1 + C2 * lp) / (1.0 + C3 * lp)).powf(M2)
}

/// Crop, then rotate clockwise by `rot` quadrants, as pure pixel moves, so an edit costs
/// nothing in quality. Matches what the viewer shows, in that order.
pub fn crop_rotate(img: &HdrImage, crop: Crop, rot: u32) -> HdrImage {
    let full = Crop { x: 0, y: 0, w: img.w, h: img.h };
    let mut c = if crop.is_empty() { full } else { crop };
    c.x = c.x.min(img.w);
    c.y = c.y.min(img.h);
    c.w = c.w.min(img.w - c.x);
    c.h = c.h.min(img.h - c.y);
    if c.is_empty() {
        c = full;
    }
    let rot = rot & 3;
    let (ow, oh) = if rot & 1 == 1 { (c.h, c.w) } else { (c.w, c.h) };
    let mut out = vec![f16::ZERO; ow as usize * oh as usize * 4];
    for y in 0..c.h {
        for x in 0..c.w {
            let s = (((c.y + y) * img.w + c.x + x) * 4) as usize;
            let (dx, dy) = match rot {
                1 => (c.h - 1 - y, x),
                2 => (c.w - 1 - x, c.h - 1 - y),
                3 => (y, c.w - 1 - x),
                _ => (x, y),
            };
            let d = ((dy * ow + dx) * 4) as usize;
            out[d..d + 4].copy_from_slice(&img.rgba16f[s..s + 4]);
        }
    }
    HdrImage { w: ow, h: oh, rgba16f: out, hdr: img.hdr, kind: img.kind, primaries: img.primaries, pages: 1 }
}

/// One pixel's three channels, encoded to the integer range the file format wants.
/// `hdr` selects PQ over sRGB; `convert` folds wider primaries into BT.709 first.
fn encode_px(px: &[f16], hdr: bool, convert: Option<Primaries>, max: f32) -> [u16; 3] {
    let mut rgb = [px[0].to_f32(), px[1].to_f32(), px[2].to_f32()];
    if let Some(p) = convert {
        rgb = to_bt709(rgb, p);
        for c in &mut rgb {
            *c = c.max(0.0);
        }
    }
    let mut out = [0u16; 3];
    for (i, c) in rgb.iter().enumerate() {
        let e = if hdr { pq_inverse(c * 203.0 / 10000.0) } else { srgb_oetf(*c) };
        out[i] = (e.clamp(0.0, 1.0) * max).round() as u16;
    }
    out
}

/// Writes `img` to `path`, cropped and rotated, in the format the extension names.
/// `quality` is 0..100 and ignored by the lossless paths.
pub fn encode_image(path: &Path, img: &HdrImage, crop: Crop, rot: u32, quality: u8) -> Result<(), EncodeError> {
    encode_image_with_exif(path, img, crop, rot, quality, None)
}

/// `encode_image`, carrying `exif` (TIFF-structured, as [`crate::exif::read`] gives it) into the
/// new file, in every format that has a place for it. It is written upright, since the pixels are.
pub fn encode_image_with_exif(path: &Path, img: &HdrImage, crop: Crop, rot: u32, quality: u8, exif: Option<&[u8]>) -> Result<(), EncodeError> {
    encode_image_with(path, img, crop, rot, &Options { quality, exif, ..Options::default() })
}

/// How [`encode_image_with`] writes a file, and the notes it carries along.
#[derive(Clone, Copy, Debug, Default)]
pub struct Options<'a> {
    /// 0..100, for the formats that are not lossless.
    pub quality: u8,
    /// WebP without loss rather than at `quality`: for a picture that was a lossless WebP, which
    /// would otherwise come back larger and worse. The other formats do not look at it.
    pub lossless: bool,
    /// TIFF-structured EXIF, as [`crate::meta::read`] gives it.
    pub exif: Option<&'a [u8]>,
    /// An XMP packet.
    pub xmp: Option<&'a [u8]>,
    /// IPTC IIM records.
    pub iptc: Option<&'a [u8]>,
}

/// The notes as the encoders write them: EXIF and XMP turned upright, since the pixels are.
struct Notes<'a> {
    exif: Option<Vec<u8>>,
    xmp: Option<Vec<u8>>,
    iptc: Option<&'a [u8]>,
}

impl Notes<'_> {
    fn exif(&self) -> Option<&[u8]> {
        self.exif.as_deref()
    }

    fn xmp(&self) -> Option<&[u8]> {
        self.xmp.as_deref()
    }
}

/// `encode_image` with the notes and choices in `opts`. EXIF goes into every format with a place
/// for it (all but TIFF and BMP); XMP into PNG, JPEG, WebP, AVIF, JPEG XL, HEIC and TIFF; IPTC,
/// which only JPEG and TIFF have a place for, into those two.
pub fn encode_image_with(path: &Path, img: &HdrImage, crop: Crop, rot: u32, opts: &Options) -> Result<(), EncodeError> {
    let notes = Notes {
        exif: opts.exif.map(crate::exif::upright),
        xmp: opts.xmp.map(crate::meta::upright_xmp),
        iptc: opts.iptc.filter(|i| i.first() == Some(&0x1C)),
    };
    let quality = opts.quality;
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_lowercase();
    if !can_encode_extension(&ext, img.hdr) {
        if img.hdr && matches!(ext.as_str(), "jpg" | "jpeg" | "webp" | "tiff" | "tif" | "bmp") {
            return Err(EncodeError::NotHdrCapable(ext));
        }
        return Err(EncodeError::Unsupported(ext));
    }
    if !img.valid() {
        return Err(EncodeError::Empty);
    }
    let edited = crop_rotate(img, crop, rot);
    if !edited.valid() {
        return Err(EncodeError::Empty);
    }
    write_beside(path, &ext, |part| match ext.as_str() {
        "png" => png(part, &edited, &notes),
        "avif" => avif(part, &edited, quality, &notes),
        "jxl" => jxl(part, &edited, quality, &notes),
        "heic" | "heif" => heic(part, &edited, quality, &notes),
        "tiff" | "tif" => tiff(part, &edited, &notes),
        "webp" => webp(part, &edited, quality, opts.lossless, &notes),
        _ => sdr_via_image_crate(part, &edited, &ext, quality, &notes),
    })
}

/// Saves the JPEG `from` as `to`, turned `quarter_turns` clockwise, without decoding it: the
/// same bytes with an EXIF Orientation that says how to show them (see [`crate::exif::turn_jpeg`]).
/// A JPEG encoded again loses some of its quality every time; this loses nothing, and keeps
/// every note the file carries. `Ok(false)`, with nothing written, when `from` is not a JPEG
/// this can be done to or `to` is not named as one: the picture is then for encoding.
pub fn turn_jpeg_file(from: &Path, to: &Path, quarter_turns: u32) -> Result<bool, EncodeError> {
    let ext = to.extension().and_then(|e| e.to_str()).unwrap_or_default().to_lowercase();
    if !matches!(ext.as_str(), "jpg" | "jpeg" | "jpe" | "jfif") {
        return Ok(false);
    }
    let bytes = std::fs::read(from).map_err(EncodeError::Io)?;
    let Some(turned) = crate::exif::turn_jpeg(&bytes, quarter_turns) else { return Ok(false) };
    write_beside(to, &ext, |part| std::fs::write(part, &turned).map_err(EncodeError::Io))?;
    Ok(true)
}

/// Makes `path` with `write`, which is given another name to write to: beside the file, hidden,
/// and moved over it only once complete, so a full disk, a crash or an encoder that fails halfway
/// leaves the original as it was. The extension stays last, since it is what picks the format.
fn write_beside(path: &Path, ext: &str, write: impl FnOnce(&Path) -> Result<(), EncodeError>) -> Result<(), EncodeError> {
    let part = part_path(path, ext);
    let done = write(&part).and_then(|()| {
        if let Ok(meta) = std::fs::metadata(path) {
            // A file written over keeps who may read it.
            let _ = std::fs::set_permissions(&part, meta.permissions());
        }
        std::fs::File::open(&part).and_then(|f| f.sync_all()).map_err(EncodeError::Io)?;
        std::fs::rename(&part, path).map_err(EncodeError::Io)
    });
    if done.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    done
}

/// `.name.<pid>.part.<ext>` in the same folder as `path`, so the rename that ends a save stays
/// on one filesystem.
fn part_path(path: &Path, ext: &str) -> std::path::PathBuf {
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    path.with_file_name(format!(".{stem}.{}.part.{ext}", std::process::id()))
}

/// HDR: 16-bit PQ with a cICP chunk naming the real primaries, and no ICC profile to argue
/// with it. SDR: plain 8-bit sRGB, converted to BT.709 since that is what an untagged PNG means.
/// Either has an alpha channel only when something in it can be seen through.
fn png(path: &Path, img: &HdrImage, notes: &Notes) -> Result<(), EncodeError> {
    let (w, h) = (img.w as usize, img.h as usize);
    let mut bytes = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut bytes, img.w, img.h);
        // A picture that can be seen through stays so: a logo turned on its side used to come out
        // on a solid background. An opaque one, a screenshot say, has no alpha to carry: in HDR it
        // used to take two bytes a pixel, always 65535.
        let alpha = has_alpha(img);
        enc.set_color(if alpha { png::ColorType::Rgba } else { png::ColorType::Rgb });
        enc.set_depth(if img.hdr { png::BitDepth::Sixteen } else { png::BitDepth::Eight });
        let mut writer = enc.write_header().map_err(|e| EncodeError::Backend(e.to_string()))?;
        if let Some(exif) = notes.exif() {
            writer.write_chunk(png::chunk::ChunkType(*b"eXIf"), exif).map_err(|e| EncodeError::Backend(e.to_string()))?;
        }
        if let Some(xmp) = notes.xmp() {
            // International text under the keyword Adobe chose, uncompressed, as the XMP
            // specification asks so the packet can be found without inflating anything.
            let mut chunk = b"XML:com.adobe.xmp\0\0\0\0\0".to_vec();
            chunk.extend_from_slice(xmp);
            writer.write_chunk(png::chunk::ChunkType(*b"iTXt"), &chunk).map_err(|e| EncodeError::Backend(e.to_string()))?;
        }
        if img.hdr {
            let cicp = [primaries_cicp(img.primaries), 16, 0, 1];
            writer
                .write_chunk(png::chunk::ChunkType(*b"cICP"), &cicp)
                .map_err(|e| EncodeError::Backend(e.to_string()))?;
            let n = if alpha { 8 } else { 6 };
            let mut data = vec![0u8; w * h * n];
            for (px, o) in img.rgba16f.chunks_exact(4).zip(data.chunks_exact_mut(n)) {
                let v = encode_px(px, true, None, 65535.0);
                for c in 0..3 {
                    o[c * 2..c * 2 + 2].copy_from_slice(&v[c].to_be_bytes());
                }
                if alpha {
                    o[6..8].copy_from_slice(&alpha_code(px, 65535.0).to_be_bytes());
                }
            }
            writer.write_image_data(&data).map_err(|e| EncodeError::Backend(e.to_string()))?;
        } else {
            let n = if alpha { 4 } else { 3 };
            let mut data = vec![0u8; w * h * n];
            for (px, o) in img.rgba16f.chunks_exact(4).zip(data.chunks_exact_mut(n)) {
                let v = encode_px(px, false, Some(img.primaries), 255.0);
                for c in 0..3 {
                    o[c] = v[c] as u8;
                }
                if alpha {
                    o[3] = alpha_code(px, 255.0) as u8;
                }
            }
            writer.write_image_data(&data).map_err(|e| EncodeError::Backend(e.to_string()))?;
        }
    }
    std::fs::write(path, &bytes).map_err(EncodeError::Io)
}

/// Whether any pixel lets what is behind it show through. Only then is alpha written: an opaque
/// picture stays three channels and its file stays the size it was.
fn has_alpha(img: &HdrImage) -> bool {
    img.rgba16f.chunks_exact(4).any(|px| px[3].to_f32() < 0.998)
}

/// A pixel's alpha as a code of `max` levels.
fn alpha_code(px: &[f16], max: f32) -> u16 {
    (px[3].to_f32().clamp(0.0, 1.0) * max).round() as u16
}

/// MaxCLL and MaxFALL in nits, as an HDR file's content light level box gives them: the brightest
/// channel of the brightest pixel, and every pixel's brightest channel averaged. Measured as the
/// file holds the light, in its own primaries and cut off where PQ ends, and rounded up, since
/// both are upper bounds.
#[cfg(feature = "avif")]
fn light_levels(img: &HdrImage) -> (u16, u16) {
    let (pixels, _) = img.rgba16f.as_chunks::<4>();
    let (mut peak, mut sum) = (0.0f32, 0.0f64);
    for px in pixels {
        let brightest = px[0].to_f32().max(px[1].to_f32()).max(px[2].to_f32());
        // A pixel that is not a number counts as no light rather than spoiling the average.
        let nits = if brightest.is_nan() { 0.0 } else { (brightest * 203.0).clamp(0.0, 10_000.0) };
        peak = peak.max(nits);
        sum += nits as f64;
    }
    (peak.ceil() as u16, (sum / pixels.len().max(1) as f64).ceil() as u16)
}

/// CICP code point for the primaries (BT.709 = 1, BT.2020 = 9, Display-P3 = 12).
fn primaries_cicp(p: Primaries) -> u8 {
    match p {
        Primaries::Bt2020 => 9,
        Primaries::DisplayP3 => 12,
        Primaries::Bt709 => 1,
    }
}

/// One pixel of an SDR-only format: 8-bit sRGB in BT.709, followed by its alpha when `alpha`.
fn sdr_bytes(img: &HdrImage, alpha: bool) -> Vec<u8> {
    let n = if alpha { 4 } else { 3 };
    let mut data = vec![0u8; img.w as usize * img.h as usize * n];
    for (px, o) in img.rgba16f.as_chunks::<4>().0.iter().zip(data.chunks_exact_mut(n)) {
        let v = encode_px(px, false, Some(img.primaries), 255.0);
        for c in 0..3 {
            o[c] = v[c] as u8;
        }
        if alpha {
            o[3] = alpha_code(px, 255.0) as u8;
        }
    }
    data
}

/// SDR-only formats the image crate writes: everything becomes 8-bit sRGB in BT.709. JPEG at
/// `quality`, since the image crate's own choice (75) visibly costs a photograph, with its notes;
/// BMP as it is.
fn sdr_via_image_crate(path: &Path, img: &HdrImage, ext: &str, quality: u8, notes: &Notes) -> Result<(), EncodeError> {
    use image::ImageEncoder;
    let buf = image::RgbImage::from_raw(img.w, img.h, sdr_bytes(img, false)).ok_or(EncodeError::Empty)?;
    let backend = |e: image::ImageError| EncodeError::Backend(e.to_string());
    if matches!(ext, "jpg" | "jpeg") {
        let mut out = Vec::new();
        let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality.clamp(1, 100));
        if let Some(exif) = notes.exif() {
            let _ = enc.set_exif_metadata(exif.to_vec());
        }
        enc.write_image(&buf, buf.width(), buf.height(), image::ExtendedColorType::Rgb8).map_err(backend)?;
        let out = crate::meta::with_jpeg_notes(out, notes.xmp(), notes.iptc);
        return std::fs::write(path, out).map_err(EncodeError::Io);
    }
    let format = image::ImageFormat::from_extension(ext).ok_or_else(|| EncodeError::Unsupported(ext.to_string()))?;
    buf.save_with_format(path, format).map_err(|e| EncodeError::Backend(e.to_string()))
}

/// WebP: lossy at `quality` through the system libwebp, as JPEG is, or without loss when asked
/// (or when built without libwebp, through the image crate). Lossless used to be the only way,
/// and a photograph came out several times the size of its JPEG.
fn webp(path: &Path, img: &HdrImage, quality: u8, lossless: bool, notes: &Notes) -> Result<(), EncodeError> {
    let alpha = has_alpha(img);
    let pixels = sdr_bytes(img, alpha);
    let riff = webp_bitstream(&pixels, img.w, img.h, alpha, quality, lossless)?;
    let out = webp_with_notes(riff, img.w, img.h, alpha, notes)?;
    std::fs::write(path, out).map_err(EncodeError::Io)
}

#[cfg(feature = "webp")]
fn webp_bitstream(pixels: &[u8], w: u32, h: u32, alpha: bool, quality: u8, lossless: bool) -> Result<Vec<u8>, EncodeError> {
    if w > crate::webp_sys::MAX_DIMENSION || h > crate::webp_sys::MAX_DIMENSION {
        return Err(EncodeError::Backend(format!("WebP is at most {0} x {0} pixels", crate::webp_sys::MAX_DIMENSION)));
    }
    crate::webp_sys::encode(pixels, w, h, alpha, quality, lossless).ok_or_else(|| EncodeError::Backend("libwebp could not encode the picture".into()))
}

#[cfg(not(feature = "webp"))]
fn webp_bitstream(pixels: &[u8], w: u32, h: u32, alpha: bool, _quality: u8, _lossless: bool) -> Result<Vec<u8>, EncodeError> {
    use image::ImageEncoder;
    let mut out = Vec::new();
    let color = if alpha { image::ExtendedColorType::Rgba8 } else { image::ExtendedColorType::Rgb8 };
    image::codecs::webp::WebPEncoder::new_lossless(&mut out).write_image(pixels, w, h, color).map_err(|e| EncodeError::Backend(e.to_string()))?;
    Ok(out)
}

/// `riff`, a WebP as an encoder wrote it, with the notes in chunks of their own. A WebP with
/// anything beside its picture needs the extended header (VP8X) first, saying what follows and
/// how large the canvas is; the picture's own chunks (ALPH, VP8, VP8L) keep their order.
fn webp_with_notes(riff: Vec<u8>, w: u32, h: u32, alpha: bool, notes: &Notes) -> Result<Vec<u8>, EncodeError> {
    let (exif, xmp) = (notes.exif(), notes.xmp());
    if exif.is_none() && xmp.is_none() {
        return Ok(riff);
    }
    let bad = || EncodeError::Backend("the WebP encoder wrote something that is not a WebP".into());
    if riff.len() < 12 || &riff[..4] != b"RIFF" || &riff[8..12] != b"WEBP" {
        return Err(bad());
    }
    let mut picture = Vec::new();
    let mut at = 12;
    while at + 8 <= riff.len() {
        let size = u32::from_le_bytes(riff[at + 4..at + 8].try_into().unwrap()) as usize;
        let end = (at + 8 + size + (size & 1)).min(riff.len());
        if !matches!(&riff[at..at + 4], b"VP8X" | b"EXIF" | b"XMP ") {
            picture.extend_from_slice(&riff[at..end]);
        }
        at = end;
    }
    if picture.is_empty() {
        return Err(bad());
    }
    let chunk = |out: &mut Vec<u8>, name: &[u8; 4], data: &[u8]| {
        out.extend_from_slice(name);
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(data);
        if data.len() % 2 == 1 {
            out.push(0);
        }
    };
    let flags = (if alpha { 0x10 } else { 0 }) | (if exif.is_some() { 0x08 } else { 0 }) | (if xmp.is_some() { 0x04 } else { 0 });
    let mut vp8x = vec![flags, 0, 0, 0];
    vp8x.extend_from_slice(&(w - 1).to_le_bytes()[..3]);
    vp8x.extend_from_slice(&(h - 1).to_le_bytes()[..3]);
    let mut body = b"WEBP".to_vec();
    chunk(&mut body, b"VP8X", &vp8x);
    body.extend_from_slice(&picture);
    if let Some(exif) = exif {
        chunk(&mut body, b"EXIF", exif);
    }
    if let Some(xmp) = xmp {
        chunk(&mut body, b"XMP ", xmp);
    }
    let mut out = b"RIFF".to_vec();
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend_from_slice(&body);
    Ok(out)
}

/// TIFF: 8-bit sRGB in BT.709, with an alpha channel when something can be seen through (stored
/// unassociated, as the pixels are), and the XMP and IPTC tags. Uncompressed, as before.
fn tiff(path: &Path, img: &HdrImage, notes: &Notes) -> Result<(), EncodeError> {
    use tiff::encoder::{colortype, TiffEncoder};
    use tiff::tags::{ExtraSamples, Tag};
    let backend = |e: tiff::TiffError| EncodeError::Backend(e.to_string());
    let alpha = has_alpha(img);
    let data = sdr_bytes(img, alpha);
    let mut out = std::io::Cursor::new(Vec::new());
    {
        let mut enc = TiffEncoder::new(&mut out).map_err(backend)?;
        let mut image = enc.new_image::<colortype::RGB8>(img.w, img.h).map_err(backend)?;
        if alpha {
            image.extra_samples(&[ExtraSamples::UnassociatedAlpha]).map_err(backend)?;
        }
        if let Some(xmp) = notes.xmp() {
            image.encoder().write_tag(Tag::Unknown(700), xmp).map_err(backend)?;
        }
        if let Some(iptc) = notes.iptc {
            image.encoder().write_tag(Tag::Unknown(33723), iptc).map_err(backend)?;
        }
        image.write_data(&data).map_err(backend)?;
    }
    std::fs::write(path, out.into_inner()).map_err(EncodeError::Io)
}

/// AVIF: 10-bit PQ for HDR, 8-bit sRGB otherwise, YUV 4:4:4 full range, with the image's own
/// primaries written into the file rather than converted away.
#[cfg(feature = "avif")]
fn avif(path: &Path, img: &HdrImage, quality: u8, notes: &Notes) -> Result<(), EncodeError> {
    use crate::avif_sys as sys;

    let depth = if img.hdr { 10 } else { 8 };
    let max = ((1u32 << depth) - 1) as f32;
    unsafe {
        let image = sys::avifImageCreate(img.w, img.h, depth, sys::avifPixelFormat_AVIF_PIXEL_FORMAT_YUV444);
        if image.is_null() {
            return Err(EncodeError::Backend("avifImageCreate failed".into()));
        }
        let _img_guard = Guard(Box::new(move || sys::avifImageDestroy(image)));
        match img.primaries {
            Primaries::Bt2020 => {
                (*image).colorPrimaries = sys::AVIF_COLOR_PRIMARIES_BT2020 as u16;
                (*image).matrixCoefficients = sys::AVIF_MATRIX_COEFFICIENTS_BT2020_NCL as u16;
            }
            Primaries::DisplayP3 => {
                (*image).colorPrimaries = sys::AVIF_COLOR_PRIMARIES_SMPTE432 as u16;
                (*image).matrixCoefficients = sys::AVIF_MATRIX_COEFFICIENTS_BT709 as u16;
            }
            Primaries::Bt709 => {
                (*image).colorPrimaries = sys::AVIF_COLOR_PRIMARIES_BT709 as u16;
                (*image).matrixCoefficients = sys::AVIF_MATRIX_COEFFICIENTS_BT709 as u16;
            }
        }
        (*image).transferCharacteristics = if img.hdr {
            sys::AVIF_TRANSFER_CHARACTERISTICS_PQ as u16
        } else {
            sys::AVIF_TRANSFER_CHARACTERISTICS_SRGB as u16
        };
        (*image).yuvRange = sys::avifRange_AVIF_RANGE_FULL;
        // How bright the picture gets, for whatever tone maps it to a dimmer screen. Without it,
        // that has to assume light up to PQ's 10,000 nits and dims everything to make room.
        if img.hdr {
            let (max_cll, max_fall) = light_levels(img);
            (*image).clli.maxCLL = max_cll;
            (*image).clli.maxPALL = max_fall;
        }

        let mut rgb: sys::avifRGBImage = std::mem::zeroed();
        sys::avifRGBImageSetDefaults(&mut rgb, image);
        let alpha = has_alpha(img);
        let n = if alpha { 4 } else { 3 };
        rgb.format = if alpha { sys::avifRGBFormat_AVIF_RGB_FORMAT_RGBA } else { sys::avifRGBFormat_AVIF_RGB_FORMAT_RGB };
        rgb.depth = depth;
        rgb.ignoreAlpha = if alpha { 0 } else { 1 };
        if sys::avifRGBImageAllocatePixels(&mut rgb) != sys::avifResult_AVIF_RESULT_OK {
            return Err(EncodeError::Backend("avifRGBImageAllocatePixels failed".into()));
        }
        for y in 0..img.h {
            let row = rgb.pixels.add(y as usize * rgb.rowBytes as usize);
            for x in 0..img.w {
                let s = ((y * img.w + x) * 4) as usize;
                let v = encode_px(&img.rgba16f[s..s + 4], img.hdr, None, max);
                let a = alpha_code(&img.rgba16f[s..s + 4], max);
                if depth > 8 {
                    let d = (row as *mut u16).add(x as usize * n);
                    for c in 0..3 {
                        *d.add(c) = v[c];
                    }
                    if alpha {
                        *d.add(3) = a;
                    }
                } else {
                    let d = row.add(x as usize * n);
                    for c in 0..3 {
                        *d.add(c) = v[c] as u8;
                    }
                    if alpha {
                        *d.add(3) = a as u8;
                    }
                }
            }
        }
        let r = sys::avifImageRGBToYUV(image, &rgb);
        sys::avifRGBImageFreePixels(&mut rgb);
        if r != sys::avifResult_AVIF_RESULT_OK {
            return Err(EncodeError::Backend(avif_err(r)));
        }

        if let Some(exif) = notes.exif() {
            let _ = sys::avifImageSetMetadataExif(image, exif.as_ptr(), exif.len());
        }
        if let Some(xmp) = notes.xmp() {
            let _ = sys::avifImageSetMetadataXMP(image, xmp.as_ptr(), xmp.len());
        }
        let enc = sys::avifEncoderCreate();
        if enc.is_null() {
            return Err(EncodeError::Backend("avifEncoderCreate failed".into()));
        }
        (*enc).quality = quality as i32;
        (*enc).speed = 6;
        let mut out: sys::avifRWData = std::mem::zeroed();
        let r = sys::avifEncoderWrite(enc, image, &mut out);
        sys::avifEncoderDestroy(enc);
        if r != sys::avifResult_AVIF_RESULT_OK {
            sys::avifRWDataFree(&mut out);
            return Err(EncodeError::Backend(avif_err(r)));
        }
        let bytes = std::slice::from_raw_parts(out.data, out.size);
        let written = std::fs::write(path, bytes);
        sys::avifRWDataFree(&mut out);
        written.map_err(EncodeError::Io)
    }
}

#[cfg(not(feature = "avif"))]
fn avif(_: &Path, _: &HdrImage, _: u8, _: &Notes) -> Result<(), EncodeError> {
    Err(EncodeError::Unsupported("avif".into()))
}

#[cfg(feature = "avif")]
fn avif_err(r: crate::avif_sys::avifResult) -> String {
    unsafe { std::ffi::CStr::from_ptr(crate::avif_sys::avifResultToString(r)).to_string_lossy().into_owned() }
}

/// Runs a closure on the way out, so an early return still frees the C object.
struct Guard(Box<dyn FnMut()>);

impl Drop for Guard {
    fn drop(&mut self) {
        (self.0)();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode::HdrKind;

    /// A gradient that reaches well past SDR white (1.0 = 203 nits), so a transfer curve that
    /// clips or mis-scales shows up immediately.
    fn sample(hdr: bool, primaries: Primaries) -> HdrImage {
        sample_with(hdr, primaries, false)
    }

    /// `grey` makes every pixel neutral, which is how a format that subsamples chroma gets
    /// tested on what we actually control: the transfer curve, the bit packing and the tagging.
    fn sample_with(hdr: bool, primaries: Primaries, grey: bool) -> HdrImage {
        let (w, h) = (64u32, 32u32);
        let mut px = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                let t = x as f32 / (w - 1) as f32;
                let peak = if hdr { 8.0 } else { 1.0 };
                let v = if grey {
                    [t * peak; 3]
                } else {
                    [t * peak, (1.0 - t) * peak, (y as f32 / (h - 1) as f32) * peak]
                };
                for c in v {
                    px.push(f16::from_f32(c));
                }
                px.push(f16::ONE);
            }
        }
        HdrImage { w, h, rgba16f: px, hdr, kind: if hdr { HdrKind::Pq } else { HdrKind::Sdr }, primaries, pages: 1 }
    }

    /// Compares in the space the file stores: PQ for HDR, sRGB for SDR. Linear differences are
    /// the wrong unit: one 10-bit PQ step near 1600 nits is a tenth of SDR white, which says
    /// nothing about whether the encoding is right. `codes` is the allowed error in quantization
    /// steps of `depth` bits.
    fn round_trip(ext: &str, hdr: bool, primaries: Primaries, quality: u8, depth: u32, codes: f32) {
        round_trip_with_mean(ext, hdr, primaries, quality, depth, codes, codes)
    }

    /// An EXIF block that says when it was taken, and on its side (Orientation 6).
    fn camera_exif() -> Vec<u8> {
        let mut t = b"II*\0".to_vec();
        t.extend_from_slice(&8u32.to_le_bytes());
        t.extend_from_slice(&2u16.to_le_bytes());
        // Orientation, SHORT 1, 6
        t.extend_from_slice(&0x0112u16.to_le_bytes());
        t.extend_from_slice(&3u16.to_le_bytes());
        t.extend_from_slice(&1u32.to_le_bytes());
        t.extend_from_slice(&6u16.to_le_bytes());
        t.extend_from_slice(&[0, 0]);
        // DateTime, ASCII 20, at offset 38
        t.extend_from_slice(&0x0132u16.to_le_bytes());
        t.extend_from_slice(&2u16.to_le_bytes());
        t.extend_from_slice(&20u32.to_le_bytes());
        t.extend_from_slice(&38u32.to_le_bytes());
        t.extend_from_slice(&0u32.to_le_bytes());
        t.extend_from_slice(b"2026:12:04 10:30:00\0");
        t
    }

    #[test]
    fn the_camera_notes_go_along_into_every_format_upright() {
        let dir = std::env::temp_dir().join(format!("vanta-hdr-exif-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let exif = camera_exif();
        for (ext, hdr) in [("jpg", false), ("png", false), ("webp", false), ("avif", false), ("jxl", false), ("heic", false), ("png", true), ("avif", true)] {
            let img = sample(hdr, Primaries::Bt709);
            let path = dir.join(format!("shot-{}.{ext}", if hdr { "hdr" } else { "sdr" }));
            encode_image_with_exif(&path, &img, Crop::default(), 0, 90, Some(&exif)).expect("encode");
            // What exiftool reads back: the date, and upright.
            let out = std::process::Command::new("exiftool").args(["-s3", "-ModifyDate", "-Orientation#"]).arg(&path).output();
            if let Some(out) = out.ok().filter(|o| o.status.success()) {
                let text = String::from_utf8_lossy(&out.stdout);
                assert!(text.contains("2026:12:04 10:30:00"), "{ext} (hdr {hdr}): the date was lost: {text:?}");
                assert!(text.lines().any(|l| l.trim() == "1"), "{ext} (hdr {hdr}): not upright: {text:?}");
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn what_can_be_seen_through_stays_so() {
        let dir = std::env::temp_dir().join(format!("vanta-hdr-alpha-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        // The left half clear, the right half solid.
        let half_clear = |hdr: bool| {
            let mut img = sample(hdr, if hdr { Primaries::Bt2020 } else { Primaries::Bt709 });
            for (i, px) in img.rgba16f.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let x = i as u32 % img.w;
                px[3] = f16::from_f32(if x < img.w / 2 { 0.0 } else { 1.0 });
            }
            img
        };
        // JPEG XL and TIFF used to be written as color alone, and a logo came out on a block.
        let formats = [("png", false), ("webp", false), ("avif", false), ("jxl", false), ("tif", false), ("png", true), ("avif", true), ("jxl", true)];
        for (ext, hdr) in formats {
            let path = dir.join(format!("logo-{hdr}.{ext}"));
            encode_image(&path, &half_clear(hdr), Crop::default(), 0, 90).expect("encode");
            let back = crate::decode_image(&path, 0, 0).expect("decode");
            assert_eq!(back.hdr, hdr, "{ext}");
            let at = |x: u32, y: u32| back.rgba16f[((y * back.w + x) * 4 + 3) as usize].to_f32();
            assert!(at(1, back.h / 2) < 0.05, "{ext} (hdr {hdr}): the clear half came back solid ({})", at(1, back.h / 2));
            assert!(at(back.w - 2, back.h / 2) > 0.95, "{ext} (hdr {hdr}): the solid half came back clear");
        }
        // An opaque picture is written without an alpha channel, as before.
        let opaque = sample(false, Primaries::Bt709);
        let path = dir.join("photo.png");
        encode_image(&path, &opaque, Crop::default(), 0, 90).expect("encode");
        let info = png::Decoder::new(std::io::BufReader::new(std::fs::File::open(&path).unwrap())).read_info().unwrap();
        assert_eq!(info.info().color_type, png::ColorType::Rgb);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_opaque_hdr_png_is_written_without_an_alpha_channel() {
        let dir = std::env::temp_dir().join(format!("vanta-hdr-hdr-alpha-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let header = |img: &HdrImage, name: &str| {
            let path = dir.join(name);
            encode_image(&path, img, Crop::default(), 0, 90).expect("encode");
            let reader = png::Decoder::new(std::io::BufReader::new(std::fs::File::open(&path).unwrap())).read_info().unwrap();
            (reader.info().color_type, reader.info().bit_depth)
        };
        let opaque = sample(true, Primaries::Bt2020);
        assert_eq!(header(&opaque, "opaque.png"), (png::ColorType::Rgb, png::BitDepth::Sixteen));
        let back = crate::decode_image(&dir.join("opaque.png"), 0, 0).expect("decode");
        assert_eq!((back.w, back.h, back.hdr), (opaque.w, opaque.h, true));
        let mut clear = sample(true, Primaries::Bt2020);
        clear.rgba16f[3] = f16::from_f32(0.25);
        assert_eq!(header(&clear, "clear.png"), (png::ColorType::Rgba, png::BitDepth::Sixteen), "what can be seen through keeps its alpha");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The light levels an AVIF's CLLI box holds, as libavif reads them back.
    #[cfg(feature = "avif")]
    fn read_clli(path: &Path) -> (u16, u16) {
        use crate::avif_sys as sys;
        let c_path = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).unwrap();
        unsafe {
            let dec = sys::avifDecoderCreate();
            assert!(!dec.is_null());
            let _dec_guard = Guard(Box::new(move || sys::avifDecoderDestroy(dec)));
            assert_eq!(sys::avifDecoderSetIOFile(dec, c_path.as_ptr()), sys::avifResult_AVIF_RESULT_OK);
            assert_eq!(sys::avifDecoderParse(dec), sys::avifResult_AVIF_RESULT_OK);
            let clli = (*(*dec).image).clli;
            (clli.maxCLL, clli.maxPALL)
        }
    }

    #[cfg(feature = "avif")]
    #[test]
    fn an_hdr_avif_says_how_bright_it_gets() {
        // Nits: one pixel at 1000 in red, and three at 100 in their brightest channel.
        let nits = [[1000.0, 50.0, 0.0], [100.0, 100.0, 100.0], [0.0, 0.0, 100.0], [100.0, 20.0, 20.0]];
        let rgba16f = nits.iter().flat_map(|c| c.map(|v: f32| f16::from_f32(v / 203.0)).into_iter().chain([f16::ONE])).collect();
        let img = HdrImage { w: 2, h: 2, rgba16f, hdr: true, kind: HdrKind::Pq, primaries: Primaries::Bt2020, pages: 1 };
        let path = std::env::temp_dir().join(format!("vanta-hdr-clli-{}.avif", std::process::id()));
        encode_image(&path, &img, Crop::default(), 0, 90).expect("encode");
        let (max_cll, max_fall) = read_clli(&path);
        let _ = std::fs::remove_file(&path);
        // Half floats land a hair to either side of a whole nit, and the box rounds up.
        assert!((1000..=1001).contains(&max_cll), "MaxCLL {max_cll}");
        assert!((325..=326).contains(&max_fall), "MaxFALL {max_fall}, the average of 1000, 100, 100 and 100");
        // An SDR picture says nothing about light levels.
        let sdr = sample(false, Primaries::Bt709);
        encode_image(&path, &sdr, Crop::default(), 0, 90).expect("encode");
        assert_eq!(read_clli(&path), (0, 0));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_jpeg_is_written_at_the_quality_asked_and_leaves_nothing_beside_it() {
        let img = sample(false, Primaries::Bt709);
        let dir = std::env::temp_dir().join(format!("vanta-hdr-jpeg-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let (hi, lo) = (dir.join("hi.jpg"), dir.join("lo.jpg"));
        encode_image(&hi, &img, Crop::default(), 0, 95).expect("encode");
        encode_image(&lo, &img, Crop::default(), 0, 30).expect("encode");
        let size = |p: &Path| std::fs::metadata(p).unwrap().len();
        assert!(size(&hi) > size(&lo), "quality reaches the encoder: {} vs {}", size(&hi), size(&lo));
        // Written over: the file is replaced whole, and no part file is left in the folder.
        encode_image(&hi, &img, Crop::default(), 0, 30).expect("encode");
        assert_eq!(size(&hi), size(&lo));
        let names: Vec<String> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        assert_eq!(names.len(), 2, "{names:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A photograph's worth of detail: a ramp with fine noise over it, which lossy coding has to
    /// spend on and lossless coding cannot squeeze.
    #[cfg(feature = "webp")]
    fn photo() -> HdrImage {
        let mut img = sample(false, Primaries::Bt709);
        let mut seed = 0x2545_f491u32;
        for v in img.rgba16f.as_chunks_mut::<4>().0.iter_mut().flat_map(|px| px[..3].iter_mut()) {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            *v = f16::from_f32((v.to_f32() + (seed % 64) as f32 / 1024.0).min(1.0));
        }
        img
    }

    /// The fourcc of a WebP's picture chunk: `VP8 ` for lossy, `VP8L` for lossless.
    #[cfg(feature = "webp")]
    fn webp_kind(path: &Path) -> String {
        let bytes = std::fs::read(path).unwrap();
        let at = bytes.windows(4).position(|w| w == b"VP8 " || w == b"VP8L").expect("a picture chunk");
        String::from_utf8_lossy(&bytes[at..at + 4]).into_owned()
    }

    #[cfg(feature = "webp")]
    #[test]
    fn webp_is_written_at_the_quality_asked_or_without_loss() {
        let dir = std::env::temp_dir().join(format!("vanta-hdr-webp-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let img = photo();
        let save = |name: &str, quality: u8, lossless: bool| {
            let path = dir.join(name);
            encode_image_with(&path, &img, Crop::default(), 0, &Options { quality, lossless, ..Options::default() }).expect("encode");
            (std::fs::metadata(&path).unwrap().len(), webp_kind(&path), path)
        };
        let (hi, hi_kind, hi_path) = save("hi.webp", 95, false);
        let (lo, lo_kind, _) = save("lo.webp", 30, false);
        let (exact, exact_kind, exact_path) = save("exact.webp", 92, true);
        assert_eq!((hi_kind.as_str(), lo_kind.as_str(), exact_kind.as_str()), ("VP8 ", "VP8 ", "VP8L"));
        assert!(hi > lo, "quality reaches libwebp: {hi} vs {lo}");
        assert!(exact > hi, "lossy is the smaller file: {hi} vs lossless {exact}");
        // Lossless gives back every code; lossy stays close on average.
        let codes = |path: &Path| {
            let back = crate::decode_image(path, 0, 0).expect("decode");
            let (mut worst, mut sum) = (0f32, 0f32);
            for (a, b) in img.rgba16f.as_chunks::<4>().0.iter().zip(back.rgba16f.as_chunks::<4>().0) {
                for c in 0..3 {
                    let d = (srgb_oetf(a[c].to_f32()) - srgb_oetf(b[c].to_f32())).abs() * 255.0;
                    worst = worst.max(d);
                    sum += d;
                }
            }
            (worst, sum / (img.w * img.h * 3) as f32)
        };
        assert!(codes(&exact_path).0 <= 1.0, "lossless WebP changed the picture: {:?}", codes(&exact_path));
        // Lossy WebP halves the color resolution, which noise in every channel is the worst case
        // for, so a few codes on average is the expected cost.
        assert!(codes(&hi_path).1 <= 5.0, "lossy WebP at 95 is far off: {:?}", codes(&hi_path));
        // Something seen through: lossy color with a lossless alpha channel beside it.
        let mut clear = photo();
        clear.rgba16f[3] = f16::ZERO;
        let path = dir.join("clear.webp");
        encode_image(&path, &clear, Crop::default(), 0, 92).expect("encode");
        assert_eq!(webp_kind(&path), "VP8 ");
        let back = crate::decode_image(&path, 0, 0).expect("decode");
        assert!(back.rgba16f[3].to_f32() < 0.05 && back.rgba16f[7].to_f32() > 0.95, "the alpha came back wrong");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An XMP packet with a title, on its side (Orientation 6) as the camera saw it.
    const XMP: &str = concat!(
        r#"<?xpacket begin="" id="W5M0MpCehiHzreSzNTczkc9d"?><x:xmpmeta xmlns:x="adobe:ns:meta/">"#,
        r#"<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description rdf:about="""#,
        r#" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:tiff="http://ns.adobe.com/tiff/1.0/" tiff:Orientation="6">"#,
        r#"<dc:title><rdf:Alt><rdf:li xml:lang="x-default">Vanta test</rdf:li></rdf:Alt></dc:title>"#,
        r#"</rdf:Description></rdf:RDF></x:xmpmeta><?xpacket end="w"?>"#,
    );

    /// IPTC records: the record version, and a caption.
    const IPTC: &[u8] = b"\x1c\x02\x00\x00\x02\x00\x04\x1c\x02\x78\x00\x0bA caption.!";

    #[test]
    fn xmp_and_iptc_go_along_where_the_format_has_room() {
        let dir = std::env::temp_dir().join(format!("vanta-hdr-notes-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let exif = camera_exif();
        let opts = Options { quality: 90, exif: Some(&exif), xmp: Some(XMP.as_bytes()), iptc: Some(IPTC), ..Options::default() };
        for ext in ["png", "jpg", "webp", "tif", "avif", "jxl", "heic"] {
            let path = dir.join(format!("noted.{ext}"));
            encode_image_with(&path, &sample(false, Primaries::Bt709), Crop::default(), 0, &opts).expect("encode");
            assert!(crate::decode_image(&path, 0, 0).is_ok(), "{ext}: the file no longer decodes");
            let iptc_fits = matches!(ext, "jpg" | "tif");
            // Read back the way the viewer reads a file it saves from, where the image crate can.
            if matches!(ext, "png" | "jpg" | "webp" | "tif") {
                let meta = crate::meta::read(&path);
                let xmp = String::from_utf8_lossy(meta.xmp.as_deref().unwrap_or_else(|| panic!("{ext}: no XMP"))).into_owned();
                assert!(xmp.contains("Vanta test"), "{ext}: {xmp}");
                assert!(xmp.contains(r#"tiff:Orientation="1""#), "{ext}: the XMP is not upright: {xmp}");
                assert_eq!(meta.iptc.as_deref(), iptc_fits.then_some(IPTC), "{ext}: IPTC");
            }
            // And by exiftool, where it is installed, for every format: the EXIF date as well.
            let out = std::process::Command::new("exiftool").args(["-s3", "-XMP-dc:Title", "-IPTC:Caption-Abstract", "-EXIF:ModifyDate"]).arg(&path).output();
            if let Some(out) = out.ok().filter(|o| o.status.success()) {
                let text = String::from_utf8_lossy(&out.stdout);
                assert!(text.contains("Vanta test"), "{ext}: exiftool finds no XMP title: {text:?}");
                assert_eq!(text.contains("A caption.!"), iptc_fits, "{ext}: exiftool on IPTC: {text:?}");
                // TIFF keeps no EXIF of its own here: its notes would have to be rebuilt as a
                // directory of the file itself.
                assert_eq!(text.contains("2026:12:04 10:30:00"), ext != "tif", "{ext}: the EXIF beside the rest: {text:?}");
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[allow(clippy::too_many_arguments)]
    fn round_trip_with_mean(ext: &str, hdr: bool, primaries: Primaries, quality: u8, depth: u32, codes: f32, mean_codes: f32) {
        round_trip_full(ext, hdr, primaries, quality, depth, codes, mean_codes, false)
    }

    #[allow(clippy::too_many_arguments)]
    fn round_trip_full(ext: &str, hdr: bool, primaries: Primaries, quality: u8, depth: u32, codes: f32, mean_codes: f32, grey: bool) {
        let img = sample_with(hdr, primaries, grey);
        let path = std::env::temp_dir().join(format!("vanta-hdr-roundtrip-{ext}-{}.{ext}", if hdr { "hdr" } else { "sdr" }));
        encode_image(&path, &img, Crop::default(), 0, quality).expect("encode");
        let back = crate::decode_image(&path, 0, 0).expect("decode");
        assert_eq!((back.w, back.h), (img.w, img.h), "{ext}: size");
        assert_eq!(back.hdr, hdr, "{ext}: hdr flag");
        if hdr {
            assert_eq!(back.primaries, primaries, "{ext}: primaries survived the file");
        }
        let encode = |v: f32| if hdr { pq_inverse(v * 203.0 / 10000.0) } else { srgb_oetf(v) };
        let step = 1.0 / ((1u32 << depth) - 1) as f32;
        let (mut worst, mut sum, mut n) = (0.0f32, 0.0f64, 0u64);
        for (a, b) in img.rgba16f.chunks_exact(4).zip(back.rgba16f.chunks_exact(4)) {
            for c in 0..3 {
                let d = (encode(a[c].to_f32()) - encode(b[c].to_f32())).abs();
                worst = worst.max(d);
                sum += d as f64;
                n += 1;
            }
        }
        let mean = (sum / n as f64) as f32;
        assert!(worst <= codes * step, "{ext}: worst error {:.2} codes of {depth}-bit, allowed {codes}", worst / step);
        assert!(mean <= mean_codes * step, "{ext}: mean error {:.2} codes of {depth}-bit, allowed {mean_codes}", mean / step);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn png_hdr_round_trip_keeps_pq_and_primaries() {
        round_trip("png", true, Primaries::Bt2020, 100, 16, 2.0);
    }

    #[test]
    fn png_sdr_round_trip() {
        round_trip("png", false, Primaries::Bt709, 100, 8, 1.0);
    }

    #[cfg(feature = "avif")]
    #[test]
    fn avif_hdr_round_trip_keeps_pq_and_primaries() {
        // Three codes rather than one: AVIF stores YUV, so the values are rounded on the way
        // in and again on the way back, with the chroma matrix in between.
        round_trip("avif", true, Primaries::Bt2020, 100, 10, 3.0);
    }

    #[cfg(feature = "jxl")]
    #[test]
    fn jxl_hdr_round_trip_keeps_pq_and_primaries() {
        round_trip("jxl", true, Primaries::Bt2020, 100, 16, 3.0);
    }

    #[cfg(feature = "heif")]
    #[test]
    fn heic_hdr_round_trip_keeps_pq_and_primaries() {
        // A neutral ramp: HEVC subsamples chroma, and measuring that would say more about x265
        // than about this encoder. On a real 4K photograph the peak lands within one percent of
        // the source.
        round_trip_full("heic", true, Primaries::Bt2020, 100, 10, 8.0, 3.0, true);
    }

    #[cfg(feature = "jxl")]
    #[test]
    fn jxl_sdr_round_trip() {
        round_trip("jxl", false, Primaries::Bt709, 100, 8, 2.0);
    }

    #[cfg(feature = "avif")]
    #[test]
    fn avif_sdr_round_trip() {
        round_trip("avif", false, Primaries::Bt709, 100, 8, 2.0);
    }

    #[test]
    fn crop_then_rotate_matches_the_viewer() {
        let img = sample(false, Primaries::Bt709);
        let c = Crop { x: 4, y: 2, w: 8, h: 6 };
        let r = crop_rotate(&img, c, 1);
        assert_eq!((r.w, r.h), (6, 8), "90 degrees swaps the axes");
        // Top-left of the crop lands top-right after one clockwise quadrant.
        let src = &img.rgba16f[(((2) * img.w + 4) * 4) as usize..][..3];
        let dst = &r.rgba16f[((r.w - 1) * 4) as usize..][..3];
        assert_eq!(src[0], dst[0]);
        assert_eq!(src[1], dst[1]);
    }

    #[test]
    fn refuses_hdr_into_formats_that_cannot_hold_it() {
        assert!(!can_encode_extension("jpg", true));
        assert!(can_encode_extension("jpg", false));
        assert!(can_encode_extension("avif", true));
        assert!(!can_encode_extension("gif", false));
    }
}

/// JXL keeps our own encoding rather than re-interpreting it: the basic info says 16-bit
/// (PQ) or 8-bit (sRGB) integers, the color encoding declares the transfer curve and the
/// image's native primaries, and `uses_original_profile` tells libjxl not to convert. Alpha, at
/// the depth of the color, only when something can be seen through.
#[cfg(feature = "jxl")]
fn jxl(path: &Path, img: &HdrImage, quality: u8, notes: &Notes) -> Result<(), EncodeError> {
    use jpegxl_sys::color::color_encoding::{JxlColorEncoding, JxlColorSpace, JxlPrimaries, JxlRenderingIntent, JxlTransferFunction, JxlWhitePoint};
    use jpegxl_sys::common::types::{JxlDataType, JxlEndianness, JxlPixelFormat};
    use jpegxl_sys::encoder::encode as jx;
    use jpegxl_sys::metadata::codestream_header::JxlBasicInfo;

    // libjxl judges quality with a metric built for display-referred images, so it spends far
    // too little on PQ highlights: at quality 92 a measured 1808-nit specular reflection came
    // back at 6788. 98 lands within two nits of the source for a fifth of the size of 100.
    let quality = if img.hdr { quality.max(98) } else { quality };
    let hdr = img.hdr;
    unsafe {
        let enc = jx::JxlEncoderCreate(std::ptr::null());
        if enc.is_null() {
            return Err(EncodeError::Backend("JxlEncoderCreate failed".into()));
        }
        let _guard = Guard(Box::new(move || jx::JxlEncoderDestroy(enc)));
        // Metadata goes in boxes, which only a container holds; asked for before anything else.
        if notes.exif.is_some() || notes.xmp.is_some() {
            jx::JxlEncoderUseContainer(enc, true.into());
            jx::JxlEncoderUseBoxes(enc);
        }

        // Filled by the library rather than zeroed: the struct holds enums with no zero
        // variant, so zeroing it is not a valid value of the type.
        let mut info = std::mem::MaybeUninit::<JxlBasicInfo>::uninit();
        jx::JxlEncoderInitBasicInfo(info.as_mut_ptr());
        let mut info = info.assume_init();
        info.xsize = img.w;
        info.ysize = img.h;
        let alpha = has_alpha(img);
        info.num_color_channels = 3;
        info.bits_per_sample = if hdr { 16 } else { 8 };
        // The first extra channel is the alpha one; libjxl describes it from these two fields.
        info.alpha_bits = if alpha { info.bits_per_sample } else { 0 };
        info.num_extra_channels = alpha as u32;
        info.exponent_bits_per_sample = 0;
        info.uses_original_profile = true.into();
        if jx::JxlEncoderSetBasicInfo(enc, &info) != jx::JxlEncoderStatus::Success {
            return Err(EncodeError::Backend("JxlEncoderSetBasicInfo failed".into()));
        }

        // Named primaries and transfer, so the xy coordinates and gamma below are unused.
        let color = JxlColorEncoding {
            color_space: JxlColorSpace::Rgb,
            white_point: JxlWhitePoint::D65,
            white_point_xy: [0.0, 0.0],
            primaries: match img.primaries {
                Primaries::Bt2020 => JxlPrimaries::Rec2100,
                Primaries::DisplayP3 => JxlPrimaries::P3,
                Primaries::Bt709 => JxlPrimaries::SRgb,
            },
            primaries_red_xy: [0.0, 0.0],
            primaries_green_xy: [0.0, 0.0],
            primaries_blue_xy: [0.0, 0.0],
            transfer_function: if hdr { JxlTransferFunction::PQ } else { JxlTransferFunction::SRGB },
            gamma: 0.0,
            rendering_intent: JxlRenderingIntent::Relative,
        };
        if jx::JxlEncoderSetColorEncoding(enc, &color) != jx::JxlEncoderStatus::Success {
            return Err(EncodeError::Backend("JxlEncoderSetColorEncoding failed".into()));
        }

        let fs = jx::JxlEncoderFrameSettingsCreate(enc, std::ptr::null());
        jx::JxlEncoderSetFrameDistance(fs, jx::JxlEncoderDistanceFromQuality(quality as f32));

        let max = if hdr { 65535.0 } else { 255.0 };
        let channels = if alpha { 4 } else { 3 };
        let bytes = if hdr { 2 } else { 1 };
        let mut pixels = vec![0u8; img.w as usize * img.h as usize * channels * bytes];
        for (px, o) in img.rgba16f.as_chunks::<4>().0.iter().zip(pixels.chunks_exact_mut(channels * bytes)) {
            let v = encode_px(px, hdr, None, max);
            let a = alpha_code(px, max);
            for (c, v) in v.into_iter().chain(alpha.then_some(a)).enumerate() {
                if hdr {
                    o[c * 2..c * 2 + 2].copy_from_slice(&v.to_ne_bytes());
                } else {
                    o[c] = v as u8;
                }
            }
        }
        let pf = JxlPixelFormat {
            num_channels: channels as u32,
            data_type: if hdr { JxlDataType::Uint16 } else { JxlDataType::Uint8 },
            endianness: JxlEndianness::Native,
            align: 0,
        };
        if jx::JxlEncoderAddImageFrame(fs, &pf, pixels.as_ptr().cast(), pixels.len()) != jx::JxlEncoderStatus::Success {
            return Err(EncodeError::Backend("JxlEncoderAddImageFrame failed".into()));
        }
        if let Some(exif) = notes.exif() {
            // The Exif box starts with the offset to the TIFF header within it: none here.
            let mut content = vec![0u8; 4];
            content.extend_from_slice(exif);
            let kind = jpegxl_sys::common::types::JxlBoxType(b"Exif".map(|b| b as std::ffi::c_char));
            let _ = jx::JxlEncoderAddBox(enc, &kind, content.as_ptr(), content.len(), false.into());
        }
        if let Some(xmp) = notes.xmp() {
            let kind = jpegxl_sys::common::types::JxlBoxType(b"xml ".map(|b| b as std::ffi::c_char));
            let _ = jx::JxlEncoderAddBox(enc, &kind, xmp.as_ptr(), xmp.len(), false.into());
        }
        jx::JxlEncoderCloseInput(enc);

        let mut out = vec![0u8; 1 << 20];
        let mut used = 0usize;
        loop {
            let mut next = out.as_mut_ptr().add(used);
            let mut avail = out.len() - used;
            let st = jx::JxlEncoderProcessOutput(enc, &mut next, &mut avail);
            used = out.len() - avail;
            match st {
                jx::JxlEncoderStatus::NeedMoreOutput => out.resize(out.len() * 2, 0),
                jx::JxlEncoderStatus::Success => break,
                _ => return Err(EncodeError::Backend("JXL encode failed".into())),
            }
        }
        out.truncate(used);
        std::fs::write(path, &out).map_err(EncodeError::Io)
    }
}

#[cfg(not(feature = "jxl"))]
fn jxl(_: &Path, _: &HdrImage, _: u8, _: &Notes) -> Result<(), EncodeError> {
    Err(EncodeError::Unsupported("jxl".into()))
}

/// HEIC through HEVC: 10-bit PQ or 8-bit sRGB interleaved, with an nclx profile stating the
/// primaries, transfer and matrix. The Rust wrapper can only set primaries, so the profile is
/// built against the library directly.
#[cfg(feature = "heif")]
fn heic(path: &Path, img: &HdrImage, quality: u8, notes: &Notes) -> Result<(), EncodeError> {
    use libheif_sys as lh;

    let hdr = img.hdr;
    let depth = if hdr { 10 } else { 8 };
    let max = ((1u32 << depth) - 1) as f32;
    let check = |e: lh::heif_error, what: &str| -> Result<(), EncodeError> {
        if e.code == lh::heif_error_code_heif_error_Ok {
            Ok(())
        } else {
            let msg = unsafe { std::ffi::CStr::from_ptr(e.message) }.to_string_lossy().into_owned();
            Err(EncodeError::Backend(format!("{what}: {msg}")))
        }
    };

    unsafe {
        let ctx = lh::heif_context_alloc();
        if ctx.is_null() {
            return Err(EncodeError::Backend("heif_context_alloc failed".into()));
        }
        let _ctx_guard = Guard(Box::new(move || lh::heif_context_free(ctx)));

        let mut encoder = std::ptr::null_mut();
        check(
            lh::heif_context_get_encoder_for_format(ctx, lh::heif_compression_format_heif_compression_HEVC, &mut encoder),
            "no HEVC encoder available",
        )?;
        let _enc_guard = Guard(Box::new(move || lh::heif_encoder_release(encoder)));
        lh::heif_encoder_set_lossy_quality(encoder, quality as i32);

        let chroma = if hdr {
            lh::heif_chroma_heif_chroma_interleaved_RRGGBB_LE
        } else {
            lh::heif_chroma_heif_chroma_interleaved_RGB
        };
        let mut image = std::ptr::null_mut();
        check(
            lh::heif_image_create(img.w as i32, img.h as i32, lh::heif_colorspace_heif_colorspace_RGB, chroma, &mut image),
            "heif_image_create",
        )?;
        let _img_guard = Guard(Box::new(move || lh::heif_image_release(image)));
        check(
            lh::heif_image_add_plane(image, lh::heif_channel_heif_channel_interleaved, img.w as i32, img.h as i32, depth as i32),
            "heif_image_add_plane",
        )?;

        let mut stride = 0i32;
        let plane = lh::heif_image_get_plane(image, lh::heif_channel_heif_channel_interleaved, &mut stride);
        if plane.is_null() {
            return Err(EncodeError::Backend("heif_image_get_plane returned nothing".into()));
        }
        for y in 0..img.h {
            let row = plane.add(y as usize * stride as usize);
            for x in 0..img.w {
                let s = ((y * img.w + x) * 4) as usize;
                let v = encode_px(&img.rgba16f[s..s + 4], hdr, None, max);
                if hdr {
                    let d = (row as *mut u16).add(x as usize * 3);
                    for c in 0..3 {
                        *d.add(c) = v[c];
                    }
                } else {
                    let d = row.add(x as usize * 3);
                    for c in 0..3 {
                        *d.add(c) = v[c] as u8;
                    }
                }
            }
        }

        let nclx = lh::heif_nclx_color_profile_alloc();
        if nclx.is_null() {
            return Err(EncodeError::Backend("heif_nclx_color_profile_alloc failed".into()));
        }
        let _nclx_guard = Guard(Box::new(move || lh::heif_nclx_color_profile_free(nclx)));
        (*nclx).color_primaries = match img.primaries {
            Primaries::Bt2020 => lh::heif_color_primaries_heif_color_primaries_ITU_R_BT_2020_2_and_2100_0,
            Primaries::DisplayP3 => lh::heif_color_primaries_heif_color_primaries_SMPTE_EG_432_1,
            Primaries::Bt709 => lh::heif_color_primaries_heif_color_primaries_ITU_R_BT_709_5,
        };
        (*nclx).transfer_characteristics = if hdr {
            lh::heif_transfer_characteristics_heif_transfer_characteristic_ITU_R_BT_2100_0_PQ
        } else {
            lh::heif_transfer_characteristics_heif_transfer_characteristic_IEC_61966_2_1
        };
        (*nclx).matrix_coefficients = match img.primaries {
            Primaries::Bt2020 => lh::heif_matrix_coefficients_heif_matrix_coefficients_ITU_R_BT_2020_2_non_constant_luminance,
            _ => lh::heif_matrix_coefficients_heif_matrix_coefficients_ITU_R_BT_709_5,
        };
        (*nclx).full_range_flag = 1;
        check(lh::heif_image_set_nclx_color_profile(image, nclx), "heif_image_set_nclx_color_profile")?;

        let opts = lh::heif_encoding_options_alloc();
        if opts.is_null() {
            return Err(EncodeError::Backend("heif_encoding_options_alloc failed".into()));
        }
        let _opt_guard = Guard(Box::new(move || lh::heif_encoding_options_free(opts)));
        (*opts).output_nclx_profile = nclx;

        let mut handle = std::ptr::null_mut();
        check(lh::heif_context_encode_image(ctx, image, encoder, opts, &mut handle), "encode")?;
        if !handle.is_null() {
            if let Some(exif) = notes.exif() {
                let _ = lh::heif_context_add_exif_metadata(ctx, handle, exif.as_ptr().cast(), exif.len() as i32);
            }
            if let Some(xmp) = notes.xmp() {
                let _ = lh::heif_context_add_XMP_metadata(ctx, handle, xmp.as_ptr().cast(), xmp.len() as i32);
            }
            lh::heif_image_handle_release(handle);
        }
        let cpath = std::ffi::CString::new(path.to_string_lossy().as_bytes()).map_err(|_| EncodeError::Backend("path".into()))?;
        check(lh::heif_context_write_to_file(ctx, cpath.as_ptr()), "write")
    }
}

#[cfg(not(feature = "heif"))]
fn heic(_: &Path, _: &HdrImage, _: u8, _: &Notes) -> Result<(), EncodeError> {
    Err(EncodeError::Unsupported("heic".into()))
}
