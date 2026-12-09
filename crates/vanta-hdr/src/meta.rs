//! The notes a picture carries beside its pixels, read from the file it came from so a save can
//! carry them into the new one: EXIF (see [`crate::exif`]), XMP (the description, keywords,
//! rating and edit history a photo program writes) and IPTC (the caption, credit and copyright a
//! newsroom or a photo agency writes).
//!
//! Each is kept in the form the formats store it in, so the encoders only have to place it: XMP
//! as its XML packet, IPTC as the bare records (IIM), without the Photoshop wrapping a JPEG puts
//! around them. The ICC profile is not among them on purpose: the decoder turns the pixels into
//! a color space of its own, and the encoder says in the new file which one that is.

use std::path::Path;

/// What [`read`] found. Each is `None` when the file has none, or is in a format it cannot be
/// read from.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Metadata {
    /// TIFF-structured, as [`crate::exif::read`] gives it.
    pub exif: Option<Vec<u8>>,
    /// The XMP packet, XML.
    pub xmp: Option<Vec<u8>>,
    /// IPTC IIM records, each starting 0x1C.
    pub iptc: Option<Vec<u8>>,
}

/// The EXIF, XMP and IPTC of the file at `path`, from whichever the image crate reads them from
/// (JPEG, PNG, WebP and some more), and XMP and IPTC from a TIFF's own tags.
pub fn read(path: &Path) -> Metadata {
    use image::ImageDecoder;
    let exif = crate::exif::read(path);
    let decoder = image::ImageReader::open(path).ok().and_then(|r| r.with_guessed_format().ok()).and_then(|r| r.into_decoder().ok());
    let (xmp, iptc) = match decoder {
        Some(mut d) => (d.xmp_metadata().ok().flatten(), d.iptc_metadata().ok().flatten()),
        None => (None, None),
    };
    // The image crate's TIFF reader refuses its XMP under the memory limits it sets itself, so
    // a TIFF's tags are read directly.
    let xmp = xmp.or_else(|| tiff_tag(path, 700)).filter(|x| !x.is_empty());
    let iptc = iptc.as_deref().and_then(bare_iim).or_else(|| tiff_tag(path, 33723).filter(|i| i.first() == Some(&0x1C)));
    Metadata { exif, xmp, iptc }
}

/// IPTC records out of whatever wraps them: Photoshop's image resources (a JPEG's APP13, which
/// the image crate hands over without its `Photoshop 3.0` name), the hex text a PNG keeps them
/// in, or nothing at all.
fn bare_iim(raw: &[u8]) -> Option<Vec<u8>> {
    let raw = raw.strip_prefix(b"Photoshop 3.0\0").unwrap_or(raw);
    if raw.first() == Some(&0x1C) {
        return Some(raw.to_vec());
    }
    if raw.starts_with(b"8BIM") {
        return iim_in_resources(raw);
    }
    let hex = from_raw_profile(raw)?;
    (hex.as_slice() != raw).then(|| bare_iim(&hex))?
}

/// The IPTC resource (0x0404) among Photoshop's image resources: each is `8BIM`, an id, a name
/// padded to an even length, a size, and its data padded to an even length.
fn iim_in_resources(mut res: &[u8]) -> Option<Vec<u8>> {
    while res.len() >= 12 && res.starts_with(b"8BIM") {
        let id = u16::from_be_bytes([res[4], res[5]]);
        let name = (1 + res[6] as usize + 1) & !1;
        let at = 6 + name;
        let size = u32::from_be_bytes(res.get(at..at + 4)?.try_into().ok()?) as usize;
        let data = res.get(at + 4..at + 4 + size)?;
        if id == 0x0404 {
            return (data.first() == Some(&0x1C)).then(|| data.to_vec());
        }
        res = res.get(at + 4 + ((size + 1) & !1)..)?;
    }
    None
}

/// The bytes of an ImageMagick raw profile, as PNG text holds a profile it has no chunk for: a
/// blank line, the name, the length, then the bytes in hex over several lines.
fn from_raw_profile(text: &[u8]) -> Option<Vec<u8>> {
    let text = std::str::from_utf8(text).ok()?.trim_start_matches('\n');
    let mut parts = text.splitn(3, '\n');
    let (_name, len, hex) = (parts.next()?, parts.next()?, parts.next()?);
    let len: usize = len.trim().parse().ok()?;
    let digits: Vec<u8> = hex.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    let bytes: Option<Vec<u8>> = digits.as_chunks::<2>().0.iter().map(|p| u8::from_str_radix(std::str::from_utf8(p).ok()?, 16).ok()).collect();
    bytes.filter(|b| b.len() == len)
}

/// A tag of a TIFF's first directory as bytes: XMP (700), IPTC (33723). Written as bytes, or, as
/// Photoshop writes IPTC, as 32-bit numbers that are the same bytes read in the file's order.
fn tiff_tag(path: &Path, tag: u16) -> Option<Vec<u8>> {
    use tiff::decoder::ifd::Value;
    let mut file = std::io::BufReader::new(std::fs::File::open(path).ok()?);
    let mut head = [0u8; 2];
    std::io::Read::read_exact(&mut file, &mut head).ok()?;
    let le = match &head {
        b"II" => true,
        b"MM" => false,
        _ => return None,
    };
    std::io::Seek::rewind(&mut file).ok()?;
    let mut decoder = tiff::decoder::Decoder::new(file).ok()?;
    let value = decoder.find_tag(tiff::tags::Tag::Unknown(tag)).ok()??;
    let bytes = match value {
        Value::List(list) if matches!(list.first(), Some(Value::Unsigned(_))) => {
            let longs = Value::List(list).into_u32_vec().ok()?;
            longs.iter().flat_map(|v| if le { v.to_le_bytes() } else { v.to_be_bytes() }).collect()
        }
        Value::Unsigned(v) => (if le { v.to_le_bytes() } else { v.to_be_bytes() }).to_vec(),
        other => other.into_u8_vec().ok()?,
    };
    // Padding to whole numbers leaves zeros at the end, which belong to no record and no XML.
    let end = bytes.iter().rposition(|&b| b != 0).map_or(0, |i| i + 1);
    Some(bytes[..end].to_vec())
}

/// A copy of an XMP packet that says the picture is upright (`tiff:Orientation` 1), as an
/// attribute or as an element. The pixels are turned upright when they are read, and a copy
/// that still said otherwise would be turned again by a program that believes the XMP.
pub fn upright_xmp(xmp: &[u8]) -> Vec<u8> {
    const KEY: &[u8] = b"tiff:Orientation";
    let mut out = Vec::with_capacity(xmp.len());
    let mut at = 0;
    while let Some(found) = xmp[at..].windows(KEY.len()).position(|w| w == KEY) {
        let mut i = at + found + KEY.len();
        let skip_space = |i: &mut usize| {
            while xmp.get(*i).is_some_and(u8::is_ascii_whitespace) {
                *i += 1;
            }
        };
        skip_space(&mut i);
        let value_at = match xmp.get(i) {
            Some(b'=') => {
                i += 1;
                skip_space(&mut i);
                matches!(xmp.get(i), Some(b'"' | b'\'')).then_some(i + 1)
            }
            Some(b'>') => Some(i + 1),
            _ => None,
        };
        match value_at {
            Some(v) if xmp.get(v).is_some_and(u8::is_ascii_digit) => {
                let end = v + xmp[v..].iter().take_while(|b| b.is_ascii_digit()).count();
                out.extend_from_slice(&xmp[at..v]);
                out.push(b'1');
                at = end;
            }
            _ => {
                out.extend_from_slice(&xmp[at..at + found + KEY.len()]);
                at += found + KEY.len();
            }
        }
    }
    out.extend_from_slice(&xmp[at..]);
    out
}

/// The JPEG `jpeg` with XMP (an APP1 named by its namespace) and IPTC (an APP13 of Photoshop
/// resources) added after the application segments the encoder wrote. One that would not fit in
/// a segment's 64 KiB is left out rather than split, which only Adobe's extended XMP knows how
/// to do.
pub(crate) fn with_jpeg_notes(jpeg: Vec<u8>, xmp: Option<&[u8]>, iptc: Option<&[u8]>) -> Vec<u8> {
    let mut segments = Vec::new();
    let mut push = |marker: u8, parts: &[&[u8]]| {
        let len: usize = parts.iter().map(|p| p.len()).sum::<usize>() + 2;
        if len <= u16::MAX as usize {
            segments.extend_from_slice(&[0xFF, marker]);
            segments.extend_from_slice(&(len as u16).to_be_bytes());
            for p in parts {
                segments.extend_from_slice(p);
            }
        }
    };
    if let Some(xmp) = xmp {
        push(0xE1, &[b"http://ns.adobe.com/xap/1.0/\0", xmp]);
    }
    if let Some(iptc) = iptc {
        let pad: &[u8] = if iptc.len() % 2 == 1 { &[0] } else { &[] };
        push(0xED, &[b"Photoshop 3.0\0", b"8BIM", &0x0404u16.to_be_bytes(), &[0, 0], &(iptc.len() as u32).to_be_bytes(), iptc, pad]);
    }
    if segments.is_empty() {
        return jpeg;
    }
    let Some(at) = crate::exif::end_of_app_segments(&jpeg) else { return jpeg };
    let mut out = Vec::with_capacity(jpeg.len() + segments.len());
    out.extend_from_slice(&jpeg[..at]);
    out.extend_from_slice(&segments);
    out.extend_from_slice(&jpeg[at..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_xmp_copy_is_upright_in_either_spelling() {
        let attr = br#"<rdf:Description tiff:Orientation="6" tiff:Make="X"/>"#;
        assert_eq!(upright_xmp(attr), br#"<rdf:Description tiff:Orientation="1" tiff:Make="X"/>"#.to_vec());
        let elem = b"<tiff:Orientation>8</tiff:Orientation><dc:title>8</dc:title>";
        assert_eq!(upright_xmp(elem), b"<tiff:Orientation>1</tiff:Orientation><dc:title>8</dc:title>".to_vec());
        let none = b"<x:xmpmeta><dc:subject>tiff:Orientation is a tag</dc:subject></x:xmpmeta>";
        assert_eq!(upright_xmp(none), none.to_vec());
    }

    #[test]
    fn iptc_records_come_out_of_each_wrapping() {
        let iim = b"\x1c\x02\x00\x00\x02\x00\x04\x1c\x02\x78\x00\x05Hello".to_vec();
        assert_eq!(bare_iim(&iim), Some(iim.clone()));
        // Photoshop resources: a resolution block first, then IPTC, odd length padded.
        let mut res = b"8BIM\x03\xed\x00\x00\x00\x00\x00\x02ab".to_vec();
        res.extend_from_slice(b"8BIM\x04\x04\x00\x00");
        res.extend_from_slice(&(iim.len() as u32).to_be_bytes());
        res.extend_from_slice(&iim);
        res.push(0);
        assert_eq!(bare_iim(&res), Some(iim.clone()));
        // ImageMagick's hex text in a PNG.
        let hex: String = iim.iter().map(|b| format!("{b:02x}")).collect();
        let text = format!("\nIPTC profile\n      {}\n{}\n{}\n", iim.len(), &hex[..10], &hex[10..]);
        assert_eq!(bare_iim(text.as_bytes()), Some(iim));
        assert_eq!(bare_iim(b"not iptc"), None);
    }
}
