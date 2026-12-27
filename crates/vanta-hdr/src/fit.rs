//! Bringing a picture down to the size it is shown at.

use half::f16;
use rayon::prelude::*;

use crate::HdrImage;

/// `img` brought down to the smallest size that still covers a `cover` screen the way the
/// shader fits it (filling it, cut at the sides that stick out), each new pixel the average of
/// the old ones under it. Averaged in linear light, which is what the pixels are, so fine detail
/// turns into its true mean rather than shimmering, as it did when the graphics card took
/// every few pixels of the whole picture. Never made bigger; one only a little too big is left.
pub fn shrink_to_cover(img: HdrImage, cover: (u32, u32)) -> HdrImage {
    let (sw, sh) = cover;
    if sw == 0 || sh == 0 || img.w == 0 || img.h == 0 {
        return img;
    }
    let scale = (sw as f64 / img.w as f64).max(sh as f64 / img.h as f64);
    if scale >= 0.9 {
        return img;
    }
    let tw = ((img.w as f64 * scale).ceil() as u32).clamp(1, img.w);
    let th = ((img.h as f64 * scale).ceil() as u32).clamp(1, img.h);
    averaged(img, tw, th)
}

/// `img` made smaller so its longest side is `longest` pixels, for a file of its own: averaged in
/// linear light as above, and where it can be seen through, each color counted by how much of it
/// shows, so what is clear does not tint the edge beside it. One no larger than that is left.
pub fn shrink_to(mut img: HdrImage, longest: u32) -> HdrImage {
    let most = img.w.max(img.h);
    if longest == 0 || most <= longest {
        return img;
    }
    let scale = longest as f64 / most as f64;
    let size = |v: u32| ((v as f64 * scale).round() as u32).clamp(1, longest);
    let (tw, th) = (size(img.w), size(img.h));
    let clear = img.rgba16f.par_iter().skip(3).step_by(4).any(|a| a.to_f32() < 0.998);
    let weigh = |img: &mut HdrImage, by: fn(f32) -> f32| {
        img.rgba16f.par_chunks_mut(4).for_each(|px| {
            let k = by(px[3].to_f32());
            for c in &mut px[..3] {
                *c = f16::from_f32(c.to_f32() * k);
            }
        });
    };
    if clear {
        weigh(&mut img, |a| a);
    }
    let mut out = averaged(img, tw, th);
    if clear {
        weigh(&mut out, |a| if a > 0.0 { 1.0 / a } else { 0.0 });
    }
    out
}

/// `img` at `tw` x `th`, no larger than it is: each new pixel the average of those under it.
fn averaged(img: HdrImage, tw: u32, th: u32) -> HdrImage {
    let (iw, ih) = (img.w as usize, img.h as usize);
    // Which source columns (or rows) each new one covers, and how much of each.
    let spans = |from: usize, to: usize| -> Vec<(usize, Vec<f32>)> {
        let step = from as f64 / to as f64;
        (0..to)
            .map(|i| {
                let (a, b) = (i as f64 * step, ((i + 1) as f64 * step).min(from as f64));
                let first = a.floor() as usize;
                let last = (b.ceil() as usize).min(from).max(first + 1);
                let w: Vec<f32> = (first..last).map(|c| ((b.min(c as f64 + 1.0) - a.max(c as f64)).max(0.0) / step) as f32).collect();
                (first, w)
            })
            .collect()
    };
    let cols = spans(iw, tw as usize);
    let rows = spans(ih, th as usize);
    let src = &img.rgba16f;
    let mut out = vec![f16::ZERO; tw as usize * th as usize * 4];
    out.par_chunks_mut(tw as usize * 4).zip(rows.par_iter()).for_each(|(line, (first_row, row_w))| {
        let mut acc = vec![0.0f32; tw as usize * 4];
        for (k, &wy) in row_w.iter().enumerate() {
            let y = first_row + k;
            let src_row = &src[y * iw * 4..(y + 1) * iw * 4];
            for (x, (first_col, col_w)) in cols.iter().enumerate() {
                let mut px = [0.0f32; 4];
                for (j, &wx) in col_w.iter().enumerate() {
                    let s = &src_row[(first_col + j) * 4..(first_col + j) * 4 + 4];
                    for c in 0..4 {
                        px[c] += s[c].to_f32() * wx;
                    }
                }
                for c in 0..4 {
                    acc[x * 4 + c] += px[c] * wy;
                }
            }
        }
        for (o, v) in line.iter_mut().zip(acc) {
            *o = f16::from_f32(v);
        }
    });
    HdrImage { w: tw, h: th, rgba16f: out, ..img }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat(w: u32, h: u32, v: f32) -> HdrImage {
        HdrImage { w, h, rgba16f: vec![f16::from_f32(v); w as usize * h as usize * 4], hdr: false, kind: crate::HdrKind::Sdr, primaries: crate::Primaries::Bt709, pages: 1 }
    }

    #[test]
    fn a_picture_shrinks_to_its_longest_side() {
        let img = shrink_to(flat(4000, 3000, 0.5), 1000);
        assert_eq!((img.w, img.h), (1000, 750));
        assert!(img.valid() && (img.rgba16f[0].to_f32() - 0.5).abs() < 0.01);
        let img = shrink_to(flat(30, 4000, 0.5), 100);
        assert_eq!((img.w, img.h), (1, 100));
        let img = shrink_to(flat(400, 300, 0.5), 1000);
        assert_eq!((img.w, img.h), (400, 300), "never made larger");

        // White beside clear black: half of each is white that half shows, not gray.
        let mut img = flat(4, 1, 1.0);
        img.rgba16f[..4].copy_from_slice(&[f16::ZERO; 4]);
        let img = shrink_to(img, 2);
        assert!((img.rgba16f[0].to_f32() - 1.0).abs() < 0.01 && (img.rgba16f[3].to_f32() - 0.5).abs() < 0.01);
    }

    #[test]
    fn a_big_picture_comes_down_to_just_cover_the_screen() {
        // 8000 x 4000 on a 3840 x 2160 screen: the height decides, 2160 / 4000.
        let img = shrink_to_cover(flat(8000, 4000, 0.5), (3840, 2160));
        assert_eq!((img.w, img.h), (4320, 2160));
        assert!(img.w >= 3840 && img.h >= 2160, "still covers the screen");
        assert!(img.rgba16f.iter().all(|v| (v.to_f32() - 0.5).abs() < 1e-3), "an even picture stays even");
    }

    #[test]
    fn a_picture_the_screen_needs_whole_is_left_as_it_is() {
        let img = shrink_to_cover(flat(3840, 2160, 0.25), (3840, 2160));
        assert_eq!((img.w, img.h), (3840, 2160));
        let img = shrink_to_cover(flat(1920, 1080, 0.25), (3840, 2160));
        assert_eq!((img.w, img.h), (1920, 1080), "never made bigger");
        let img = shrink_to_cover(flat(4000, 2000, 0.25), (0, 0));
        assert_eq!((img.w, img.h), (4000, 2000), "an unknown screen changes nothing");
    }

    #[test]
    fn stripes_finer_than_a_pixel_average_to_their_mean() {
        // One-pixel black and white columns, halved: every new pixel is half of each.
        let (w, h) = (400u32, 100u32);
        let mut img = flat(w, h, 0.0);
        for y in 0..h as usize {
            for x in (0..w as usize).step_by(2) {
                for c in 0..3 {
                    img.rgba16f[(y * w as usize + x) * 4 + c] = f16::from_f32(1.0);
                }
            }
        }
        let out = shrink_to_cover(img, (100, 25));
        assert_eq!((out.w, out.h), (100, 25));
        for v in out.rgba16f.chunks_exact(4) {
            assert!((v[0].to_f32() - 0.5).abs() < 1e-2, "{}", v[0].to_f32());
        }
    }
}
