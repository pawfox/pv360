//! Text rendering with fontdue and a glyph cache. Fonts are embedded (Latin
//! subsets of Noto Sans, ~30 KB each) and parsed lazily on first use.

use super::canvas::Canvas;
use crate::config::{Align, FontKind, Rgba};
use fontdue::{Font, FontSettings, Metrics};
use std::collections::HashMap;

static REGULAR: &[u8] = include_bytes!("../../assets/fonts/NotoSans-Regular.ttf");
static BOLD: &[u8] = include_bytes!("../../assets/fonts/NotoSans-Bold.ttf");
static MONO: &[u8] = include_bytes!("../../assets/fonts/NotoSansMono-Bold.ttf");

/// Raw bytes of an embedded font (the GUI uses them so its UI matches the panel).
pub fn font_bytes(k: FontKind) -> &'static [u8] {
    match k {
        FontKind::Regular => REGULAR,
        FontKind::Bold => BOLD,
        FontKind::Mono => MONO,
    }
}

struct Glyph {
    m: Metrics,
    bitmap: Vec<u8>,
    /// Soft outline, `HALO` pixels larger than the glyph on every side.
    /// Built on first use.
    halo: Vec<u8>,
}

/// Outline margin around a glyph in pixels.
const HALO: usize = 3;

/// Dilate a coverage bitmap by ~1.5 px, fading out over `HALO` pixels.
fn halo(src: &[u8], w: usize, h: usize) -> Vec<u8> {
    let (ow, oh) = (w + 2 * HALO, h + 2 * HALO);
    let mut out = vec![0u8; ow * oh];
    let r = HALO as i32;
    for dy in -r..=r {
        for dx in -r..=r {
            let d = ((dx * dx + dy * dy) as f32).sqrt();
            let k = ((HALO as f32 + 0.5 - d) / 2.0).clamp(0.0, 1.0);
            if k <= 0.0 {
                continue;
            }
            let k = (k * 256.0) as u32;
            for y in 0..h {
                let o = (y as i32 + r + dy) as usize * ow + (r + dx) as usize;
                for (d, s) in out[o..o + w].iter_mut().zip(&src[y * w..(y + 1) * w]) {
                    *d = (*d).max(((*s as u32 * k) >> 8) as u8);
                }
            }
        }
    }
    out
}

#[derive(Default)]
pub struct Fonts {
    fonts: [Option<Font>; 3],
    glyphs: HashMap<(u8, char, u32), Glyph>,
    caps: HashMap<(u8, u32), f32>,
    /// Draw a contrasting outline behind text (for busy backgrounds).
    pub outline: bool,
}

fn idx(k: FontKind) -> usize {
    match k {
        FontKind::Regular => 0,
        FontKind::Bold => 1,
        FontKind::Mono => 2,
    }
}

impl Fonts {
    fn font(&mut self, k: FontKind) -> &Font {
        let i = idx(k);
        self.fonts[i].get_or_insert_with(|| {
            let bytes = [REGULAR, BOLD, MONO][i];
            Font::from_bytes(bytes, FontSettings { scale: 64.0, ..Default::default() }).expect("embedded font")
        })
    }

    fn glyph(&mut self, k: FontKind, ch: char, size: f32) -> &Glyph {
        let key = (idx(k) as u8, ch, (size * 4.0) as u32);
        if !self.glyphs.contains_key(&key) {
            if self.glyphs.len() > 1500 {
                self.glyphs.clear();
            }
            let (m, bitmap) = self.font(k).rasterize(ch, size);
            self.glyphs.insert(key, Glyph { m, bitmap, halo: Vec::new() });
        }
        &self.glyphs[&key]
    }

    /// Height of capital letters, used to centre text optically.
    fn cap_height(&mut self, k: FontKind, size: f32) -> f32 {
        let key = (idx(k) as u8, (size * 4.0) as u32);
        if let Some(c) = self.caps.get(&key) {
            return *c;
        }
        let c = self.font(k).metrics('H', size).height as f32;
        self.caps.insert(key, c);
        c
    }

    /// Width of `text` in pixels.
    pub fn measure(&mut self, k: FontKind, size: f32, text: &str) -> f32 {
        let mut w = 0.0;
        let mut prev: Option<char> = None;
        for ch in text.chars() {
            if let Some(p) = prev {
                w += self.font(k).horizontal_kern(p, ch, size).unwrap_or(0.0);
            }
            w += self.font(k).metrics(ch, size).advance_width;
            prev = Some(ch);
        }
        w
    }

    /// Draw `text` so that its cap height is centred on `y`; `x` is the left
    /// edge, centre or right edge depending on `align`.
    pub fn draw(&mut self, cv: &mut Canvas, text: &str, x: f32, y: f32, size: f32, k: FontKind, align: Align, c: Rgba) {
        if text.is_empty() || c.3 == 0 {
            return;
        }
        let width = self.measure(k, size, text);
        let left = match align {
            Align::Left => x,
            Align::Center => x - width / 2.0,
            Align::Right => x - width,
        };
        let baseline = (y + self.cap_height(k, size) / 2.0).round();
        if self.outline {
            // All outlines go first so none covers a neighbouring letter.
            let luma = 0.299 * c.0 as f32 + 0.587 * c.1 as f32 + 0.114 * c.2 as f32;
            let edge = if luma > 110.0 { Rgba(0, 0, 0, 255) } else { Rgba(255, 255, 255, 255) };
            self.pass(cv, text, left, baseline, size, k, edge.with_alpha((c.3 as f32 * 0.8) as u8), true);
        }
        self.pass(cv, text, left, baseline, size, k, c, false);
    }

    #[allow(clippy::too_many_arguments)]
    fn pass(&mut self, cv: &mut Canvas, text: &str, mut pen: f32, baseline: f32, size: f32, k: FontKind, c: Rgba, outline: bool) {
        let mut prev: Option<char> = None;
        for ch in text.chars() {
            if let Some(p) = prev {
                pen += self.font(k).horizontal_kern(p, ch, size).unwrap_or(0.0);
            }
            let g = self.glyph(k, ch, size);
            let gx = (pen + g.m.xmin as f32).round() as i32;
            let gy = (baseline - g.m.height as f32 - g.m.ymin as f32) as i32;
            let adv = g.m.advance_width;
            let (w, h) = (g.m.width, g.m.height);
            if w > 0 && h > 0 {
                let g = self.glyphs.get_mut(&(idx(k) as u8, ch, (size * 4.0) as u32)).unwrap();
                if outline {
                    if g.halo.is_empty() {
                        g.halo = halo(&g.bitmap, w, h);
                    }
                    let m = HALO as i32;
                    cv.mask(gx - m, gy - m, w + 2 * HALO, h + 2 * HALO, &g.halo, c);
                } else {
                    cv.mask(gx, gy, w, h, &g.bitmap, c);
                }
            }
            pen += adv;
            prev = Some(ch);
        }
    }
}
