//! Video first-frame decode for thumbnails and the preview pane.
//!
//! The color rules for video frames:
//! - Read transfer/primaries/range from the DECODED FRAME, not the container; containers
//!   routinely lie or say nothing.
//! - Full-range flag matters: AV1 files from many encoders ARE full range, and treating them as
//!   limited lifts black and dulls white.
//! - PQ/HLG frames must be linearized, or the thumbnail comes out gray/washed. The same
//!   failure an ffmpeg thumbnail without zscale+tonemap shows.
//!
//! Pixel-format plumbing is delegated to swscale (every YUV layout, bit depth and matrix in
//! one battle-tested place); we keep the transfer-function and primaries knowledge.

use crate::color::{Primaries, Tf};
use crate::decode::{linearise_rgba, DecodeError, HdrImage};
use ffmpeg_next as ffmpeg;
use std::path::Path;
use std::sync::Once;

static INIT: Once = Once::new();

/// A media file's picture size (its best video stream) and length, read from its header
/// without decoding a frame: for a file manager's columns. Audio files have a length and no
/// size; a picture file ffmpeg can read has a size and no length. A video has its frames per
/// second too.
pub fn media_info(path: &Path) -> Option<super::MediaInfo> {
    INIT.call_once(|| {
        ffmpeg::init().ok();
        ffmpeg::util::log::set_level(ffmpeg::util::log::Level::Error);
    });
    let ictx = ffmpeg::format::input(&path).ok()?;
    let stream = ictx.streams().best(ffmpeg::media::Type::Video);
    let size = stream.as_ref().and_then(|s| {
        let p = s.parameters();
        // SAFETY: the parameters belong to the stream, alive as long as `ictx`.
        let (w, h) = unsafe { ((*p.as_ptr()).width, (*p.as_ptr()).height) };
        (w > 0 && h > 0).then_some((w as u32, h as u32))
    });
    // The average rate, as ffprobe's avg_frame_rate; a stream that leaves it out has the base
    // rate (r_frame_rate). A still picture in a video container (cover art) has neither.
    let fps = stream.as_ref().and_then(|s| {
        [s.avg_frame_rate(), s.rate()].into_iter().find_map(|r| {
            let fps = f64::from(r.numerator()) / f64::from(r.denominator());
            (r.denominator() > 0 && fps.is_finite() && fps > 0.0 && fps < 1000.0).then_some(fps)
        })
    });
    let d = ictx.duration();
    let secs = (d > 0).then(|| d as f64 / ffmpeg::ffi::AV_TIME_BASE as f64);
    (size.is_some() || secs.is_some()).then_some(super::MediaInfo { size, secs, fps })
}

/// The best video stream's color, as ffprobe gives it (`color_transfer`, `color_primaries`), and
/// its light levels when the container carries them (MaxCLL, the mastering display's peak). Read
/// from the stream's parameters, which opening the file fills in from the first frames; the
/// decode above goes by the frame itself, and for a column the stream's word is enough.
pub fn color_info(path: &Path) -> Option<super::ColorInfo> {
    use ffmpeg::ffi::{av_packet_side_data_get, AVPacketSideDataType};
    INIT.call_once(|| {
        ffmpeg::init().ok();
        ffmpeg::util::log::set_level(ffmpeg::util::log::Level::Error);
    });
    let ictx = ffmpeg::format::input(&path).ok()?;
    let stream = ictx.streams().best(ffmpeg::media::Type::Video)?;
    let p = stream.parameters();
    // SAFETY: the parameters and their side data belong to the stream, alive as long as `ictx`;
    // each block is checked for the size of what is read from it.
    unsafe {
        let par = &*p.as_ptr();
        let side = |kind: AVPacketSideDataType, need: usize| -> Option<&[u8]> {
            let sd = av_packet_side_data_get(par.coded_side_data, par.nb_coded_side_data, kind);
            if sd.is_null() || (*sd).data.is_null() || (*sd).size < need {
                return None;
            }
            Some(std::slice::from_raw_parts((*sd).data, (*sd).size))
        };
        // AVContentLightMetadata: two unsigned ints, MaxCLL first, in nits.
        let max_cll = side(AVPacketSideDataType::AV_PKT_DATA_CONTENT_LIGHT_LEVEL, 8)
            .map(|d| u32::from_ne_bytes(d[..4].try_into().unwrap_or_default()))
            .filter(|v| *v > 0)
            .map(|v| v as f32);
        // AVMasteringDisplayMetadata: eight rationals (primaries and white point), min and max
        // luminance as rationals, then has_primaries and has_luminance.
        let mastering = side(AVPacketSideDataType::AV_PKT_DATA_MASTERING_DISPLAY_METADATA, 88).and_then(|d| {
            let int = |at: usize| i32::from_ne_bytes(d[at..at + 4].try_into().unwrap_or_default());
            let (num, den, has_luminance) = (int(72), int(76), int(84));
            (has_luminance != 0 && den > 0 && num > 0).then(|| num as f32 / den as f32)
        });
        Some(super::colorinfo::from_stream(par.color_primaries as u16, par.color_trc as u16, max_cll, mastering))
    }
}

pub fn decode_first_frame(path: &Path, max_dim: u32, page: u32) -> Result<HdrImage, DecodeError> {
    INIT.call_once(|| {
        ffmpeg::init().ok();
        // Decoder chatter (SEI warnings etc.) is noise at thumbnail volume.
        ffmpeg::util::log::set_level(ffmpeg::util::log::Level::Error);
    });

    let mut ictx = ffmpeg::format::input(&path).map_err(|e| DecodeError::Io(e.to_string()))?;

    let stream = ictx
        .streams()
        .best(ffmpeg::media::Type::Video)
        .ok_or_else(|| DecodeError::Unsupported("no video stream".into()))?;
    let stream_index = stream.index();

    let ctx = ffmpeg::codec::context::Context::from_parameters(stream.parameters())
        .map_err(|e| DecodeError::Decode(e.to_string()))?;
    let mut decoder = ctx
        .decoder()
        .video()
        .map_err(|e| DecodeError::Decode(e.to_string()))?;

    // Seek ~1s in when the file is long enough: frame zero of real footage is often a black
    // fade-in, which makes a useless thumbnail. Failure is fine; we just take frame zero.
    let duration = ictx.duration(); // AV_TIME_BASE units, negative when unknown
    let total_pages = if duration > 0 { 100 } else { 1 };
    if duration > 0 {
        let ts = if page > 0 {
            let pct = (page.min(100) as f64) / 100.0;
            (duration as f64 * pct) as i64
        } else if duration > 3 * ffmpeg::ffi::AV_TIME_BASE as i64 {
            ffmpeg::ffi::AV_TIME_BASE as i64
        } else {
            0
        };
        if ts > 0 {
            let _ = ictx.seek(ts, ..ts);
        }
    }

    // Pull packets until one frame comes out.
    let mut frame = ffmpeg::util::frame::Video::empty();
    let mut got = false;
    for (s, packet) in ictx.packets() {
        if s.index() != stream_index {
            continue;
        }
        if decoder.send_packet(&packet).is_err() {
            continue;
        }
        if decoder.receive_frame(&mut frame).is_ok() {
            got = true;
            break;
        }
    }
    if !got {
        // Flush: short files may need the EOF drain.
        let _ = decoder.send_eof();
        got = decoder.receive_frame(&mut frame).is_ok();
    }
    if !got {
        return Err(DecodeError::Decode("no decodable frame".into()));
    }

    // --- color metadata, from the frame ---
    use ffmpeg::util::color;
    let tf = match frame.color_transfer_characteristic() {
        color::TransferCharacteristic::SMPTE2084 => Tf::Pq,
        color::TransferCharacteristic::ARIB_STD_B67 => Tf::Hlg,
        color::TransferCharacteristic::Linear => Tf::Linear,
        _ => Tf::Srgb,
    };
    let primaries = match frame.color_primaries() {
        color::Primaries::BT2020 => Primaries::Bt2020,
        color::Primaries::SMPTE431 | color::Primaries::SMPTE432 => Primaries::DisplayP3,
        _ => Primaries::Bt709,
    };
    let full_range = frame.color_range() == color::Range::JPEG;
    let src_space = frame.color_space();

    // --- fit within max_dim while scaling; swscale does both in one pass ---
    let (w, h) = (frame.width(), frame.height());
    let (dw, dh) = if max_dim > 0 && (w > max_dim || h > max_dim) {
        let s = max_dim as f32 / w.max(h) as f32;
        (
            ((w as f32 * s) as u32).max(1),
            ((h as f32 * s) as u32).max(1),
        )
    } else {
        (w, h)
    };

    let mut scaler = ffmpeg::software::scaling::Context::get(
        frame.format(),
        w,
        h,
        ffmpeg::format::Pixel::RGBA64LE, // 16-bit so >8-bit HDR survives
        dw,
        dh,
        ffmpeg::software::scaling::Flags::BILINEAR,
    )
    .map_err(|e| DecodeError::Decode(e.to_string()))?;

    // swscale defaults to BT.601 coefficients; tell it the actual matrix and range or
    // BT.2020/BT.709 material shifts in hue. (sws_setColorspaceDetails is not wrapped by
    // ffmpeg-next, so this goes through the sys layer.)
    unsafe {
        use ffmpeg::ffi::*;
        let cs = match src_space {
            color::Space::BT2020NCL | color::Space::BT2020CL => SWS_CS_BT2020,
            color::Space::BT470BG | color::Space::SMPTE170M => SWS_CS_ITU601,
            _ => SWS_CS_ITU709,
        };
        sws_setColorspaceDetails(
            scaler.as_mut_ptr(),
            sws_getCoefficients(cs),
            full_range as i32,
            sws_getCoefficients(cs), // dst matrix unused for RGB output
            1,                       // RGB is always full range
            0,
            1 << 16,
            1 << 16,
        );
    }

    let mut rgb = ffmpeg::util::frame::Video::empty();
    scaler
        .run(&frame, &mut rgb)
        .map_err(|e| DecodeError::Decode(e.to_string()))?;

    // RGBA64LE, respecting the stride swscale may pad rows with.
    let stride = rgb.stride(0);
    let data = rgb.data(0);
    let mut encoded = vec![0.0f32; dw as usize * dh as usize * 4];
    for y in 0..dh as usize {
        let row = &data[y * stride..];
        for x in 0..dw as usize {
            for c in 0..4 {
                let i = (x * 4 + c) * 2;
                let v = u16::from_le_bytes([row[i], row[i + 1]]);
                encoded[(y * dw as usize + x) * 4 + c] = v as f32 / 65535.0;
            }
        }
    }

    let linear = linearise_rgba(&encoded, tf, true);
    let mut img = HdrImage::from_linear_f32(dw, dh, &linear, tf, primaries);
    img.pages = total_pages;
    Ok(img)
}
