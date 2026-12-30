//! A tiny anti-aliased software rasteriser over a packed RGB buffer.
//! Every shape only touches the pixels inside its bounding box.

use crate::config::Rgba;
use std::f32::consts::PI;

pub struct Canvas {
    pub w: usize,
    pub h: usize,
    /// Packed RGB, row-major.
    pub px: Vec<u8>,
}

#[inline(always)]
fn mix(dst: u8, src: u8, a: u32) -> u8 {
    ((src as u32 * a + dst as u32 * (255 - a) + 127) / 255) as u8
}

#[inline(always)]
fn cov(d: f32) -> f32 {
    d.clamp(0.0, 1.0)
}

#[inline(always)]
fn blend_px(p: &mut [u8; 3], c: Rgba, coverage: f32) {
    let a = (c.3 as f32 * coverage) as u32;
    if a >= 255 {
        *p = [c.0, c.1, c.2];
    } else if a > 0 {
        *p = [mix(p[0], c.0, a), mix(p[1], c.1, a), mix(p[2], c.2, a)];
    }
}

/// Angle of (dx, dy) in degrees, 0 at 12 o'clock, clockwise, in [0, 360).
#[inline(always)]
fn clock_angle(dx: f32, dy: f32) -> f32 {
    let a = dx.atan2(-dy).to_degrees();
    if a < 0.0 { a + 360.0 } else { a }
}

impl Canvas {
    pub fn new(w: usize, h: usize) -> Self {
        Canvas { w, h, px: vec![0; w * h * 3] }
    }

    #[inline(always)]
    pub fn blend(&mut self, x: usize, y: usize, c: Rgba, coverage: f32) {
        let i = (y * self.w + x) * 3;
        if let Some(p) = self.px[i..].first_chunk_mut::<3>() {
            blend_px(p, c, coverage);
        }
    }

    /// Clamp a float bounding box to integer pixel ranges.
    fn bbox(&self, x0: f32, y0: f32, x1: f32, y1: f32) -> (usize, usize, usize, usize) {
        let cx = |v: f32| (v.max(0.0) as usize).min(self.w);
        let cy = |v: f32| (v.max(0.0) as usize).min(self.h);
        (cx(x0.floor()), cy(y0.floor()), cx(x1.ceil() + 1.0), cy(y1.ceil() + 1.0))
    }

    pub fn fill(&mut self, c: Rgba) {
        for p in self.px.as_chunks_mut::<3>().0 {
            p[0] = c.0;
            p[1] = c.1;
            p[2] = c.2;
        }
    }

    /// Linear (angle in degrees) or radial gradient from `a` to `b`.
    pub fn gradient(&mut self, a: Rgba, b: Rgba, angle: f32, radial: bool) {
        let (w, h) = (self.w as f32, self.h as f32);
        let (dx, dy) = (angle.to_radians().cos(), angle.to_radians().sin());
        // Project the corners so t spans exactly 0..1 across the canvas.
        let proj = |x: f32, y: f32| x * dx + y * dy;
        let ps = [proj(0.0, 0.0), proj(w, 0.0), proj(0.0, h), proj(w, h)];
        let (pmin, pmax) = ps.iter().fold((f32::MAX, f32::MIN), |(lo, hi), p| (lo.min(*p), hi.max(*p)));
        let maxr = (w * w + h * h).sqrt() / 2.0;
        // 256-entry LUT keeps the per-pixel work to one multiply-add.
        let lut: Vec<[u8; 3]> = (0..256)
            .map(|i| {
                let c = a.lerp(b, i as f32 / 255.0);
                [c.0, c.1, c.2]
            })
            .collect();
        for y in 0..self.h {
            for x in 0..self.w {
                let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
                let t = if radial { ((fx - w / 2.0).hypot(fy - h / 2.0) / maxr).min(1.0) } else { (proj(fx, fy) - pmin) / (pmax - pmin) };
                // Ordered dither breaks up banding on dark gradients.
                let dither = (((x ^ y) & 3) as f32 - 1.5) / 4.0;
                let idx = (t * 255.0 + dither).clamp(0.0, 255.0) as usize;
                let i = (y * self.w + x) * 3;
                self.px[i..i + 3].copy_from_slice(&lut[idx]);
            }
        }
    }

    /// Multiply every pixel by `f` (0..=1).
    pub fn dim(&mut self, f: f32) {
        if f >= 0.999 {
            return;
        }
        let k = (f.clamp(0.0, 1.0) * 256.0) as u32;
        for v in self.px.iter_mut() {
            *v = ((*v as u32 * k) >> 8) as u8;
        }
    }

    /// Filled rounded rectangle centred on (cx, cy). `color` receives u in 0..1 left→right.
    pub fn rounded_rect<F: Fn(f32) -> Rgba>(&mut self, cx: f32, cy: f32, w: f32, h: f32, r: f32, color: F) {
        let (l, t) = (cx - w / 2.0, cy - h / 2.0);
        let r = r.min(w / 2.0).min(h / 2.0).max(0.0);
        let (x0, y0, x1, y1) = self.bbox(l, t, l + w, t + h);
        let (hw, hh) = (w / 2.0 - r, h / 2.0 - r);
        let coverage = |x: usize, py: f32| {
            let px = (x as f32 + 0.5 - cx).abs() - hw;
            // Signed distance to a rounded box.
            let (qx, qy) = (px.max(0.0), py.max(0.0));
            let d = (qx * qx + qy * qy).sqrt() + px.max(py).min(0.0) - r;
            cov(0.5 - d)
        };
        // Between the corners, all pixels of a row are covered alike.
        let between = |x: &usize| (*x as f32 + 0.5 - cx).abs() - hw <= -0.5;
        let m0 = (x0..x1).find(between).unwrap_or(x1);
        let m1 = (m0..x1).find(|x| !between(x)).unwrap_or(x1);
        let color = |x: usize| color(((x as f32 + 0.5 - l) / w).clamp(0.0, 1.0));
        for y in y0..y1 {
            let py = (y as f32 + 0.5 - cy).abs() - hh;
            for x in (x0..m0).chain(m1..x1) {
                let c = coverage(x, py);
                if c > 0.0 {
                    self.blend(x, y, color(x), c);
                }
            }
            if m0 < m1 {
                let c = coverage(m0, py);
                let row = &mut self.px[(y * self.w + m0) * 3..(y * self.w + m1) * 3];
                for (i, p) in row.as_chunks_mut::<3>().0.iter_mut().enumerate() {
                    blend_px(p, color(m0 + i), c);
                }
            }
        }
    }

    /// Stroke of a rounded rectangle (inner glow style border).
    pub fn glow_border(&mut self, width: f32, c: Rgba) {
        let (w, h) = (self.w, self.h);
        let band = width.ceil() as usize;
        for y in 0..h {
            for x in 0..w {
                let d = x.min(y).min(w - 1 - x).min(h - 1 - y);
                if d >= band {
                    continue;
                }
                let f = 1.0 - d as f32 / width;
                self.blend(x, y, c, f * f);
            }
        }
    }

    pub fn circle(&mut self, cx: f32, cy: f32, r: f32, c: Rgba) {
        let (x0, y0, x1, y1) = self.bbox(cx - r, cy - r, cx + r, cy + r);
        for y in y0..y1 {
            let dy = y as f32 + 0.5 - cy;
            for x in x0..x1 {
                let dx = x as f32 + 0.5 - cx;
                let k = cov(r - (dx * dx + dy * dy).sqrt() + 0.5);
                if k > 0.0 {
                    self.blend(x, y, c, k);
                }
            }
        }
    }

    /// Arc of radius `r` (centre-line) and `thick` width, from `start` (deg,
    /// 0 = top, clockwise) over `sweep` degrees. `color` receives t in 0..1
    /// along the arc. Round caps.
    pub fn arc<F: Fn(f32) -> Rgba>(&mut self, cx: f32, cy: f32, r: f32, thick: f32, start: f32, sweep: f32, round: bool, color: F) {
        if sweep <= 0.0 {
            return;
        }
        let half = thick / 2.0;
        let full = sweep >= 359.99;
        let ro = r + half + 1.0;
        let (x0, y0, x1, y1) = self.bbox(cx - ro, cy - ro, cx + ro, cy + ro);
        let cap = |deg: f32| {
            let a = deg.to_radians();
            (cx + r * a.sin(), cy - r * a.cos())
        };
        let (c0, c1) = (cap(start), cap(start + sweep));
        let rad = PI / 180.0;
        // How far a circle reaches to the left and right of the centre in this row.
        let reach = |r: f32, dy: f32| (r * r - dy * dy).max(0.0).sqrt();
        for y in y0..y1 {
            let dy = y as f32 + 0.5 - cy;
            // Most of the box is outside the ring or in its hole. Pass over that,
            // staying a pixel away from the ring.
            let (outer, hole) = (reach(ro, dy) + 1.0, reach((r - half - 0.5).max(0.0), dy) - 2.0);
            let (first, last) = (x0.max((cx - outer).max(0.0) as usize), x1.min((cx + outer).max(0.0) as usize + 1));
            let gap = if hole > 0.0 { ((cx - hole).max(0.0) as usize, (cx + hole).max(0.0) as usize) } else { (last, last) };
            for x in (first..gap.0.min(last)).chain(gap.1.max(first)..last) {
                let dx = x as f32 + 0.5 - cx;
                let d = (dx * dx + dy * dy).sqrt();
                let cr = cov(half - (d - r).abs() + 0.5);
                if cr <= 0.0 {
                    continue;
                }
                let mut rel = clock_angle(dx, dy) - start;
                rel = rel.rem_euclid(360.0);
                let (k, t) = if full {
                    (cr, rel / 360.0)
                } else {
                    let inside = rel <= sweep;
                    let edge = if inside { rel.min(sweep - rel) } else { -(rel - sweep).min(360.0 - rel) };
                    let ca = cov(edge * rad * d + 0.5);
                    let mut k = cr * ca;
                    if round {
                        for (px, py) in [c0, c1] {
                            let dd = ((x as f32 + 0.5 - px).powi(2) + (y as f32 + 0.5 - py).powi(2)).sqrt();
                            k = k.max(cov(half - dd + 0.5));
                        }
                    }
                    (
                        k,
                        if inside {
                            rel / sweep
                        } else if rel - sweep < 360.0 - rel {
                            1.0
                        } else {
                            0.0
                        },
                    )
                };
                if k > 0.0 {
                    self.blend(x, y, color(t), k);
                }
            }
        }
    }

    /// Thick anti-aliased line with round ends.
    pub fn line(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, width: f32, c: Rgba) {
        let half = width / 2.0;
        let (bx0, by0, bx1, by1) = self.bbox(x0.min(x1) - half - 1.0, y0.min(y1) - half - 1.0, x0.max(x1) + half + 1.0, y0.max(y1) + half + 1.0);
        let (vx, vy) = (x1 - x0, y1 - y0);
        let len2 = (vx * vx + vy * vy).max(1e-6);
        for y in by0..by1 {
            for x in bx0..bx1 {
                let (px, py) = (x as f32 + 0.5 - x0, y as f32 + 0.5 - y0);
                let t = ((px * vx + py * vy) / len2).clamp(0.0, 1.0);
                let (ex, ey) = (px - vx * t, py - vy * t);
                let k = cov(half - (ex * ex + ey * ey).sqrt() + 0.5);
                if k > 0.0 {
                    self.blend(x, y, c, k);
                }
            }
        }
    }

    /// Filled area between a polyline and `base_y`, fading towards the base.
    pub fn area(&mut self, pts: &[(f32, f32)], base_y: f32, c: Rgba) {
        for seg in pts.windows(2) {
            let ((xa, ya), (xb, yb)) = (seg[0], seg[1]);
            let (sx, ex) = (xa.max(0.0) as usize, (xb.ceil().max(0.0) as usize).min(self.w));
            for x in sx..ex {
                let fx = x as f32 + 0.5;
                if fx < xa || fx > xb {
                    continue;
                }
                let t = if xb > xa { (fx - xa) / (xb - xa) } else { 0.0 };
                let top = ya + (yb - ya) * t;
                let (y0, y1) = (top.max(0.0) as usize, (base_y.max(0.0) as usize).min(self.h));
                let span = (base_y - top).max(1.0);
                for y in y0..y1 {
                    let f = 1.0 - (y as f32 + 0.5 - top) / span;
                    self.blend(x, y, c, f.clamp(0.0, 1.0));
                }
            }
        }
    }

    /// Paint an 8-bit coverage mask (a glyph) at (x, y).
    pub fn mask(&mut self, x: i32, y: i32, w: usize, h: usize, alpha: &[u8], c: Rgba) {
        for row in 0..h {
            let py = y + row as i32;
            if py < 0 || py >= self.h as i32 {
                continue;
            }
            for col in 0..w {
                let px = x + col as i32;
                if px < 0 || px >= self.w as i32 {
                    continue;
                }
                let a = alpha[row * w + col];
                if a > 0 {
                    self.blend(px as usize, py as usize, c, a as f32 / 255.0);
                }
            }
        }
    }
}
