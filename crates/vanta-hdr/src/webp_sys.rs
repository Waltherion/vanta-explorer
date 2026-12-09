//! The system libwebp's one-call encoders, declared by hand: they take a pixel pointer, sizes and
//! a quality, and hand back a buffer, so there is no struct whose layout could drift between
//! versions. The library is found by build.rs.

use std::os::raw::{c_int, c_void};

/// The largest width or height a WebP can have.
pub const MAX_DIMENSION: u32 = 16383;

#[link(name = "webp")]
unsafe extern "C" {
    fn WebPEncodeRGB(rgb: *const u8, width: c_int, height: c_int, stride: c_int, quality: f32, output: *mut *mut u8) -> usize;
    fn WebPEncodeRGBA(rgba: *const u8, width: c_int, height: c_int, stride: c_int, quality: f32, output: *mut *mut u8) -> usize;
    fn WebPEncodeLosslessRGB(rgb: *const u8, width: c_int, height: c_int, stride: c_int, output: *mut *mut u8) -> usize;
    fn WebPEncodeLosslessRGBA(rgba: *const u8, width: c_int, height: c_int, stride: c_int, output: *mut *mut u8) -> usize;
    fn WebPFree(ptr: *mut c_void);
}

/// A whole WebP file (RIFF, WEBP, and the picture's chunks) of `pixels`, tightly packed rows of
/// RGB or, with `alpha`, RGBA. Lossy at `quality` (0 to 100) unless `lossless`. `None` when
/// libwebp refuses, which it does for a picture too large for the format, or out of memory.
pub fn encode(pixels: &[u8], w: u32, h: u32, alpha: bool, quality: u8, lossless: bool) -> Option<Vec<u8>> {
    let n = if alpha { 4 } else { 3 };
    if w == 0 || h == 0 || w > MAX_DIMENSION || h > MAX_DIMENSION || pixels.len() != w as usize * h as usize * n {
        return None;
    }
    let (wi, hi, stride) = (w as c_int, h as c_int, (w as usize * n) as c_int);
    let q = quality.min(100) as f32;
    let mut out: *mut u8 = std::ptr::null_mut();
    // SAFETY: `pixels` holds `h` rows of `stride` bytes, checked above, and libwebp only reads
    // them. What it allocates into `out` is copied and then given back with WebPFree.
    unsafe {
        let len = match (alpha, lossless) {
            (false, false) => WebPEncodeRGB(pixels.as_ptr(), wi, hi, stride, q, &mut out),
            (true, false) => WebPEncodeRGBA(pixels.as_ptr(), wi, hi, stride, q, &mut out),
            (false, true) => WebPEncodeLosslessRGB(pixels.as_ptr(), wi, hi, stride, &mut out),
            (true, true) => WebPEncodeLosslessRGBA(pixels.as_ptr(), wi, hi, stride, &mut out),
        };
        if out.is_null() {
            return None;
        }
        let bytes = (len > 0).then(|| std::slice::from_raw_parts(out, len).to_vec());
        WebPFree(out.cast());
        bytes
    }
}
