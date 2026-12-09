//! What a picture or video says about its colors, read from its header without decoding a pixel:
//! for a file manager that marks HDR files and shows their color space in a column.
//!
//! The answers follow the decoders' own rules (CICP or nclx first, an ICC profile winning where it
//! names more than sRGB, JPEG XL's named encoding before its profile), so a file the column calls
//! PQ is a file the preview shows as PQ.

use crate::color::{tf_from_icc, Primaries, Tf};
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// A file's color, as its header declares it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ColorInfo {
    pub tf: Tf,
    /// `None` for a profile the pipeline knows only by converting through it (Adobe RGB, ProPhoto).
    pub primaries: Option<Primaries>,
    /// An SDR picture with a gain map beside it, which an HDR screen shows brighter (Ultra HDR
    /// JPEG, ISO 21496-1 in AVIF, HEIC and JPEG XL, Apple's HEIC).
    pub gain_map: bool,
    /// The brightest the content gets in nits, from MaxCLL, else the mastering display's peak,
    /// else JPEG XL's intensity target, when the file says.
    pub max_nits: Option<f32>,
}

impl ColorInfo {
    fn sdr(primaries: Option<Primaries>) -> Self {
        Self { tf: Tf::Srgb, primaries, gain_map: false, max_nits: None }
    }

    /// Brighter than SDR white can be: PQ, HLG, scene-linear float, or a gain map.
    pub fn is_hdr(&self) -> bool {
        self.tf != Tf::Srgb || self.gain_map
    }
}

/// The color of the picture or video at `path`, from its header. `None` when the file is not
/// one this crate reads, or says nothing that can be read.
pub fn color_info(path: &Path) -> Option<ColorInfo> {
    let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let ext = resolved.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    let mut head = [0u8; 32];
    let n = std::fs::File::open(&resolved).ok()?.read(&mut head).ok()?;
    let head = &head[..n];
    if head.starts_with(b"\x89PNG\r\n\x1a\n") {
        return png(&resolved);
    }
    if head.starts_with(&[0xFF, 0x0A]) || head.starts_with(JXL_CONTAINER) {
        return jxl(&resolved);
    }
    if head.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return jpeg(&resolved);
    }
    // An ftyp box is a still picture (AVIF, HEIC) or a movie (MP4, MOV): its brand says which.
    if n >= 12 && &head[4..8] == b"ftyp" && still_brand(&head[8..12]) {
        return isobmff(&resolved);
    }
    if super::VIDEO_EXTS.contains(&ext.as_str()) || (n >= 12 && &head[4..8] == b"ftyp") || head.starts_with(b"\x1aE\xdf\xa3") {
        return video(&resolved);
    }
    // RAW files go through the camera's own pipeline, which says nothing about HDR.
    if super::raw_ext(&ext) {
        return None;
    }
    generic(&resolved)
}

const JXL_CONTAINER: &[u8] = b"\0\0\0\x0CJXL \r\n\x87\n";

fn still_brand(brand: &[u8]) -> bool {
    ["avi", "hei", "hev", "mif", "msf"].iter().any(|b| brand.starts_with(b.as_bytes()))
}

/// The transfer function and primaries a CICP pair (ITU-T H.273) names, as the decoders read it.
fn from_cicp(primaries: u16, transfer: u16) -> (Tf, Primaries) {
    let tf = match transfer {
        16 => Tf::Pq,
        18 => Tf::Hlg,
        8 => Tf::Linear,
        _ => Tf::Srgb,
    };
    let prim = match primaries {
        9 => Primaries::Bt2020,
        11 | 12 => Primaries::DisplayP3,
        _ => Primaries::Bt709,
    };
    (tf, prim)
}

/// Nits from a count of 0.0001 cd/m^2, the unit of mastering metadata; nothing for zero, which
/// means "not known".
fn ten_thousandths(v: u32) -> Option<f32> {
    (v > 0).then(|| v as f32 / 10000.0)
}

/// MaxCLL when it is given, otherwise the mastering display's peak.
fn brightest(max_cll: Option<f32>, mastering: Option<f32>) -> Option<f32> {
    max_cll.filter(|v| *v > 0.0).or(mastering.filter(|v| *v > 0.0))
}

fn be16(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

fn be32(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

/// No chunk or box read here is anywhere near this; a larger one is a broken file, not worth
/// the memory.
const MAX_PIECE: u64 = 32 << 20;

// --- PNG ---

/// cICP, else iCCP, as the PNG decoder takes them, and cLLi and mDCV for the brightness. Walks
/// the chunks before the first IDAT, seeking past what is not wanted.
fn png(path: &Path) -> Option<ColorInfo> {
    let mut f = std::io::BufReader::new(std::fs::File::open(path).ok()?);
    f.seek(SeekFrom::Start(8)).ok()?;
    let (mut cicp, mut icc, mut cll, mut mdcv) = (None, None, None, None);
    loop {
        let mut hdr = [0u8; 8];
        if f.read_exact(&mut hdr).is_err() {
            break;
        }
        let len = u32::from_be_bytes(hdr[..4].try_into().ok()?) as u64;
        let kind: [u8; 4] = hdr[4..8].try_into().ok()?;
        if &kind == b"IDAT" || &kind == b"IEND" || len > MAX_PIECE {
            break;
        }
        if matches!(&kind, b"cICP" | b"iCCP" | b"cLLi" | b"mDCV") {
            let mut data = vec![0u8; len as usize];
            f.read_exact(&mut data).ok()?;
            f.seek_relative(4).ok()?;
            match &kind {
                b"cICP" if data.len() >= 2 => cicp = Some(from_cicp(data[0] as u16, data[1] as u16)),
                b"iCCP" => icc = inflate_iccp(&data),
                b"cLLi" => cll = be32(&data, 0).and_then(ten_thousandths),
                _ => mdcv = be32(&data, 16).and_then(ten_thousandths),
            }
        } else {
            f.seek_relative(len as i64 + 4).ok()?;
        }
    }
    let mut info = ColorInfo::sdr(Some(Primaries::Bt709));
    if let Some((tf, p)) = cicp {
        (info.tf, info.primaries) = (tf, Some(p));
    } else if let Some((tf, p)) = icc.as_deref().and_then(tf_from_icc) {
        info.tf = tf;
        if p.is_some() {
            info.primaries = p;
        }
    }
    info.max_nits = brightest(cll, mdcv);
    Some(info)
}

/// The profile in an iCCP chunk: a name, a zero, the compression method, then zlib.
fn inflate_iccp(data: &[u8]) -> Option<Vec<u8>> {
    let nul = data.iter().position(|b| *b == 0)?;
    let mut out = Vec::new();
    flate2::read::ZlibDecoder::new(data.get(nul + 2..)?).take(MAX_PIECE).read_to_end(&mut out).ok()?;
    Some(out)
}

// --- AVIF and HEIC ---

/// One ISOBMFF box: its type and where its contents lie in `data`.
struct Bx<'a> {
    kind: [u8; 4],
    body: &'a [u8],
}

/// The boxes laid one after another in `data`.
fn boxes(mut data: &[u8]) -> impl Iterator<Item = Bx<'_>> {
    std::iter::from_fn(move || {
        let size = be32(data, 0)? as u64;
        let kind: [u8; 4] = data.get(4..8)?.try_into().ok()?;
        let (head, size) = match size {
            0 => (8, data.len() as u64),
            1 => (16, u64::from_be_bytes(data.get(8..16)?.try_into().ok()?)),
            s => (8, s),
        };
        let size = usize::try_from(size).ok().filter(|s| *s >= head && *s <= data.len())?;
        let body = &data[head..size];
        data = &data[size..];
        Some(Bx { kind, body })
    })
}

/// The top-level `meta` box of the file at `path`, found by seeking from box to box, so the
/// picture data (`mdat`) is never read, wherever in the file it sits.
fn top_level_meta(path: &Path) -> Option<Vec<u8>> {
    let mut f = std::fs::File::open(path).ok()?;
    let end = f.metadata().ok()?.len();
    let mut at = 0u64;
    while at + 8 <= end {
        let mut hdr = [0u8; 16];
        f.seek(SeekFrom::Start(at)).ok()?;
        f.read_exact(&mut hdr[..8]).ok()?;
        let size = u32::from_be_bytes(hdr[..4].try_into().ok()?) as u64;
        let (head, size) = match size {
            0 => (8, end - at),
            1 => {
                f.read_exact(&mut hdr[8..16]).ok()?;
                (16, u64::from_be_bytes(hdr[8..16].try_into().ok()?))
            }
            s => (8, s),
        };
        if size < head {
            return None;
        }
        if &hdr[4..8] == b"meta" {
            if size - head > MAX_PIECE {
                return None;
            }
            let mut body = vec![0u8; (size - head) as usize];
            f.read_exact(&mut body).ok()?;
            return Some(body);
        }
        at += size;
    }
    None
}

fn isobmff(path: &Path) -> Option<ColorInfo> {
    heif_meta(&top_level_meta(path)?)
}

/// The primary item's color from a HEIF `meta` box (AVIF and HEIC alike): its `colr` boxes,
/// nclx first and a profile winning where it names more than sRGB, as the decoders take them,
/// with its `clli` and `mdcv`; and whether a gain map item is there.
fn heif_meta(meta: &[u8]) -> Option<ColorInfo> {
    // meta is a full box: version and flags first.
    let meta = meta.get(4..)?;
    let mut primary = None;
    let mut gain_map = false;
    let mut props: Vec<Bx> = Vec::new();
    let mut assoc: Vec<(u32, Vec<u16>)> = Vec::new();
    for b in boxes(meta) {
        match &b.kind {
            b"pitm" => primary = if b.body.first() == Some(&0) { be16(b.body, 4).map(u32::from) } else { be32(b.body, 4) },
            b"iinf" => gain_map |= item_types(b.body).any(|t| &t == b"tmap"),
            b"iprp" => {
                for c in boxes(b.body) {
                    match &c.kind {
                        b"ipco" => props.extend(boxes(c.body)),
                        b"ipma" => assoc.extend(ipma(c.body)),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    // Apple's HEIC keeps its gain map as an auxiliary picture named by this URN.
    gain_map |= find(meta, b"urn:com:apple:photo:2020:aux:hdrgainmap");
    let primary = primary?;
    let mine: Vec<&Bx> = match assoc.iter().find(|(id, _)| *id == primary) {
        Some((_, idx)) => idx.iter().filter_map(|&i| props.get((i as usize).checked_sub(1)?)).collect(),
        // Without associations, the properties are taken as the primary's.
        None => props.iter().collect(),
    };
    let mut info = ColorInfo::sdr(Some(Primaries::Bt709));
    info.gain_map = gain_map;
    let colr = |want: &[u8; 4]| mine.iter().find(|p| &p.kind == b"colr" && p.body.get(..4) == Some(want)).map(|p| &p.body[4..]);
    if let Some(nclx) = colr(b"nclx") {
        let (tf, p) = from_cicp(be16(nclx, 0)?, be16(nclx, 2)?);
        (info.tf, info.primaries) = (tf, Some(p));
    }
    if let Some((tf, p)) = colr(b"prof").or_else(|| colr(b"rICC")).and_then(tf_from_icc) {
        if tf != Tf::Srgb {
            info.tf = tf;
        }
        if p.is_some() {
            info.primaries = p;
        }
    }
    let cll = mine.iter().find(|p| &p.kind == b"clli").and_then(|p| be16(p.body, 0)).filter(|v| *v > 0).map(f32::from);
    let mdcv = mine.iter().find(|p| &p.kind == b"mdcv").and_then(|p| be32(p.body, 16)).and_then(ten_thousandths);
    info.max_nits = brightest(cll, mdcv);
    Some(info)
}

/// The item types an `iinf` box lists (`av01`, `grid`, `tmap` ...), from its `infe` entries of
/// version 2 and up, the ones that name a type.
fn item_types(iinf: &[u8]) -> impl Iterator<Item = [u8; 4]> + '_ {
    let skip = if iinf.first() == Some(&0) { 6 } else { 8 };
    boxes(iinf.get(skip..).unwrap_or_default()).filter(|b| &b.kind == b"infe").filter_map(|b| {
        let at = match b.body.first()? {
            2 => 4 + 2 + 2,
            3 => 4 + 4 + 2,
            _ => return None,
        };
        b.body.get(at..at + 4)?.try_into().ok()
    })
}

/// Each item's properties from an `ipma` box, as 1-based indices into `ipco`.
fn ipma(body: &[u8]) -> Vec<(u32, Vec<u16>)> {
    let (Some(&version), Some(&flags)) = (body.first(), body.get(3)) else { return Vec::new() };
    let wide_index = flags & 1 != 0;
    let mut out = Vec::new();
    let Some(count) = be32(body, 4) else { return out };
    let mut at = 8;
    for _ in 0..count {
        let id = if version < 1 {
            let Some(v) = be16(body, at) else { break };
            at += 2;
            v as u32
        } else {
            let Some(v) = be32(body, at) else { break };
            at += 4;
            v
        };
        let Some(&n) = body.get(at) else { break };
        at += 1;
        let mut idx = Vec::with_capacity(n as usize);
        for _ in 0..n {
            // The top bit says "essential"; the rest is the index.
            if wide_index {
                let Some(v) = be16(body, at) else { break };
                idx.push(v & 0x7FFF);
                at += 2;
            } else {
                let Some(&v) = body.get(at) else { break };
                idx.push((v & 0x7F) as u16);
                at += 1;
            }
        }
        out.push((id, idx));
    }
    out
}

fn find(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

// --- JPEG ---

/// The application segments before the picture data: an embedded profile (for Display P3
/// photos), and the XMP or ISO 21496-1 marker that says a gain map follows the picture.
fn jpeg(path: &Path) -> Option<ColorInfo> {
    let mut f = std::io::BufReader::new(std::fs::File::open(path).ok()?);
    f.seek(SeekFrom::Start(2)).ok()?;
    let mut icc_parts: Vec<(u8, Vec<u8>)> = Vec::new();
    let mut gain_map = false;
    loop {
        let mut m = [0u8; 2];
        if f.read_exact(&mut m).is_err() || m[0] != 0xFF {
            break;
        }
        // Fill bytes, and markers without a length.
        if m[1] == 0xFF || m[1] == 0x01 || (0xD0..=0xD7).contains(&m[1]) {
            continue;
        }
        // Start of scan: the picture data begins.
        if m[1] == 0xDA || m[1] == 0xD9 {
            break;
        }
        let mut len = [0u8; 2];
        f.read_exact(&mut len).ok()?;
        let len = u16::from_be_bytes(len).saturating_sub(2) as usize;
        if m[1] == 0xE1 || m[1] == 0xE2 {
            let mut data = vec![0u8; len];
            f.read_exact(&mut data).ok()?;
            if m[1] == 0xE1 && data.starts_with(b"http://ns.adobe.com/xap/1.0/\0") {
                gain_map |= find(&data, b"hdrgm:") || find(&data, b"http://ns.adobe.com/hdr-gain-map/");
            } else if m[1] == 0xE2 && data.starts_with(b"urn:iso:std:iso:ts:21496:-1") {
                gain_map = true;
            } else if m[1] == 0xE2 && data.starts_with(b"ICC_PROFILE\0") && data.len() > 14 {
                icc_parts.push((data[12], data[14..].to_vec()));
            }
        } else {
            f.seek_relative(len as i64).ok()?;
        }
    }
    icc_parts.sort_by_key(|(seq, _)| *seq);
    let icc: Vec<u8> = icc_parts.into_iter().flat_map(|(_, d)| d).collect();
    let mut info = from_embedded(&icc);
    info.gain_map = gain_map;
    Some(info)
}

/// An ordinary picture's color from its embedded profile, as the generic decoder reads it.
fn from_embedded(icc: &[u8]) -> ColorInfo {
    use crate::color::Embedded;
    match if icc.is_empty() { Embedded::Srgb } else { crate::color::embedded(icc) } {
        Embedded::Srgb => ColorInfo::sdr(Some(Primaries::Bt709)),
        Embedded::Known(tf, p) => ColorInfo { tf, primaries: Some(p), gain_map: false, max_nits: None },
        Embedded::Other => ColorInfo::sdr(None),
    }
}

/// WebP, TIFF, EXR, Radiance and the rest the `image` crate reads: EXR and Radiance are
/// scene-linear, the others go by their profile.
fn generic(path: &Path) -> Option<ColorInfo> {
    use image::ImageDecoder;
    let reader = image::ImageReader::open(path).ok()?.with_guessed_format().ok()?;
    match reader.format()? {
        image::ImageFormat::OpenExr | image::ImageFormat::Hdr => {
            return Some(ColorInfo { tf: Tf::Linear, primaries: Some(Primaries::Bt709), gain_map: false, max_nits: None });
        }
        _ => {}
    }
    let mut decoder = reader.into_decoder().ok()?;
    let icc = decoder.icc_profile().ok().flatten().unwrap_or_default();
    Some(from_embedded(&icc))
}

// --- JPEG XL ---

#[cfg(feature = "jxl")]
fn jxl(path: &Path) -> Option<ColorInfo> {
    // The header sits at the start; a container may put Exif or XMP first, so a generous piece
    // is read, and the whole file only when that was not enough.
    let mut f = std::fs::File::open(path).ok()?;
    let mut bytes = Vec::new();
    (&mut f).take(256 << 10).read_to_end(&mut bytes).ok()?;
    let header = match super::jxl::header(&bytes) {
        Some(h) => h,
        None => {
            f.read_to_end(&mut bytes).ok()?;
            super::jxl::header(&bytes)?
        }
    };
    let (mut tf, mut primaries) = header.named.unwrap_or((Tf::Srgb, Primaries::Bt709));
    if tf == Tf::Srgb {
        if let Some((itf, ip)) = header.icc.as_deref().and_then(tf_from_icc) {
            tf = itf;
            primaries = ip.unwrap_or(primaries);
        }
    }
    // libjxl puts 10000 nits on every PQ picture whose encoder said nothing, which tells nothing.
    let max_nits = (tf != Tf::Srgb && header.intensity_target > 0.0 && header.intensity_target < 10000.0).then_some(header.intensity_target);
    let gain_map = bytes.starts_with(JXL_CONTAINER) && boxes(&bytes).any(|b| &b.kind == b"jhgm");
    Some(ColorInfo { tf, primaries: Some(primaries), gain_map, max_nits })
}

#[cfg(not(feature = "jxl"))]
fn jxl(_: &Path) -> Option<ColorInfo> {
    None
}

// --- video ---

#[cfg(feature = "video")]
fn video(path: &Path) -> Option<ColorInfo> {
    super::video::color_info(path)
}

#[cfg(not(feature = "video"))]
fn video(_: &Path) -> Option<ColorInfo> {
    None
}

/// For the video decoder: the stream's CICP pair and brightness metadata as one `ColorInfo`.
#[cfg(feature = "video")]
pub(super) fn from_stream(primaries: u16, transfer: u16, max_cll: Option<f32>, mastering: Option<f32>) -> ColorInfo {
    let (tf, p) = from_cicp(primaries, transfer);
    // A video's light levels are only worth saying for HDR; an SDR stream carrying them is rare and odd.
    let max_nits = if tf == Tf::Srgb { None } else { brightest(max_cll, mastering) };
    ColorInfo { tf, primaries: Some(p), gain_map: false, max_nits }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bx(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut v = ((body.len() + 8) as u32).to_be_bytes().to_vec();
        v.extend_from_slice(kind);
        v.extend_from_slice(body);
        v
    }

    fn full(version: u8, flags: u8, rest: &[u8]) -> Vec<u8> {
        let mut v = vec![version, 0, 0, flags];
        v.extend_from_slice(rest);
        v
    }

    /// A HEIF `meta` with two items: 1 the primary, 2 a gain map (`tmap`) carrying its own PQ
    /// colr, and properties given out by `ipma` so only the primary's count.
    fn meta(with_tmap: bool) -> Vec<u8> {
        let pitm = bx(b"pitm", &full(0, 0, &1u16.to_be_bytes()));
        let infe = |id: u16, kind: &[u8; 4]| bx(b"infe", &full(2, 0, &[&id.to_be_bytes()[..], &[0, 0], kind].concat()));
        let mut items = infe(1, b"av01");
        if with_tmap {
            items.extend(infe(2, b"tmap"));
        }
        let iinf = bx(b"iinf", &full(0, 0, &[&(1 + with_tmap as u16).to_be_bytes()[..], &items].concat()));
        // 1: nclx BT.709 sRGB, 2: nclx BT.2020 PQ, 3: clli 1000, 4: mdcv peak 4000.
        let nclx = |p: u16, t: u16| bx(b"colr", &[&b"nclx"[..], &p.to_be_bytes(), &t.to_be_bytes(), &[0, 1, 0x80]].concat());
        let clli = bx(b"clli", &[&1000u16.to_be_bytes()[..], &400u16.to_be_bytes()].concat());
        let mut mdcv_body = vec![0u8; 16];
        mdcv_body.extend_from_slice(&40_000_000u32.to_be_bytes());
        mdcv_body.extend_from_slice(&50u32.to_be_bytes());
        let mdcv = bx(b"mdcv", &mdcv_body);
        let ipco = bx(b"ipco", &[nclx(1, 13), nclx(9, 16), clli, mdcv].concat());
        // Item 1: properties 1 (essential); item 2: 2, 3 and 4.
        let ipma_body = full(0, 0, &[&2u32.to_be_bytes()[..], &1u16.to_be_bytes(), &[1, 0x81], &2u16.to_be_bytes(), &[3, 2, 3, 4]].concat());
        let iprp = bx(b"iprp", &[ipco, bx(b"ipma", &ipma_body)].concat());
        full(0, 0, &[pitm, iinf, iprp].concat())
    }

    #[test]
    fn the_primary_item_s_color_counts_and_a_tmap_item_is_a_gain_map() {
        let info = heif_meta(&meta(true)).unwrap();
        assert_eq!(info, ColorInfo { tf: Tf::Srgb, primaries: Some(Primaries::Bt709), gain_map: true, max_nits: None });
        assert!(info.is_hdr());
        assert!(!heif_meta(&meta(false)).unwrap().is_hdr());
    }

    #[test]
    fn a_pq_heif_with_light_levels() {
        // One item, every property its own: PQ BT.2020, MaxCLL 1000 before the mastering peak.
        let pitm = bx(b"pitm", &full(0, 0, &7u16.to_be_bytes()));
        let nclx = bx(b"colr", &[&b"nclx"[..], &9u16.to_be_bytes(), &16u16.to_be_bytes(), &[0, 9, 0x80]].concat());
        let clli = bx(b"clli", &[&1000u16.to_be_bytes()[..], &400u16.to_be_bytes()].concat());
        let ipco = bx(b"ipco", &[nclx, clli].concat());
        let ipma_body = full(0, 0, &[&1u32.to_be_bytes()[..], &7u16.to_be_bytes(), &[2, 0x81, 0x02]].concat());
        let meta = full(0, 0, &[pitm, bx(b"iprp", &[ipco, bx(b"ipma", &ipma_body)].concat())].concat());
        let info = heif_meta(&meta).unwrap();
        assert_eq!((info.tf, info.primaries, info.max_nits), (Tf::Pq, Some(Primaries::Bt2020), Some(1000.0)));
    }

    fn temp(name: &str, bytes: &[u8]) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("vanta-hdr-colorinfo-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join(name);
        std::fs::write(&p, bytes).unwrap();
        p
    }

    fn chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let mut v = (data.len() as u32).to_be_bytes().to_vec();
        v.extend_from_slice(kind);
        v.extend_from_slice(data);
        v.extend_from_slice(&[0, 0, 0, 0]);
        v
    }

    #[test]
    fn a_png_s_cicp_and_light_level_chunks() {
        let mut b = b"\x89PNG\r\n\x1a\n".to_vec();
        b.extend(chunk(b"IHDR", &[0; 13]));
        b.extend(chunk(b"cICP", &[9, 18, 0, 1]));
        b.extend(chunk(b"cLLi", &[&6_000_000u32.to_be_bytes()[..], &[0; 4]].concat()));
        b.extend(chunk(b"IDAT", &[0; 4]));
        // After IDAT nothing counts.
        b.extend(chunk(b"cICP", &[1, 13, 0, 1]));
        let info = color_info(&temp("hlg.png", &b)).unwrap();
        assert_eq!((info.tf, info.primaries, info.max_nits), (Tf::Hlg, Some(Primaries::Bt2020), Some(600.0)));
        let mut plain = b"\x89PNG\r\n\x1a\n".to_vec();
        plain.extend(chunk(b"IHDR", &[0; 13]));
        plain.extend(chunk(b"IDAT", &[0; 4]));
        assert_eq!(color_info(&temp("plain.png", &plain)), Some(ColorInfo::sdr(Some(Primaries::Bt709))));
    }

    #[test]
    fn an_ultra_hdr_jpeg_says_so_in_its_xmp() {
        let xmp = b"http://ns.adobe.com/xap/1.0/\0<x:xmpmeta><rdf:Description hdrgm:Version=\"1.0\"/></x:xmpmeta>";
        let mut b = vec![0xFF, 0xD8, 0xFF, 0xE1];
        b.extend_from_slice(&((xmp.len() + 2) as u16).to_be_bytes());
        b.extend_from_slice(xmp);
        b.extend_from_slice(&[0xFF, 0xDA, 0, 2]);
        let info = color_info(&temp("ultra.jpg", &b)).unwrap();
        assert!(info.gain_map && info.tf == Tf::Srgb && info.is_hdr());
        let plain = [0xFF, 0xD8, 0xFF, 0xDA, 0, 2];
        assert!(!color_info(&temp("plain.jpg", &plain)).unwrap().is_hdr());
    }

    #[test]
    fn exr_is_scene_linear() {
        let img = image::Rgba32FImage::from_pixel(2, 2, image::Rgba([4.0, 2.0, 1.0, 1.0]));
        let p = std::env::temp_dir().join(format!("vanta-hdr-colorinfo-{}.exr", std::process::id()));
        img.save(&p).unwrap();
        assert_eq!(color_info(&p).map(|i| i.tf), Some(Tf::Linear));
        let _ = std::fs::remove_file(&p);
    }
}
