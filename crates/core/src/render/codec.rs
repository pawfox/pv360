//! JPEG encode (for the panel) and decode (for media frames), plus the
//! rotation and brightness applied on the way out.

use super::canvas::Canvas;
use crate::protocol::MAX_FRAME_BYTES;
use jpeg_encoder::{ColorType, Encoder, QuantizationTableType, SamplingFactor};
use zune_jpeg::JpegDecoder;
use zune_jpeg::zune_core::bytestream::ZCursor;
use zune_jpeg::zune_core::colorspace::ColorSpace;
use zune_jpeg::zune_core::options::DecoderOptions;

#[derive(Default)]
pub struct Codec {
    scratch: Vec<u8>,
}

impl Codec {
    /// Rotate (clockwise, degrees), scale brightness (0–100 %) and encode.
    /// Falls back to lower qualities if the frame would exceed the firmware limit.
    pub fn encode(&mut self, cv: &Canvas, rotation: u16, brightness: u8, quality: u8) -> Vec<u8> {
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
        let mut q = quality;
        loop {
            let out = encode_rgb(src, ow as u16, oh as u16, q);
            if out.len() < MAX_FRAME_BYTES || q <= 30 {
                return out;
            }
            q = q.saturating_sub(15).max(30);
        }
    }
}

pub fn encode_rgb(rgb: &[u8], w: u16, h: u16, quality: u8) -> Vec<u8> {
    let mut out = Vec::with_capacity(96 * 1024);
    let mut enc = Encoder::new(&mut out, quality);
    // Full-resolution chroma: subsampling makes coloured text edges fringe.
    enc.set_sampling_factor(SamplingFactor::F_1_1);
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
        90 => {
            // dst is h×w: dst(x', y') = src(y', h-1-x')
            for y in 0..h {
                for x in 0..w {
                    let s = (y * w + x) * 3;
                    let (dx, dy) = (h - 1 - y, x);
                    let d = (dy * h + dx) * 3;
                    dst[d..d + 3].copy_from_slice(&src[s..s + 3]);
                }
            }
        }
        180 => {
            let n = w * h;
            for i in 0..n {
                let (s, d) = (i * 3, (n - 1 - i) * 3);
                dst[d..d + 3].copy_from_slice(&src[s..s + 3]);
            }
        }
        270 => {
            for y in 0..h {
                for x in 0..w {
                    let s = (y * w + x) * 3;
                    let (dx, dy) = (y, w - 1 - x);
                    let d = (dy * h + dx) * 3;
                    dst[d..d + 3].copy_from_slice(&src[s..s + 3]);
                }
            }
        }
        _ => dst[..src.len()].copy_from_slice(src),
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
    }

    #[test]
    fn jpeg_roundtrip() {
        let mut cv = Canvas::new(480, 480);
        cv.fill(crate::config::Rgba::rgb(200, 40, 90));
        let j = Codec::default().encode(&cv, 90, 100, 90);
        assert_eq!(crate::protocol::jpeg_dimensions(&j), Some((480, 480)));
        let mut out = vec![0; 480 * 480 * 3];
        decode_into(&j, &mut out, 480, 480).unwrap();
        assert!((out[0] as i32 - 200).abs() < 6 && (out[1] as i32 - 40).abs() < 6);
    }
}
