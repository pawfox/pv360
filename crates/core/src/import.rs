//! Import images, GIFs and videos into media packs (GUI/CLI side only; the
//! daemon is built without this module and its image-decoding dependencies).
//!
//! Every frame is scaled to the display once, here, and stored as a JPEG, so the
//! daemon never resizes or decodes GIFs at playback time.

use crate::Display;
use crate::config::Rgba;
use crate::media::{self, MediaInfo, Shape};
use crate::render::{Canvas, Codec, JpegFormat};
use fast_image_resize::images::Image;
use fast_image_resize::{FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer};
use image::AnimationDecoder;
use std::io::{BufReader, Read};
use std::path::Path;
use std::process::{Command, Stdio};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum Fit {
    /// Fill the screen, cropping the edges.
    #[default]
    Cover,
    /// Show the whole picture, letterboxed.
    Contain,
    /// Distort to fill.
    Stretch,
}

impl Fit {
    pub const ALL: [Fit; 3] = [Fit::Cover, Fit::Contain, Fit::Stretch];
    pub fn label(self) -> &'static str {
        match self {
            Fit::Cover => "Fill (crop)",
            Fit::Contain => "Fit (letterbox)",
            Fit::Stretch => "Stretch",
        }
    }
}

#[derive(Clone, Debug)]
pub struct ImportOptions {
    /// The display to import for, and how it is mounted.
    pub display: Display,
    pub rotation: u16,
    pub fit: Fit,
    /// Letterbox / transparency colour.
    pub background: Rgba,
    pub max_frames: usize,
    /// Frame rate for videos.
    pub video_fps: u32,
    pub quality: u8,
    /// Smooth away GIF dither dots (only applied when dithering is detected).
    pub smooth: bool,
}

impl ImportOptions {
    pub fn new(display: Display, rotation: u16) -> Self {
        let quality = if display.is_cooler() { 97 } else { 90 };
        ImportOptions { display, rotation, fit: Fit::Cover, background: Rgba::BLACK, max_frames: 900, video_fps: 24, quality, smooth: true }
    }

    fn encoder(&self) -> FrameEncoder {
        FrameEncoder { codec: Codec::default(), display: self.display, quality: self.quality, turn: Shape::of(self.display, self.rotation).turn }
    }
}

/// Turns upright pictures into frames that can go to the panel as they are.
struct FrameEncoder {
    codec: Codec,
    display: Display,
    quality: u8,
    turn: u16,
}

impl FrameEncoder {
    /// `frame_ms` is how long the frame is shown; None for a still picture.
    fn encode(&mut self, cv: &Canvas, frame_ms: Option<u32>) -> Vec<u8> {
        let max_bytes = self.display.max_frame_bytes(frame_ms.map(|ms| ms as f32));
        // Always half-resolution colour for the screen: every model takes it.
        let f = JpegFormat { quality: self.quality, full_chroma: self.display.is_cooler(), max_bytes };
        self.codec.encode(cv, self.turn, 100, &f)
    }
}

const VIDEO_EXT: &[&str] = &["mp4", "mkv", "webm", "mov", "avi", "m4v", "flv", "wmv", "mpg", "mpeg", "ts", "gifv", "3gp"];

pub fn is_video(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| VIDEO_EXT.contains(&e.to_ascii_lowercase().as_str()))
}

pub fn ffmpeg_available() -> bool {
    Command::new("ffmpeg").arg("-version").stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success())
}

/// Default pack name for a file: its stem, made filesystem-safe and unique.
pub fn suggest_name(display: Display, path: &Path) -> String {
    let stem = crate::paths::sanitize_name(&path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default());
    let mut name = stem.clone();
    let mut i = 2;
    while crate::paths::media_file(display, &name).exists() {
        name = format!("{stem} {i}");
        i += 1;
    }
    name
}

/// Import `path` as media pack `name`. `progress` receives 0..1.
pub fn import(path: &Path, name: &str, opts: &ImportOptions, progress: &mut dyn FnMut(f32)) -> Result<MediaInfo, String> {
    let name = crate::paths::sanitize_name(name);
    let frames = if is_video(path) { import_video(path, opts, progress)? } else { import_image(path, opts, progress)? };
    if frames.is_empty() {
        return Err("no frames could be decoded".into());
    }
    let out = crate::paths::media_file(opts.display, &name);
    media::write_pack(&out, Shape::of(opts.display, opts.rotation), &frames).map_err(|e| format!("writing {}: {e}", out.display()))?;
    progress(1.0);
    media::info(opts.display, &name).ok_or_else(|| "pack written but unreadable".into())
}

fn import_image(path: &Path, opts: &ImportOptions, progress: &mut dyn FnMut(f32)) -> Result<Vec<(Vec<u8>, u32)>, String> {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    let open = || std::fs::File::open(path).map(BufReader::new).map_err(|e| format!("{}: {e}", path.display()));
    let mut scaler = Scaler::new(opts);
    let mut encoder = opts.encoder();
    let mut out = Vec::new();

    let animated: Option<image::Frames> = match ext.as_str() {
        "gif" => Some(image::codecs::gif::GifDecoder::new(open()?).map_err(|e| e.to_string())?.into_frames()),
        "webp" => {
            let d = image::codecs::webp::WebPDecoder::new(open()?).map_err(|e| e.to_string())?;
            if d.has_animation() { Some(d.into_frames()) } else { None }
        }
        "png" | "apng" => {
            let d = image::codecs::png::PngDecoder::new(open()?).map_err(|e| e.to_string())?;
            if d.is_apng().unwrap_or(false) { Some(d.apng().map_err(|e| e.to_string())?.into_frames()) } else { None }
        }
        _ => None,
    };

    if let Some(frames) = animated {
        let mut dithered = None;
        for (i, f) in frames.enumerate() {
            if i >= opts.max_frames {
                log::warn!("truncated to {} frames", opts.max_frames);
                break;
            }
            let f = f.map_err(|e| format!("frame {i}: {e}"))?;
            let (num, den) = f.delay().numer_denom_ms();
            let mut ms = if den == 0 { 100 } else { num / den };
            // Browsers treat 0–10 ms GIF delays as 100 ms; so do we.
            if ms < 20 {
                ms = 100;
            }
            let buf = f.into_buffer();
            let (w, h) = buf.dimensions();
            let mut raw = buf.into_raw();
            if opts.smooth && ext == "gif" {
                let strength = *dithered.get_or_insert_with(|| dither_strength(&raw, w as usize, h as usize));
                if strength > 0.0 {
                    undither(&mut raw, w as usize, h as usize, strength);
                }
            }
            out.push((encoder.encode(&scaler.scale_rgba(&raw, w, h)?, Some(ms)), ms));
            if i % 4 == 0 {
                progress((i as f32 / opts.max_frames as f32).min(0.95));
            }
        }
        return Ok(out);
    }

    let img = image::ImageReader::open(path)
        .map_err(|e| format!("{}: {e}", path.display()))?
        .with_guessed_format()
        .map_err(|e| e.to_string())?
        .decode()
        .map_err(|e| format!("{}: {e}", path.display()))?
        .to_rgba8();
    let (w, h) = img.dimensions();
    out.push((encoder.encode(&scaler.scale_rgba(img.as_raw(), w, h)?, None), 1000));
    Ok(out)
}

fn import_video(path: &Path, opts: &ImportOptions, progress: &mut dyn FnMut(f32)) -> Result<Vec<(Vec<u8>, u32)>, String> {
    if !ffmpeg_available() {
        return Err("video import needs ffmpeg (sudo apt install ffmpeg)".into());
    }
    let (w, h) = opts.display.canvas(opts.rotation);
    let bg = format!("0x{:02x}{:02x}{:02x}", opts.background.0, opts.background.1, opts.background.2);
    let scale = match opts.fit {
        Fit::Cover => format!("scale={w}:{h}:force_original_aspect_ratio=increase:flags=lanczos,crop={w}:{h}"),
        Fit::Contain => format!("scale={w}:{h}:force_original_aspect_ratio=decrease:flags=lanczos,pad={w}:{h}:(ow-iw)/2:(oh-ih)/2:color={bg}"),
        Fit::Stretch => format!("scale={w}:{h}:flags=lanczos"),
    };
    let fps = opts.video_fps.clamp(1, 60);
    let mut child = Command::new("ffmpeg")
        .args(["-v", "error", "-nostdin", "-i"])
        .arg(path)
        .args(["-an", "-vf", &format!("fps={fps},{scale},format=rgb24"), "-frames:v", &opts.max_frames.to_string()])
        .args(["-f", "rawvideo", "-pix_fmt", "rgb24", "-"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("ffmpeg: {e}"))?;
    let mut stdout = child.stdout.take().unwrap();
    let mut cv = Canvas::new(w, h);
    let mut encoder = opts.encoder();
    let delay = (1000 / fps).max(10);
    let mut out = Vec::new();
    loop {
        match stdout.read_exact(&mut cv.px) {
            Ok(()) => {
                out.push((encoder.encode(&cv, Some(delay)), delay));
                if out.len() % 8 == 0 {
                    progress((out.len() as f32 / opts.max_frames as f32).min(0.95));
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(e) => return Err(format!("reading ffmpeg output: {e}")),
        }
    }
    let status = child.wait().map_err(|e| e.to_string())?;
    if out.is_empty() {
        let mut err = String::new();
        if let Some(mut s) = child.stderr.take() {
            let _ = s.read_to_string(&mut err);
        }
        return Err(format!("ffmpeg produced no frames ({status}): {}", err.trim()));
    }
    Ok(out)
}

fn luma(p: &[u8]) -> i32 {
    (p[0] as i32 * 77 + p[1] as i32 * 150 + p[2] as i32 * 29) >> 8
}

/// How strongly to smooth a GIF frame (colour tolerance for `undither`), 0 = not at all.
///
/// Dithering makes many pixels slightly brighter or darker than both of their
/// horizontal neighbours; flat art, pixel art and smooth photos don't.
fn dither_strength(rgba: &[u8], w: usize, h: usize) -> f32 {
    const TILE: usize = 16;
    if w < TILE + 2 || h < TILE {
        return 0.0;
    }
    let l = |x: usize, y: usize| luma(&rgba[(y * w + x) * 4..(y * w + x) * 4 + 3]);
    let (mut hits, mut dotted, mut tiles) = (0, 0, 0);
    for ty in 0..h / TILE {
        for tx in 0..(w - 2) / TILE {
            let mut n = 0;
            for y in ty * TILE..(ty + 1) * TILE {
                for x in tx * TILE + 1..(tx + 1) * TILE + 1 {
                    let (a, b) = (l(x, y) - l(x - 1, y), l(x, y) - l(x + 1, y));
                    n += (a.signum() == b.signum() && (4..64).contains(&a.abs()) && (4..64).contains(&b.abs())) as usize;
                }
            }
            hits += n;
            tiles += 1;
            dotted += (n * 100 > TILE * TILE * 15) as usize;
        }
    }
    if hits * 100 > tiles * TILE * TILE * 25 {
        28.0 // dots everywhere, e.g. a photo squeezed into 256 colours
    } else if dotted * 10 > tiles {
        10.0 // faint dots in some areas: be gentle so the artwork stays crisp
    } else {
        0.0
    }
}

/// Average out dither dots while keeping real edges: a joint bilateral filter
/// whose range weights come from a blurred copy of the frame, where the dots
/// are already gone but edges between objects remain.
fn undither(rgba: &mut Vec<u8>, w: usize, h: usize, tolerance: f32) {
    const R: i32 = 3;
    let gauss = |sigma: f32| move |dx: i32, dy: i32| (-((dx * dx + dy * dy) as f32) / (2.0 * sigma * sigma)).exp();
    // Range weight by squared colour distance / 64.
    let range: Vec<f32> = (0..256).map(|i| (-(i as f32 * 64.0) / (2.0 * tolerance * tolerance)).exp()).collect();
    let filter = |src: &[u8], guide: Option<&[u8]>, space: &dyn Fn(i32, i32) -> f32| {
        let taps: Vec<(i32, i32, f32)> = (-R..=R).flat_map(|dy| (-R..=R).map(move |dx| (dx, dy))).map(|(dx, dy)| (dx, dy, space(dx, dy))).collect();
        let mut out = src.to_vec();
        for y in 0..h as i32 {
            for x in 0..w as i32 {
                let i = (y as usize * w + x as usize) * 4;
                let (mut acc, mut total) = ([0f32; 3], 0f32);
                for &(dx, dy, s) in &taps {
                    let (nx, ny) = (x + dx, y + dy);
                    if nx < 0 || ny < 0 || nx >= w as i32 || ny >= h as i32 {
                        continue;
                    }
                    let j = (ny as usize * w + nx as usize) * 4;
                    let mut k = s;
                    if let Some(g) = guide {
                        let dist: i32 = (0..3).map(|c| (g[i + c] as i32 - g[j + c] as i32).pow(2)).sum();
                        k *= range[(dist as usize / 64).min(255)];
                    }
                    for c in 0..3 {
                        acc[c] += src[j + c] as f32 * k;
                    }
                    total += k;
                }
                for c in 0..3 {
                    out[i + c] = (acc[c] / total).round() as u8;
                }
            }
        }
        out
    };
    // Faint dots differ less than real detail does, so the frame can guide itself;
    // heavy dots need the blurred guide (which costs some 1–2 px detail).
    let guide = if tolerance < 20.0 { rgba.clone() } else { filter(rgba, None, &gauss(1.2)) };
    *rgba = filter(rgba, Some(&guide), &gauss(1.6));
}

struct Scaler {
    resizer: Resizer,
    fit: Fit,
    bg: Rgba,
    size: (usize, usize),
}

impl Scaler {
    fn new(opts: &ImportOptions) -> Self {
        Scaler { resizer: Resizer::new(), fit: opts.fit, bg: opts.background, size: opts.display.canvas(opts.rotation) }
    }

    /// Composite RGBA over the background colour, then scale to the display.
    fn scale_rgba(&mut self, rgba: &[u8], w: u32, h: u32) -> Result<Canvas, String> {
        let (cw, ch) = self.size;
        let (dw, dh) = (cw as u32, ch as u32);
        let bg = self.bg;
        let mut rgb = Vec::with_capacity((w * h * 3) as usize);
        for p in rgba.as_chunks::<4>().0 {
            let a = p[3] as u32;
            let m = |s: u8, d: u8| ((s as u32 * a + d as u32 * (255 - a) + 127) / 255) as u8;
            rgb.extend_from_slice(&[m(p[0], bg.0), m(p[1], bg.1), m(p[2], bg.2)]);
        }
        let src = Image::from_vec_u8(w, h, rgb, PixelType::U8x3).map_err(|e| e.to_string())?;
        let alg = ResizeOptions::new().resize_alg(ResizeAlg::Convolution(FilterType::CatmullRom));
        match self.fit {
            Fit::Cover | Fit::Stretch => {
                let mut dst = Image::new(dw, dh, PixelType::U8x3);
                let o = if self.fit == Fit::Cover { alg.fit_into_destination(Some((0.5, 0.5))) } else { alg };
                self.resizer.resize(&src, &mut dst, &o).map_err(|e| e.to_string())?;
                Ok(Canvas { w: cw, h: ch, px: dst.into_vec() })
            }
            Fit::Contain => {
                let s = (dw as f32 / w as f32).min(dh as f32 / h as f32);
                let (sw, sh) = (((w as f32 * s).round() as u32).clamp(1, dw), ((h as f32 * s).round() as u32).clamp(1, dh));
                let mut dst = Image::new(sw, sh, PixelType::U8x3);
                self.resizer.resize(&src, &mut dst, &alg).map_err(|e| e.to_string())?;
                let mut out = Canvas::new(cw, ch);
                out.fill(bg);
                let (ox, oy) = ((dw - sw) / 2, (dh - sh) / 2);
                let d = dst.buffer();
                for y in 0..sh {
                    let s0 = (y * sw * 3) as usize;
                    let d0 = (((oy + y) * dw + ox) * 3) as usize;
                    out.px[d0..d0 + (sw * 3) as usize].copy_from_slice(&d[s0..s0 + (sw * 3) as usize]);
                }
                Ok(out)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(f: impl Fn(usize, usize) -> u8) -> Vec<u8> {
        (0..64 * 64).flat_map(|i| [f(i % 64, i / 64); 3].into_iter().chain([255])).collect()
    }

    #[test]
    fn dither_is_detected_and_removed() {
        // Left half 100±15, right half 200±15 in a checkerboard.
        let mut px = picture(|x, y| (if x < 32 { 100 } else { 200 }) + if (x + y) % 2 == 0 { 15 } else { 0 });
        let strength = dither_strength(&px, 64, 64);
        assert_eq!(strength, 28.0);
        undither(&mut px, 64, 64, strength);
        let at = |x: usize, y: usize| px[(y * 64 + x) * 4] as i32;
        assert!((at(10, 30) - at(11, 30)).abs() <= 4, "dots remain");
        assert!(at(34, 30) - at(29, 30) > 70, "edge was blurred away");
    }

    #[test]
    fn clean_art_is_left_alone() {
        assert_eq!(dither_strength(&picture(|x, y| if (x / 4 + y / 4) % 2 == 0 { 30 } else { 220 }), 64, 64), 0.0);
        assert_eq!(dither_strength(&picture(|x, _| (x * 4) as u8), 64, 64), 0.0);
    }
}
