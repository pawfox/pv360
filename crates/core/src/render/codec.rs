//! JPEG encode (for the panel) and decode (for media frames), plus the
//! rotation and brightness applied on the way out.

use super::canvas::Canvas;
use jpeg_encoder::{ChromaSubsamplingMethod, ColorType, Encoder, QuantizationTableType, SamplingFactor};
use zune_jpeg::JpegDecoder;
use zune_jpeg::zune_core::bytestream::ZCursor;
use zune_jpeg::zune_core::colorspace::ColorSpace;
use zune_jpeg::zune_core::options::DecoderOptions;

/// How a frame has to be encoded.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct JpegFormat {
    pub quality: u8,
    /// Colour at full resolution (4:4:4) instead of half (4:2:0).
    pub full_chroma: bool,
    /// Frames must stay below this; `Codec` lowers the quality until they do.
    pub max_bytes: usize,
}

const MIN_QUALITY: u8 = 30;

#[derive(Default)]
pub struct Codec {
    scratch: Vec<u8>,
    /// Set if the last frame was too large at the quality asked for.
    fitted: Option<Fitted>,
}

/// What it took to get a frame below its size limit.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Fitted {
    quality: u8,
    bytes: usize,
    limit: usize,
}

/// The quality at which a frame that took `bytes` at quality `q` ought to fit.
fn lower_quality(q: u8, bytes: usize, limit: usize) -> u8 {
    // A quality stands for a scale: how coarse the quantization is.
    let q_f = q as f32;
    let scale = if q < 50 { 5000.0 / q_f } else { (200.0 - 2.0 * q_f).max(1.0) };
    let scale = scale * (bytes as f32 / limit as f32).powf(1.5);
    let new = if scale > 100.0 { 5000.0 / scale } else { 100.0 - scale / 2.0 };
    (new as u8).min(q - 1).max(MIN_QUALITY)
}

impl Codec {
    /// Rotate (clockwise, degrees), scale brightness (0–100 %) and encode.
    pub fn encode(&mut self, cv: &Canvas, rotation: u16, brightness: u8, f: &JpegFormat) -> Vec<u8> {
        let (w, h) = (cv.w, cv.h);
        let needs_copy = rotation != 0 || brightness < 100;
        let src: &[u8] = if needs_copy {
            self.scratch.resize(cv.px.len(), 0);
            rotate_into(&cv.px, &mut self.scratch, w, h, rotation);
            if brightness < 100 {
                let k = (brightness as u32 * 256) / 100;
                for v in self.scratch.iter_mut() {
                    *v = ((*v as u32 * k) >> 8) as u8;
                }
            }
            &self.scratch
        } else {
            &cv.px
        };
        let (ow, oh) = if rotation % 180 == 90 { (h, w) } else { (w, h) };
        // Frames in a row are alike: start from what fitted last time, and creep back
        // up while there is room, instead of searching from the top for each one.
        // With a lot more room (a video gave way to a still picture) start afresh.
        let mut q = match self.fitted {
            Some(last) if f.max_bytes < last.limit * 2 => {
                let room = last.bytes + last.bytes / 16 < f.max_bytes;
                f.quality.min(last.quality + room as u8)
            }
            _ => f.quality,
        };
        loop {
            let out = encode_rgb(src, ow as u16, oh as u16, q, f.full_chroma);
            if out.len() < f.max_bytes || q <= MIN_QUALITY {
                self.fitted = (q < f.quality).then_some(Fitted { quality: q, bytes: out.len(), limit: f.max_bytes });
                return out;
            }
            q = lower_quality(q, out.len(), f.max_bytes);
        }
    }
}

fn encode_rgb(rgb: &[u8], w: u16, h: u16, quality: u8, full_chroma: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(96 * 1024);
    // Baseline with the standard Huffman tables, which is all the panels decode.
    let mut enc = Encoder::new(&mut out, quality);
    if full_chroma {
        // Subsampling makes coloured text edges fringe.
        enc.set_sampling_factor(SamplingFactor::F_1_1);
    } else {
        enc.set_sampling_factor(SamplingFactor::F_2_2);
        enc.set_chroma_subsampling_method(ChromaSubsamplingMethod::Average);
    }
    // The standard chroma table is so coarse that smooth areas turn into visible
    // 8×8 blocks on the panel; give colour the same precision as brightness.
    enc.set_quantization_tables(QuantizationTableType::Default, QuantizationTableType::Flat);
    if let Err(e) = enc.encode(rgb, w, h, ColorType::Rgb) {
        log::error!("JPEG encode failed: {e}");
    }
    out
}

/// Decode a JPEG into a packed RGB buffer of exactly w×h (other sizes fail).
pub fn decode_into(jpeg: &[u8], out: &mut [u8], w: usize, h: usize) -> Result<(), String> {
    let opts = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGB);
    let mut dec = JpegDecoder::new_with_options(ZCursor::new(jpeg), opts);
    dec.decode_headers().map_err(|e| format!("{e:?}"))?;
    let (dw, dh) = dec.dimensions().ok_or("no dimensions")?;
    if dw != w || dh != h {
        return Err(format!("frame is {dw}x{dh}, expected {w}x{h}"));
    }
    dec.decode_into(&mut out[..w * h * 3]).map_err(|e| format!("{e:?}"))
}

/// Decode a JPEG of any size into RGB, returning (w, h, pixels).
pub fn decode_any(jpeg: &[u8]) -> Result<(usize, usize, Vec<u8>), String> {
    let opts = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGB);
    let mut dec = JpegDecoder::new_with_options(ZCursor::new(jpeg), opts);
    let px = dec.decode().map_err(|e| format!("{e:?}"))?;
    let (w, h) = dec.dimensions().ok_or("no dimensions")?;
    Ok((w, h, px))
}

/// Rotate a packed RGB image clockwise by 0/90/180/270 degrees.
pub fn rotate_into(src: &[u8], dst: &mut [u8], w: usize, h: usize, rotation: u16) {
    match rotation {
        // dst is h×w: dst(x', y') = src(y', h-1-x')
        90 => transpose(src, dst, w, h, |x, y| (h - 1 - y, x)),
        180 => {
            let n = w * h;
            for i in 0..n {
                let (s, d) = (i * 3, (n - 1 - i) * 3);
                dst[d..d + 3].copy_from_slice(&src[s..s + 3]);
            }
        }
        270 => transpose(src, dst, w, h, |x, y| (y, w - 1 - x)),
        _ => dst[..src.len()].copy_from_slice(src),
    }
}

/// Copy w×h `src` to h×w `dst`, putting pixel (x, y) at `to(x, y)`. Goes tile by
/// tile: writing whole columns would miss the cache on almost every pixel.
#[inline(always)]
fn transpose(src: &[u8], dst: &mut [u8], w: usize, h: usize, to: impl Fn(usize, usize) -> (usize, usize)) {
    const TILE: usize = 16;
    for ty in (0..h).step_by(TILE) {
        for tx in (0..w).step_by(TILE) {
            for y in ty..(ty + TILE).min(h) {
                for x in tx..(tx + TILE).min(w) {
                    let s = (y * w + x) * 3;
                    let (dx, dy) = to(x, y);
                    let d = (dy * h + dx) * 3;
                    dst[d..d + 3].copy_from_slice(&src[s..s + 3]);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotate_roundtrip() {
        let (w, h) = (3, 2);
        let src: Vec<u8> = (0..(w * h * 3) as u8).collect();
        let mut a = vec![0; src.len()];
        let mut b = vec![0; src.len()];
        rotate_into(&src, &mut a, w, h, 90);
        rotate_into(&a, &mut b, h, w, 270);
        assert_eq!(src, b);
        rotate_into(&src, &mut a, w, h, 180);
        rotate_into(&a, &mut b, w, h, 180);
        assert_eq!(src, b);
        // 90° clockwise: the top-left pixel ends up top-right.
        rotate_into(&src, &mut a, w, h, 90);
        assert_eq!(&a[(h - 1) * 3..h * 3], &src[0..3]);

        // The same on a size that doesn't divide into whole tiles.
        let (w, h) = (45, 23);
        let src: Vec<u8> = (0..w * h * 3).map(|i| (i % 251) as u8).collect();
        let (mut a, mut b) = (vec![0; src.len()], vec![0; src.len()]);
        rotate_into(&src, &mut a, w, h, 90);
        rotate_into(&a, &mut b, h, w, 90);
        rotate_into(&b, &mut a, w, h, 180);
        assert_eq!(src, a);
    }

    const COOLER: JpegFormat = JpegFormat { quality: 90, full_chroma: true, max_bytes: usize::MAX };

    #[test]
    fn jpeg_roundtrip() {
        let mut cv = Canvas::new(480, 480);
        cv.fill(crate::config::Rgba::rgb(200, 40, 90));
        let j = Codec::default().encode(&cv, 90, 100, &COOLER);
        assert_eq!(crate::protocol::jpeg_dimensions(&j), Some((480, 480)));
        let mut out = vec![0; 480 * 480 * 3];
        decode_into(&j, &mut out, 480, 480).unwrap();
        assert!((out[0] as i32 - 200).abs() < 6 && (out[1] as i32 - 40).abs() < 6);
    }

    /// (marker, payload) of every segment before the image data.
    fn segments(j: &[u8]) -> Vec<(u8, &[u8])> {
        let (mut v, mut i) = (Vec::new(), 2);
        while j[i + 1] != 0xDA {
            let len = u16::from_be_bytes([j[i + 2], j[i + 3]]) as usize;
            v.push((j[i + 1], &j[i + 4..i + 2 + len]));
            i += 2 + len;
        }
        v
    }

    /// The bar only decodes baseline JPEGs with the standard Huffman tables and
    /// 8-bit quantisation tables; anything else shows as garbage or not at all.
    #[test]
    fn frames_stay_within_what_the_screen_decodes() {
        // Code counts and values of the standard luma DC table (JPEG spec, table K.3).
        const DC: [u8; 28] = [0, 1, 5, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11];
        let mut cv = Canvas::new(1920, 462);
        cv.gradient(crate::config::Rgba::rgb(250, 10, 90), crate::config::Rgba::BLACK, 30.0, false);
        for (full_chroma, luma_sampling) in [(false, 0x22), (true, 0x11)] {
            for quality in [MIN_QUALITY, 88, 100] {
                let j = Codec::default().encode(&cv, 90, 100, &JpegFormat { quality, full_chroma, max_bytes: 512 << 10 });
                assert_eq!(crate::protocol::jpeg_dimensions(&j), Some((462, 1920)));
                assert!(j.len() < 512 << 10);
                let seg = segments(&j);
                let sof: Vec<_> = seg.iter().filter(|s| (0xC0..=0xCF).contains(&s.0) && s.0 != 0xC4).collect();
                assert_eq!((sof.len(), sof[0].0), (1, 0xC0), "not baseline");
                assert_eq!(sof[0].1[7], luma_sampling);
                assert!(seg.iter().filter(|s| s.0 == 0xDB).all(|s| s.1.len() == 65 && s.1[0] >> 4 == 0), "16-bit tables");
                let huffman: Vec<_> = seg.iter().filter(|s| s.0 == 0xC4).map(|s| (s.1[0], s.1.len())).collect();
                assert_eq!(huffman, [(0x00, 29), (0x10, 179), (0x01, 29), (0x11, 179)], "custom Huffman tables");
                assert_eq!(seg.iter().find(|s| s.0 == 0xC4).unwrap().1[1..], DC);
            }
        }
    }

    #[test]
    fn lowering_the_quality() {
        for q in MIN_QUALITY + 1..=100 {
            for (bytes, limit) in [(100, 100), (101, 100), (200, 100), (90_000, 1)] {
                let new = lower_quality(q, bytes, limit);
                assert!((MIN_QUALITY..q).contains(&new), "{q} {bytes}/{limit}: {new}");
            }
        }
        // The further off, the bigger the step.
        assert!(lower_quality(88, 150, 100) < lower_quality(88, 110, 100));
    }

    #[test]
    fn quality_follows_the_size_limit() {
        // Noise compresses badly, so it can't fit at full quality.
        let mut cv = Canvas::new(480, 480);
        let mut x = 1u32;
        cv.px.fill_with(|| {
            x = x.wrapping_mul(1664525).wrapping_add(1013904223);
            (x >> 24) as u8
        });
        let mut codec = Codec::default();
        let free = codec.encode(&cv, 0, 100, &COOLER).len();
        assert_eq!(codec.fitted, None);
        let tight = JpegFormat { max_bytes: free * 2 / 3, ..COOLER };
        assert!(codec.encode(&cv, 0, 100, &tight).len() < tight.max_bytes);
        let q = codec.fitted.expect("had to lower the quality").quality;
        // It settles as high as the limit allows and stays there while frames look alike.
        for _ in 0..COOLER.quality {
            assert!(codec.encode(&cv, 0, 100, &tight).len() < tight.max_bytes);
        }
        let settled = codec.fitted.unwrap();
        assert!(settled.quality >= q && settled.bytes * 10 > tight.max_bytes * 9, "{settled:?} of {}", tight.max_bytes);
        codec.encode(&cv, 0, 100, &tight);
        assert_eq!(codec.fitted, Some(settled));
        // A still picture has room for more, and gets it at once.
        let still = JpegFormat { max_bytes: usize::MAX, ..tight };
        assert_eq!(codec.encode(&cv, 0, 100, &still).len(), free);
        // Simpler frames bring the quality back step by step.
        codec.encode(&cv, 0, 100, &tight);
        cv.fill(crate::config::Rgba::BLACK);
        for _ in 0..COOLER.quality - MIN_QUALITY {
            codec.encode(&cv, 0, 100, &tight);
        }
        assert_eq!(codec.fitted, None);
    }
}
