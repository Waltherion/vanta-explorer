//! JPEG XL via the system libjxl (jpegxl-rs links it with pkg-config).

use crate::color::{tf_from_icc, Primaries, Tf};
use crate::decode::{linearise_rgba, DecodeError, HdrImage};
use std::path::Path;

pub fn decode(path: &Path, max_dim: u32) -> Result<HdrImage, DecodeError> {
    let bytes = std::fs::read(path).map_err(|e| DecodeError::Io(e.to_string()))?;

    // All cores: single-threaded, a 4K picture takes about four times as long.
    let runner = jpegxl_rs::ThreadsRunner::default();
    let decoder = jpegxl_rs::decoder_builder()
        .parallel_runner(&runner)
        // Without asking for it, `icc_profile` is always empty and the fallback below never runs.
        .icc_profile(true)
        .build()
        .map_err(|e| DecodeError::Decode(e.to_string()))?;
    let (meta, pixels) = decoder
        .decode_with::<f32>(&bytes)
        .map_err(|e| DecodeError::Decode(e.to_string()))?;

    let (w, h) = (meta.width, meta.height);

    // A JXL declares its color with named values in the codestream, with an embedded ICC
    // profile, or both. The named values win when they say anything beyond plain sRGB: libjxl
    // will happily synthesise an sRGB ICC profile for a PQ image, and letting that profile
    // decide turns an HDR file into an SDR one.
    let named = named_colour(&bytes);
    let (mut tf, mut primaries) = named.unwrap_or((Tf::Srgb, Primaries::Bt709));
    if tf == Tf::Srgb {
        if let Some(icc) = meta.icc_profile.as_ref() {
            if let Some((itf, iprim)) = tf_from_icc(icc) {
                tf = itf;
                if let Some(p) = iprim {
                    primaries = p;
                }
            }
        }
    }

    // Normalize to interleaved RGBA regardless of channel count.
    let rgba = to_rgba(&pixels, w, h, max_dim)?;
    let (w, h) = crate::decode::scaled_size(w, h, max_dim);
    let linear = linearise_rgba(&rgba, tf, true);
    Ok(HdrImage::from_linear_f32(w, h, &linear, tf, primaries))
}

/// Reads the codestream's named color encoding, stopping as soon as it arrives: this reparses
/// the header only, never the pixels.
fn named_colour(bytes: &[u8]) -> Option<(Tf, Primaries)> {
    use jpegxl_sys::color::color_encoding::{JxlColorEncoding, JxlPrimaries, JxlTransferFunction};
    use jpegxl_sys::decode as jd;

    unsafe {
        let dec = jd::JxlDecoderCreate(std::ptr::null());
        if dec.is_null() {
            return None;
        }
        let out = (|| {
            if jd::JxlDecoderSubscribeEvents(dec, jd::JxlDecoderStatus::ColorEncoding as i32) != jd::JxlDecoderStatus::Success {
                return None;
            }
            if jd::JxlDecoderSetInput(dec, bytes.as_ptr(), bytes.len()) != jd::JxlDecoderStatus::Success {
                return None;
            }
            if jd::JxlDecoderProcessInput(dec) != jd::JxlDecoderStatus::ColorEncoding {
                return None;
            }
            let mut c = std::mem::MaybeUninit::<JxlColorEncoding>::uninit();
            if jd::JxlDecoderGetColorAsEncodedProfile(dec, jd::JxlColorProfileTarget::Data, c.as_mut_ptr())
                != jd::JxlDecoderStatus::Success
            {
                return None;
            }
            let c = c.assume_init();
            let tf = match c.transfer_function {
                JxlTransferFunction::PQ => Tf::Pq,
                JxlTransferFunction::HLG => Tf::Hlg,
                JxlTransferFunction::Linear => Tf::Linear,
                _ => Tf::Srgb,
            };
            let prim = match c.primaries {
                JxlPrimaries::Rec2100 => Primaries::Bt2020,
                JxlPrimaries::P3 => Primaries::DisplayP3,
                _ => Primaries::Bt709,
            };
            Some((tf, prim))
        })();
        jd::JxlDecoderDestroy(dec);
        out
    }
}

/// What a JPEG XL header says about color (`colorinfo`): the named encoding when there is one,
/// the original profile otherwise, and the intensity target in nits.
pub(super) struct Header {
    pub named: Option<(Tf, Primaries)>,
    pub icc: Option<Vec<u8>>,
    pub intensity_target: f32,
}

/// Reads the basic info and the color encoding, stopping as soon as they are in: no pixels are
/// decoded. `None` when `bytes` ends before they do (only the start of the file was given) or
/// the file is broken.
pub(super) fn header(bytes: &[u8]) -> Option<Header> {
    use jpegxl_sys::decode as jd;
    use jpegxl_sys::metadata::codestream_header::JxlBasicInfo;

    unsafe {
        let dec = jd::JxlDecoderCreate(std::ptr::null());
        if dec.is_null() {
            return None;
        }
        let out = (|| {
            let events = jd::JxlDecoderStatus::BasicInfo as i32 | jd::JxlDecoderStatus::ColorEncoding as i32;
            if jd::JxlDecoderSubscribeEvents(dec, events) != jd::JxlDecoderStatus::Success {
                return None;
            }
            if jd::JxlDecoderSetInput(dec, bytes.as_ptr(), bytes.len()) != jd::JxlDecoderStatus::Success {
                return None;
            }
            if jd::JxlDecoderProcessInput(dec) != jd::JxlDecoderStatus::BasicInfo {
                return None;
            }
            let mut info = std::mem::MaybeUninit::<JxlBasicInfo>::uninit();
            if jd::JxlDecoderGetBasicInfo(dec, info.as_mut_ptr()) != jd::JxlDecoderStatus::Success {
                return None;
            }
            let intensity_target = info.assume_init().intensity_target;
            if jd::JxlDecoderProcessInput(dec) != jd::JxlDecoderStatus::ColorEncoding {
                return None;
            }
            let named = encoded_color(dec);
            let mut icc = None;
            if named.is_none() {
                let mut size = 0usize;
                if jd::JxlDecoderGetICCProfileSize(dec, jd::JxlColorProfileTarget::Original, &mut size) == jd::JxlDecoderStatus::Success && size > 0 {
                    let mut buf = vec![0u8; size];
                    if jd::JxlDecoderGetColorAsICCProfile(dec, jd::JxlColorProfileTarget::Original, buf.as_mut_ptr(), size) == jd::JxlDecoderStatus::Success {
                        icc = Some(buf);
                    }
                }
            }
            Some(Header { named, icc, intensity_target })
        })();
        jd::JxlDecoderDestroy(dec);
        out
    }
}

/// The named color encoding of a decoder that has reached its ColorEncoding event, read the
/// same way as `named_colour`.
unsafe fn encoded_color(dec: *mut jpegxl_sys::decode::JxlDecoder) -> Option<(Tf, Primaries)> {
    use jpegxl_sys::color::color_encoding::{JxlColorEncoding, JxlPrimaries, JxlTransferFunction};
    use jpegxl_sys::decode as jd;
    let mut c = std::mem::MaybeUninit::<JxlColorEncoding>::uninit();
    if unsafe { jd::JxlDecoderGetColorAsEncodedProfile(dec, jd::JxlColorProfileTarget::Data, c.as_mut_ptr()) } != jd::JxlDecoderStatus::Success {
        return None;
    }
    let c = unsafe { c.assume_init() };
    let tf = match c.transfer_function {
        JxlTransferFunction::PQ => Tf::Pq,
        JxlTransferFunction::HLG => Tf::Hlg,
        JxlTransferFunction::Linear => Tf::Linear,
        _ => Tf::Srgb,
    };
    let prim = match c.primaries {
        JxlPrimaries::Rec2100 => Primaries::Bt2020,
        JxlPrimaries::P3 => Primaries::DisplayP3,
        _ => Primaries::Bt709,
    };
    Some((tf, prim))
}

/// Interleaved RGBA at the scaled size, whatever the channel count, without a full-size copy.
fn to_rgba(pixels: &[f32], w: u32, h: u32, max_dim: u32) -> Result<Vec<f32>, DecodeError> {
    let n = pixels.len() / (w as usize * h as usize).max(1);
    let at = |x: usize, y: usize| -> [f32; 4] {
        let i = y * w as usize + x;
        match n {
            4 => [pixels[i * 4], pixels[i * 4 + 1], pixels[i * 4 + 2], pixels[i * 4 + 3]],
            3 => [pixels[i * 3], pixels[i * 3 + 1], pixels[i * 3 + 2], 1.0],
            2 => [pixels[i * 2], pixels[i * 2], pixels[i * 2], pixels[i * 2 + 1]],
            _ => [pixels[i], pixels[i], pixels[i], 1.0],
        }
    };
    if !(1..=4).contains(&n) {
        return Err(DecodeError::Unsupported(format!("{n} channels")));
    }
    Ok(crate::decode::sample_rgba(w, h, max_dim, at).0)
}
