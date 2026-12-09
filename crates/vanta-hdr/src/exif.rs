//! The camera's notes in a picture (EXIF), carried from the file a picture was read from into
//! the one it is saved as: when it was taken, where, and with what. A saved photo that lost them
//! fell out of date order in every photo program.
//!
//! Kept as the raw TIFF-structured block every format stores, with one change: the pixels are
//! turned upright when they are read, so the copy says they are (Orientation 1). Left as it
//! was, a photo taken on its side would be turned a second time by whatever opened the copy.

use std::path::Path;

/// The EXIF block of the file at `path`, as TIFF data (starting `II*` or `MM*`). Nothing for a
/// file that has none, or a format this cannot read it from.
pub fn read(path: &Path) -> Option<Vec<u8>> {
    use image::ImageDecoder;
    let reader = image::ImageReader::open(path).ok()?.with_guessed_format().ok()?;
    let mut decoder = reader.into_decoder().ok()?;
    let raw = decoder.exif_metadata().ok()??;
    let tiff = strip_header(&raw);
    (tiff.len() >= 8 && (tiff.starts_with(b"II*\0") || tiff.starts_with(b"MM\0*"))).then(|| tiff.to_vec())
}

/// Without the `Exif\0\0` some files put in front.
fn strip_header(raw: &[u8]) -> &[u8] {
    raw.strip_prefix(b"Exif\0\0").unwrap_or(raw)
}

/// A copy of `tiff` with its Orientation set to 1 (upright), where it has one. Anything that
/// does not read as TIFF is handed back as it was.
pub fn upright(tiff: &[u8]) -> Vec<u8> {
    let mut out = tiff.to_vec();
    if let Some(at) = orientation_at(&out) {
        let le = out[0] == b'I';
        let one = if le { 1u16.to_le_bytes() } else { 1u16.to_be_bytes() };
        out[at..at + 2].copy_from_slice(&one);
    }
    out
}

/// The orientation value in `tiff` (1 to 8), when it has one.
pub fn orientation(tiff: &[u8]) -> Option<u16> {
    let at = orientation_at(tiff)?;
    let b = [tiff[at], tiff[at + 1]];
    Some(if tiff[0] == b'I' { u16::from_le_bytes(b) } else { u16::from_be_bytes(b) })
}

/// Where the Orientation tag's value sits in `tiff`: in the first directory, tag 0x0112, a SHORT
/// held in the entry itself.
fn orientation_at(tiff: &[u8]) -> Option<usize> {
    if tiff.len() < 8 {
        return None;
    }
    let le = match &tiff[..4] {
        b"II*\0" => true,
        b"MM\0*" => false,
        _ => return None,
    };
    let u16_at = |i: usize| -> Option<u16> {
        let b = [*tiff.get(i)?, *tiff.get(i + 1)?];
        Some(if le { u16::from_le_bytes(b) } else { u16::from_be_bytes(b) })
    };
    let u32_at = |i: usize| -> Option<u32> {
        let b = [*tiff.get(i)?, *tiff.get(i + 1)?, *tiff.get(i + 2)?, *tiff.get(i + 3)?];
        Some(if le { u32::from_le_bytes(b) } else { u32::from_be_bytes(b) })
    };
    let ifd = u32_at(4)? as usize;
    let count = u16_at(ifd)? as usize;
    for k in 0..count {
        let entry = ifd + 2 + k * 12;
        if u16_at(entry)? == 0x0112 && u16_at(entry + 2)? == 3 && u32_at(entry + 4)? == 1 {
            return Some(entry + 8);
        }
    }
    None
}

/// An Orientation as the turn it stands for: quarter turns clockwise, after a mirror from left
/// to right when `true`. Shown upright, a stored picture is mirrored first, then turned.
fn turn_of(orientation: u16) -> (u32, bool) {
    match orientation {
        2 => (0, true),
        3 => (2, false),
        4 => (2, true),
        5 => (3, true),
        6 => (1, false),
        7 => (1, true),
        8 => (3, false),
        // 1, and anything that is not an Orientation, which decoders take as upright too.
        _ => (0, false),
    }
}

/// The Orientation that shows the stored picture as `orientation` shows it, then turned a
/// further `quarter_turns` clockwise. A mirror stays a mirror: only the turn adds up.
pub fn turned(orientation: u16, quarter_turns: u32) -> u16 {
    const UPRIGHT: [u16; 4] = [1, 6, 3, 8];
    const MIRRORED: [u16; 4] = [2, 7, 4, 5];
    let (turns, mirrored) = turn_of(orientation);
    let at = ((turns + quarter_turns) & 3) as usize;
    if mirrored {
        MIRRORED[at]
    } else {
        UPRIGHT[at]
    }
}

/// Where the application segments (APP0 to APP15) a JPEG opens with end, which is where more
/// notes go. `None` for what is not a JPEG.
pub(crate) fn end_of_app_segments(jpeg: &[u8]) -> Option<usize> {
    let (segments, _) = jpeg_segments(jpeg)?;
    Some(segments.iter().take_while(|s| (0xE0..=0xEF).contains(&s.marker)).last().map_or(2, |s| s.to))
}

/// A marker before a JPEG's scan: which, where its FF is, and where its contents begin and end.
#[derive(Debug)]
struct Segment {
    marker: u8,
    start: usize,
    from: usize,
    to: usize,
}

/// The markers of a JPEG before its scan, and where the scan's marker is. `None` for what is
/// not a JPEG, or one whose markers do not add up.
fn jpeg_segments(jpeg: &[u8]) -> Option<(Vec<Segment>, usize)> {
    if !jpeg.starts_with(&[0xFF, 0xD8]) {
        return None;
    }
    let mut out = Vec::new();
    let mut at = 2;
    loop {
        if *jpeg.get(at)? != 0xFF {
            return None;
        }
        // Any number of FF may fill the space before a marker.
        while *jpeg.get(at + 1)? == 0xFF {
            at += 1;
        }
        let marker = jpeg[at + 1];
        match marker {
            0xDA => return Some((out, at)),
            // The end, or a second start, before any scan.
            0xD8 | 0xD9 => return None,
            // Markers that stand alone, without a length.
            0x01 | 0xD0..=0xD7 => at += 2,
            _ => {
                let len = u16::from_be_bytes([*jpeg.get(at + 2)?, *jpeg.get(at + 3)?]) as usize;
                if len < 2 || at + 2 + len > jpeg.len() {
                    return None;
                }
                out.push(Segment { marker, start: at, from: at + 4, to: at + 2 + len });
                at += 2 + len;
            }
        }
    }
}

/// `tiff` with its first directory written again at its end, the Orientation tag added to it,
/// and the header pointing there. Everything else stays where it was, so no offset into the
/// block, a maker's own notes included, needs to change; the old directory is left unread.
fn with_orientation_added(tiff: &[u8], value: u16) -> Option<Vec<u8>> {
    let le = match tiff.get(..4)? {
        b"II*\0" => true,
        b"MM\0*" => false,
        _ => return None,
    };
    let u16b = |v: u16| if le { v.to_le_bytes() } else { v.to_be_bytes() };
    let u32b = |v: u32| if le { v.to_le_bytes() } else { v.to_be_bytes() };
    let u16_at = |i: usize| -> Option<u16> {
        let b = [*tiff.get(i)?, *tiff.get(i + 1)?];
        Some(if le { u16::from_le_bytes(b) } else { u16::from_be_bytes(b) })
    };
    let u32_at = |i: usize| -> Option<u32> {
        let b = [*tiff.get(i)?, *tiff.get(i + 1)?, *tiff.get(i + 2)?, *tiff.get(i + 3)?];
        Some(if le { u32::from_le_bytes(b) } else { u32::from_be_bytes(b) })
    };
    let ifd = u32_at(4)? as usize;
    let count = u16_at(ifd)? as usize;
    let entries = tiff.get(ifd + 2..ifd + 2 + count * 12)?;
    let next = tiff.get(ifd + 2 + count * 12..ifd + 6 + count * 12)?;
    // Entries are kept in the order of their tags, which readers may rely on.
    let mut list: Vec<&[u8; 12]> = entries.as_chunks::<12>().0.iter().collect();
    let mut orientation = [0u8; 12];
    orientation[..2].copy_from_slice(&u16b(0x0112));
    orientation[2..4].copy_from_slice(&u16b(3));
    orientation[4..8].copy_from_slice(&u32b(1));
    orientation[8..10].copy_from_slice(&u16b(value));
    let tag = |e: &[u8; 12]| if le { u16::from_le_bytes([e[0], e[1]]) } else { u16::from_be_bytes([e[0], e[1]]) };
    // One there already, but not as the plain number it should be: not something to guess at.
    if list.iter().any(|e| tag(e) == 0x0112) {
        return None;
    }
    let place = list.iter().position(|e| tag(e) > 0x0112).unwrap_or(list.len());
    list.insert(place, &orientation);

    let mut out = tiff.to_vec();
    // A directory starts on an even offset.
    if out.len() % 2 == 1 {
        out.push(0);
    }
    let start = u32::try_from(out.len()).ok()?;
    out.extend_from_slice(&u16b(u16::try_from(list.len()).ok()?));
    for e in list {
        out.extend_from_slice(e);
    }
    out.extend_from_slice(next);
    out[4..8].copy_from_slice(&u32b(start));
    Some(out)
}

/// The JPEG `jpeg`, to be shown turned `quarter_turns` further clockwise, without its picture
/// being decoded and encoded again: the same bytes, the scan untouched, with an EXIF Orientation
/// that says how to show them, as a camera writes for a photo taken on its side. The Orientation
/// already there is changed where it stands; a JPEG with camera notes but no Orientation has one
/// added to them, and one with no notes at all has a block holding only that put in after its
/// JFIF header. `None` for anything that is not a JPEG this can be done to.
pub fn turn_jpeg(jpeg: &[u8], quarter_turns: u32) -> Option<Vec<u8>> {
    let (segments, _) = jpeg_segments(jpeg)?;
    let exif = segments.iter().find(|s| s.marker == 0xE1 && jpeg[s.from..s.to].starts_with(b"Exif\0\0"));
    let Some(&Segment { start, from, to, .. }) = exif else {
        // No camera notes: a block holding only the Orientation, where it is looked for, straight
        // after the start or after the JFIF header that has to come first.
        let at = segments.iter().take_while(|s| s.marker == 0xE0).last().map_or(2, |s| s.to);
        let mut tiff = b"MM\0*\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01".to_vec();
        tiff.extend_from_slice(&turned(1, quarter_turns).to_be_bytes());
        tiff.extend_from_slice(&[0, 0, 0, 0, 0, 0]);
        return splice(jpeg, at, at, &tiff);
    };
    let tiff = &jpeg[from + 6..to];
    if let Some(at) = orientation_at(tiff) {
        let value = turned(orientation(tiff)?, quarter_turns);
        let mut out = jpeg.to_vec();
        let bytes = if tiff[0] == b'I' { value.to_le_bytes() } else { value.to_be_bytes() };
        out[from + 6 + at..from + 6 + at + 2].copy_from_slice(&bytes);
        return Some(out);
    }
    // The block grows. A picture index (MPF, which holds where an HDR gain map starts) before it
    // would then point short of what it points at, so such a file is left to be encoded instead.
    if segments.iter().any(|s| s.start < start && s.marker == 0xE2 && jpeg[s.from..s.to].starts_with(b"MPF\0")) {
        return None;
    }
    let tiff = with_orientation_added(tiff, turned(1, quarter_turns))?;
    splice(jpeg, start, to, &tiff)
}

/// `jpeg` with the bytes from `start` to `end` replaced by an APP1 segment holding `tiff`, or
/// `None` when the block is more than one segment holds.
fn splice(jpeg: &[u8], start: usize, end: usize, tiff: &[u8]) -> Option<Vec<u8>> {
    let len = u16::try_from(2 + 6 + tiff.len()).ok()?;
    let mut out = Vec::with_capacity(jpeg.len() + tiff.len() + 10);
    out.extend_from_slice(&jpeg[..start]);
    out.extend_from_slice(&[0xFF, 0xE1]);
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(b"Exif\0\0");
    out.extend_from_slice(tiff);
    out.extend_from_slice(&jpeg[end..]);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A minimal EXIF block: one directory, Orientation and one more tag.
    fn block(le: bool, orientation: u16) -> Vec<u8> {
        let u16b = |v: u16| if le { v.to_le_bytes() } else { v.to_be_bytes() };
        let u32b = |v: u32| if le { v.to_le_bytes() } else { v.to_be_bytes() };
        let mut t = if le { b"II*\0".to_vec() } else { b"MM\0*".to_vec() };
        t.extend_from_slice(&u32b(8));
        t.extend_from_slice(&u16b(2));
        // ImageWidth, LONG 1, 640
        t.extend_from_slice(&u16b(0x0100));
        t.extend_from_slice(&u16b(4));
        t.extend_from_slice(&u32b(1));
        t.extend_from_slice(&u32b(640));
        // Orientation, SHORT 1
        t.extend_from_slice(&u16b(0x0112));
        t.extend_from_slice(&u16b(3));
        t.extend_from_slice(&u32b(1));
        t.extend_from_slice(&u16b(orientation));
        t.extend_from_slice(&[0, 0]);
        t.extend_from_slice(&u32b(0));
        t
    }

    #[test]
    fn the_copy_is_upright_and_keeps_the_rest() {
        for le in [true, false] {
            let b = block(le, 6);
            assert_eq!(orientation(&b), Some(6));
            let u = upright(&b);
            assert_eq!(orientation(&u), Some(1));
            assert_eq!(u.len(), b.len());
            let changed = b.iter().zip(&u).filter(|(x, y)| x != y).count();
            assert_eq!(changed, 1, "only the orientation's one byte differs");
        }
        assert_eq!(upright(b"not exif"), b"not exif".to_vec());
        assert_eq!(strip_header(b"Exif\0\0II*\0"), b"II*\0");
    }

    /// A 3x2 picture with every pixel its own, so any turn or mirror shows.
    fn tell_apart() -> image::RgbImage {
        image::RgbImage::from_fn(3, 2, |x, y| image::Rgb([x as u8 * 80, y as u8 * 120, 7]))
    }

    fn shown_as(orientation: u16) -> image::DynamicImage {
        let mut img = image::DynamicImage::ImageRgb8(tell_apart());
        img.apply_orientation(image::metadata::Orientation::from_exif(orientation as u8).unwrap());
        img
    }

    #[test]
    fn an_orientation_and_a_turn_add_up_as_the_pixels_do() {
        for o in 1..=8u16 {
            for q in 0..4u32 {
                let mut by_hand = shown_as(o);
                for _ in 0..q {
                    by_hand = by_hand.rotate90();
                }
                let n = turned(o, q);
                assert_eq!(shown_as(n).to_rgb8(), by_hand.to_rgb8(), "{o} turned {q} times is not {n}");
            }
        }
        assert_eq!(turned(0, 1), 6, "a value that is no Orientation counts as upright");
    }

    /// A JPEG of a picture whose quarters can be told apart, with `exif` as its camera notes.
    fn jpeg(exif: Option<Vec<u8>>) -> Vec<u8> {
        use image::ImageEncoder;
        let img = image::RgbImage::from_fn(48, 32, |x, y| image::Rgb([if x < 24 { 230 } else { 20 }, if y < 16 { 200 } else { 40 }, (x * 5) as u8]));
        let mut out = Vec::new();
        let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 90);
        if let Some(exif) = exif {
            enc.set_exif_metadata(exif).unwrap();
        }
        enc.write_image(&img, 48, 32, image::ExtendedColorType::Rgb8).unwrap();
        out
    }

    /// Camera notes with a date and no Orientation.
    fn dated() -> Vec<u8> {
        let mut t = b"II*\0".to_vec();
        t.extend_from_slice(&8u32.to_le_bytes());
        t.extend_from_slice(&1u16.to_le_bytes());
        // DateTime, ASCII 20, at offset 26
        t.extend_from_slice(&0x0132u16.to_le_bytes());
        t.extend_from_slice(&2u16.to_le_bytes());
        t.extend_from_slice(&20u32.to_le_bytes());
        t.extend_from_slice(&26u32.to_le_bytes());
        t.extend_from_slice(&0u32.to_le_bytes());
        t.extend_from_slice(b"2026:12:04 10:30:00\0");
        t
    }

    #[test]
    fn a_jpeg_only_turned_is_saved_without_touching_its_picture() {
        let dir = std::env::temp_dir().join(format!("vanta-hdr-turn-jpeg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("out")).unwrap();
        // Every Orientation there is, mirrored ones too, in both byte orders, then none at all,
        // and notes without one.
        let mut sources: Vec<(String, Option<Vec<u8>>, u16)> = Vec::new();
        for o in 1..=8u16 {
            sources.push((format!("o{o}-{}", if o % 2 == 0 { "le" } else { "be" }), Some(block(o % 2 == 0, o)), o));
        }
        sources.push(("bare".into(), None, 1));
        sources.push(("dated".into(), Some(dated()), 1));
        let mut expected = Vec::new();
        for (name, exif, was) in &sources {
            let src = dir.join(format!("{name}.jpg"));
            let bytes = jpeg(exif.clone());
            std::fs::write(&src, &bytes).unwrap();
            let before = crate::decode_image(&src, 0, 0).unwrap();
            for q in 1..4u32 {
                let dst = dir.join("out").join(format!("{name}-q{q}.jpg"));
                assert!(crate::encode::turn_jpeg_file(&src, &dst, q).unwrap(), "{name}: not done without encoding");
                // Shown as the old file was, then turned in memory: the same, pixel for pixel.
                let after = crate::decode_image(&dst, 0, 0).unwrap();
                let by_hand = crate::decode::turn_clockwise(crate::decode_image(&src, 0, 0).unwrap(), q);
                assert_eq!((after.w, after.h), (by_hand.w, by_hand.h), "{name} turned {q}");
                assert!(after.rgba16f == by_hand.rgba16f, "{name} turned {q}: other pixels");
                assert_eq!((before.w, before.h), if q % 2 == 1 { (after.h, after.w) } else { (after.w, after.h) });
                // The picture itself, byte for byte.
                let out = std::fs::read(&dst).unwrap();
                let (old_marks, old_scan) = jpeg_segments(&bytes).unwrap();
                let (new_marks, new_scan) = jpeg_segments(&out).unwrap();
                assert_eq!(&bytes[old_scan..], &out[new_scan..], "{name} turned {q}: the scan changed");
                if exif.is_none() {
                    // Put in after the JFIF header, which has to stay first.
                    assert_eq!(old_marks[0].marker == 0xE0, new_marks[0].marker == 0xE0);
                    let app1 = new_marks.iter().position(|m| m.marker == 0xE1).unwrap();
                    assert!(new_marks[..app1].iter().all(|m| m.marker == 0xE0), "{name}: {new_marks:?}");
                }
                expected.push((format!("{name}-q{q}.jpg"), turned(*was, q)));
            }
        }
        assert!(!crate::encode::turn_jpeg_file(&dir.join("bare.jpg"), &dir.join("out/as.png"), 1).unwrap(), "a PNG is for encoding");
        std::fs::write(dir.join("not.jpg"), b"\x89PNG\r\n\x1a\n").unwrap();
        assert!(!crate::encode::turn_jpeg_file(&dir.join("not.jpg"), &dir.join("out/x.jpg"), 1).unwrap(), "only a JPEG is turned so");
        let names: Vec<String> = std::fs::read_dir(dir.join("out")).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        assert_eq!(names.len(), expected.len(), "nothing left beside them: {names:?}");

        // What exiftool reads, where it is installed: the Orientation each should have, and the
        // date kept.
        if let Ok(out) = std::process::Command::new("exiftool").args(["-T", "-FileName", "-Orientation#", "-ModifyDate"]).arg(dir.join("out")).output() {
            assert!(out.status.success(), "exiftool: {}", String::from_utf8_lossy(&out.stderr));
            let text = String::from_utf8_lossy(&out.stdout);
            for (file, want) in &expected {
                let line = text.lines().find(|l| l.split('\t').next() == Some(file.as_str())).unwrap_or_else(|| panic!("{file} not read: {text}"));
                let cols: Vec<&str> = line.split('\t').collect();
                assert_eq!(cols[1], want.to_string(), "{file}: {line}");
                if file.starts_with("dated") {
                    assert_eq!(cols[2], "2026:12:04 10:30:00", "{file}: the rest of the notes stay");
                }
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
