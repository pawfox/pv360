//! Text rendering with fontdue and a glyph cache. Fonts are embedded (Latin
//! subsets of Noto Sans, ~30 KB each) and parsed lazily on first use.

use super::canvas::Canvas;
use crate::config::{Align, FontKind, Rgba};
use fontdue::{Font, FontSettings};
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
    /// Bitmap position relative to the pen's whole pixel and the baseline.
    x: i32,
    top: i32,
    w: usize,
    h: usize,
    advance: f32,
    bitmap: Vec<u8>,
    /// Outline, `HALO` pixels larger than the glyph on every side.
    /// Built on first use.
    halo: Vec<u8>,
}

/// Outline margin around a glyph in pixels.
const HALO: usize = 3;
/// Horizontal oversampling used to place glyphs on the pixel grid.
const SUB: i32 = 4;

/// Dilate a coverage bitmap into an outline: solid close to the letter with a
/// one-pixel soft edge. Small text gets a thinner one, or it turns to mush.
fn halo(src: &[u8], w: usize, h: usize, size: f32) -> Vec<u8> {
    let solid = (0.9 + size * 0.02).clamp(1.2, 2.0);
    let (ow, oh) = (w + 2 * HALO, h + 2 * HALO);
    let mut out = vec![0u8; ow * oh];
    let r = HALO as i32;
    for dy in -r..=r {
        for dx in -r..=r {
            let d = ((dx * dx + dy * dy) as f32).sqrt();
            let k = (solid + 1.0 - d).clamp(0.0, 1.0);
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

/// Rasterise `ch` so its strokes land on whole pixels where possible.
///
/// A 2 px stroke that straddles pixel borders is drawn as a grey 3 px smear,
/// which is what makes small text look blurry on a 480 px panel. The glyph is
/// drawn at 4×, then reduced at whichever offset within ±¼ px of its true
/// position (`phase`, in ¼ px) gives the most contrast.
fn rasterize(font: &Font, ch: char, size: f32, phase: i32) -> Glyph {
    let (m, big) = font.rasterize(ch, size * SUB as f32);
    let advance = m.advance_width / SUB as f32;
    let mut best: Option<(u64, Glyph)> = None;
    if m.width > 0 && m.height > 0 {
        let (bottom, top) = (m.ymin, m.ymin + m.height as i32);
        let (y0, y1) = (bottom.div_euclid(SUB), (top + SUB - 1).div_euclid(SUB));
        let h = (y1 - y0) as usize;
        for shift in [0, -1, 1] {
            let left = m.xmin + phase + shift;
            let x0 = left.div_euclid(SUB);
            let w = ((left + m.width as i32 + SUB - 1).div_euclid(SUB) - x0) as usize;
            let mut acc = vec![0u32; w * h];
            for by in 0..m.height {
                let row = ((y1 * SUB - top + by as i32) / SUB) as usize;
                for bx in 0..m.width {
                    acc[row * w + ((left - x0 * SUB + bx as i32) / SUB) as usize] += big[by * m.width + bx] as u32;
                }
            }
            let bitmap: Vec<u8> = acc.iter().map(|v| (v / (SUB * SUB) as u32) as u8).collect();
            let score = bitmap.iter().map(|v| (*v as u64).pow(2)).sum();
            if best.as_ref().is_none_or(|(b, _)| score > *b) {
                best = Some((score, Glyph { x: x0, top: y1, w, h, advance, bitmap, halo: Vec::new() }));
            }
        }
    }
    let Some((_, mut g)) = best else {
        return Glyph { x: 0, top: 0, w: 0, h: 0, advance, bitmap: Vec::new(), halo: Vec::new() };
    };
    // Steeper edges for small sizes; large text keeps its smooth curves.
    let gain = (1.5 - (size - 20.0) / 56.0).clamp(1.0, 1.5);
    if gain > 1.0 {
        for v in &mut g.bitmap {
            *v = ((*v as f32 - 127.5) * gain + 127.5).clamp(0.0, 255.0) as u8;
        }
    }
    g
}

type GlyphKey = (u8, char, u32, u8);

/// Text above this size gets curves of its own: those made for smaller text
/// would show as polygons.
const LARGE: f32 = 160.0;

#[derive(Default)]
pub struct Fonts {
    /// For small text, and for measuring all of it.
    fonts: [Option<Font>; 3],
    /// For text above `LARGE`.
    large: [Option<Font>; 3],
    glyphs: HashMap<GlyphKey, Glyph>,
    /// Cap height as a fraction of the font size.
    caps: [f32; 3],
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

/// Parse an embedded font on first use, its curves good for text of `scale` px.
fn load(slot: &mut Option<Font>, k: FontKind, scale: f32) -> &Font {
    slot.get_or_insert_with(|| Font::from_bytes(font_bytes(k), FontSettings { scale, ..Default::default() }).expect("embedded font"))
}

impl Fonts {
    fn font(&mut self, k: FontKind) -> &Font {
        load(&mut self.fonts[idx(k)], k, 64.0)
    }

    /// Nudge `size` so capitals and digits are a whole number of pixels tall,
    /// which keeps their top and bottom edges sharp. Returns (size, cap height).
    fn fit(&mut self, k: FontKind, size: f32) -> (f32, f32) {
        let i = idx(k);
        if self.caps[i] == 0.0 {
            self.caps[i] = self.font(k).metrics('H', 1000.0).bounds.height / 1000.0;
        }
        let cap = (size * self.caps[i]).round().max(1.0);
        (cap / self.caps[i], cap)
    }

    fn glyph(&mut self, k: FontKind, ch: char, size: f32, phase: i32) -> &mut Glyph {
        let key = (idx(k) as u8, ch, (size * 64.0) as u32, phase as u8);
        if !self.glyphs.contains_key(&key) {
            if self.glyphs.len() > 1500 {
                self.glyphs.clear();
            }
            let font = if size > LARGE { load(&mut self.large[idx(k)], k, 400.0) } else { self.font(k) };
            let g = rasterize(font, ch, size, phase);
            self.glyphs.insert(key, g);
        }
        self.glyphs.get_mut(&key).unwrap()
    }

    /// Width of `text` in pixels.
    pub fn measure(&mut self, k: FontKind, size: f32, text: &str) -> f32 {
        let (size, _) = self.fit(k, size);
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
        let (size, cap) = self.fit(k, size);
        let baseline = (y + cap / 2.0).round() as i32;
        if self.outline {
            // All outlines go first so none covers a neighbouring letter.
            let luma = 0.299 * c.0 as f32 + 0.587 * c.1 as f32 + 0.114 * c.2 as f32;
            let edge = if luma > 110.0 { Rgba(0, 0, 0, 255) } else { Rgba(255, 255, 255, 255) };
            self.pass(cv, text, left, baseline, size, k, edge.with_alpha((c.3 as f32 * 0.9) as u8), true);
        }
        self.pass(cv, text, left, baseline, size, k, c, false);
    }

    #[allow(clippy::too_many_arguments)]
    fn pass(&mut self, cv: &mut Canvas, text: &str, mut pen: f32, baseline: i32, size: f32, k: FontKind, c: Rgba, outline: bool) {
        let mut prev: Option<char> = None;
        for ch in text.chars() {
            if let Some(p) = prev {
                pen += self.font(k).horizontal_kern(p, ch, size).unwrap_or(0.0);
            }
            let sub = (pen * SUB as f32).round() as i32;
            let (px, phase) = (sub.div_euclid(SUB), sub.rem_euclid(SUB));
            let g = self.glyph(k, ch, size, phase);
            pen += g.advance;
            if g.w > 0 {
                let (gx, gy) = (px + g.x, baseline - g.top);
                if outline {
                    if g.halo.is_empty() {
                        g.halo = halo(&g.bitmap, g.w, g.h, size);
                    }
                    let m = HALO as i32;
                    cv.mask(gx - m, gy - m, g.w + 2 * HALO, g.h + 2 * HALO, &g.halo, c);
                } else {
                    cv.mask(gx, gy, g.w, g.h, &g.bitmap, c);
                }
            }
            prev = Some(ch);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_sit_on_the_pixel_grid() {
        let mut f = Fonts::default();
        for size in [15.0, 16.0, 17.0, 18.0, 20.0, 22.0, 24.0, 46.0] {
            let mut cv = Canvas::new(200, 100);
            f.draw(&mut cv, "HHH", 100.0, 50.0, size, FontKind::Bold, Align::Center, Rgba::WHITE);
            let row = |y: usize| (0..200).map(|x| cv.px[(y * 200 + x) * 3] as u32).max().unwrap();
            // Every row is either empty or reaches (almost) full white: no grey top/bottom rows.
            let rows: Vec<u32> = (0..100).map(row).filter(|v| *v > 8).collect();
            assert!(rows.iter().all(|v| *v > 230), "size {size}: {rows:?}");
            assert_eq!(rows.len() as f32, f.fit(FontKind::Bold, size).1);
        }
    }

    #[test]
    fn measure_matches_drawn_width() {
        let mut f = Fonts::default();
        let mut cv = Canvas::new(480, 100);
        f.draw(&mut cv, "RAM 78%", 240.0, 50.0, 22.0, FontKind::Bold, Align::Center, Rgba::WHITE);
        let used: Vec<usize> = (0..480).filter(|x| (0..100).any(|y| cv.px[(y * 480 + x) * 3] > 60)).collect();
        let w = (used[used.len() - 1] - used[0] + 1) as f32;
        assert!((w - f.measure(FontKind::Bold, 22.0, "RAM 78%")).abs() < 5.0);
    }
}
