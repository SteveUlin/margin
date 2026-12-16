//! A small software rasterizer: anti-aliased strokes, discs, rectangles and areas under a line,
//! drawn into an opaque RGBA buffer. It is what `plot` draws marks with when the terminal shows
//! images ([`crate::plot::Marks::Pixels`]); [`Raster::into_image`] hands the result to `image`.
//!
//! Coordinates are pixels as `f32`, (0, 0) at the top left corner of the top left pixel, so a
//! pixel's centre is at `+0.5`. Shapes are anti-aliased by coverage: a pixel takes the share of
//! the colour that the shape covers of it. Colours blend in sRGB, as the terminal blends text
//! (inferred from Ghostty's default `alpha-blending = native`, 1.4.1), so a 1 px line here
//! weighs what a box-drawing line weighs beside it.
//!
//! Everything follows the crate's conventions for hostile input: a coordinate that is not
//! finite draws nothing, a shape outside the buffer is cut, a buffer larger than
//! [`MAX_PIXELS`] is cut to that, and no call panics.
//!
//! Why in the crate: a plot needs four shapes, and a graphics crate that brings paths, fonts
//! and gradients would be the largest dependency vellum has, for those four.

use crate::color::Rgb;
use crate::image::Image;

/// The largest buffer, in pixels (64 MB of RGBA): a 4K screen is 8.3 million.
pub const MAX_PIXELS: usize = 16_000_000;

/// An opaque picture being drawn.
#[derive(Clone, Debug, PartialEq)]
pub struct Raster {
    w: u32,
    h: u32,
    rgba: Vec<u8>,
    /// Coverage of the shape being drawn, one byte a pixel; zero between shapes.
    mask: Vec<u8>,
    /// The pixel rectangle of `mask` that may be non-zero: x0, y0, x1, y1, ends excluded.
    dirty: Option<(u32, u32, u32, u32)>,
}

impl Raster {
    /// A `w` x `h` buffer filled with `ground` (cut to [`MAX_PIXELS`] by lowering `h`).
    pub fn new(w: u32, h: u32, ground: Rgb) -> Raster {
        let h = if w == 0 { 0 } else { h.min((MAX_PIXELS / w as usize) as u32) };
        let n = w as usize * h as usize;
        Raster { w, h, rgba: [ground.0, ground.1, ground.2, 255].repeat(n), mask: Vec::new(), dirty: None }
    }

    pub fn width(&self) -> u32 {
        self.w
    }

    pub fn height(&self) -> u32 {
        self.h
    }

    /// The colour of pixel (x, y); `None` outside the buffer.
    pub fn pixel(&self, x: u32, y: u32) -> Option<Rgb> {
        if x >= self.w || y >= self.h {
            return None;
        }
        let i = (y as usize * self.w as usize + x as usize) * 4;
        Some(Rgb(self.rgba[i], self.rgba[i + 1], self.rgba[i + 2]))
    }

    /// The finished picture.
    pub fn into_image(self) -> Image {
        Image::from_rgba(self.w, self.h, self.rgba)
    }

    /// The rectangle between two corners, its edges anti-aliased; `alpha` 1 is solid.
    pub fn fill_rect(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, color: Rgb, alpha: f32) {
        let (x0, x1) = (x0.min(x1), x0.max(x1));
        let (y0, y1) = (y0.min(y1), y0.max(y1));
        let Some((px0, py0, px1, py1)) = self.bounds(x0, y0, x1, y1) else { return };
        for py in py0..py1 {
            let cy = overlap(py as f32, y0, y1);
            for px in px0..px1 {
                self.blend(px, py, color, alpha * cy * overlap(px as f32, x0, x1));
            }
        }
    }

    /// A disc of radius `r` around (cx, cy).
    pub fn disc(&mut self, cx: f32, cy: f32, r: f32, color: Rgb, alpha: f32) {
        self.capsule((cx, cy), (cx, cy), r);
        self.composite(color, alpha);
    }

    /// A line through `points`, `width` pixels wide, with round joins and ends. One point is a
    /// dot. The line is covered once however its segments overlap, so a translucent line has no
    /// darker joints.
    pub fn stroke(&mut self, points: &[(f32, f32)], width: f32, color: Rgb, alpha: f32) {
        let r = width.max(0.0) / 2.0;
        if let [p] = points {
            self.capsule(*p, *p, r);
        }
        for seg in points.windows(2) {
            self.capsule(seg[0], seg[1], r);
        }
        self.composite(color, alpha);
    }

    /// The area between a line through `points` and the horizontal at `base`. The points must
    /// run left to right; a segment that runs back is skipped.
    pub fn area(&mut self, points: &[(f32, f32)], base: f32, color: Rgb, alpha: f32) {
        for seg in points.windows(2) {
            self.trapezoid(seg[0], seg[1], base);
        }
        self.composite(color, alpha);
    }

    /// The pixels a rectangle touches, cut to the buffer: x0, y0, x1, y1 with the ends
    /// excluded. `None` when it touches none or a corner is not finite.
    fn bounds(&self, x0: f32, y0: f32, x1: f32, y1: f32) -> Option<(u32, u32, u32, u32)> {
        if !(x0.is_finite() && y0.is_finite() && x1.is_finite() && y1.is_finite()) {
            return None;
        }
        let (px0, py0) = (x0.floor().max(0.0), y0.floor().max(0.0));
        let (px1, py1) = (x1.ceil().min(self.w as f32), y1.ceil().min(self.h as f32));
        (px0 < px1 && py0 < py1).then_some((px0 as u32, py0 as u32, px1 as u32, py1 as u32))
    }

    /// Mix `color` into pixel (x, y), which must be inside the buffer.
    fn blend(&mut self, x: u32, y: u32, color: Rgb, alpha: f32) {
        let i = (y as usize * self.w as usize + x as usize) * 4;
        let a = (alpha.clamp(0.0, 1.0) * 256.0) as u32;
        for (k, c) in [color.0, color.1, color.2].into_iter().enumerate() {
            let d = self.rgba[i + k] as u32;
            self.rgba[i + k] = ((d * (256 - a) + c as u32 * a) >> 8) as u8;
        }
    }

    /// Raise the mask to `coverage` (0 to 1) at pixel (x, y), which must be inside the buffer.
    fn cover(&mut self, x: u32, y: u32, coverage: f32, add: bool) {
        let m = &mut self.mask[y as usize * self.w as usize + x as usize];
        let c = (coverage.clamp(0.0, 1.0) * 255.0).round() as u8;
        *m = if add { m.saturating_add(c) } else { (*m).max(c) };
    }

    /// Claim a pixel rectangle of the mask for the shape being drawn.
    fn touch(&mut self, b: (u32, u32, u32, u32)) {
        if self.mask.is_empty() {
            self.mask = vec![0; self.w as usize * self.h as usize];
        }
        self.dirty = Some(match self.dirty {
            Some(d) => (d.0.min(b.0), d.1.min(b.1), d.2.max(b.2), d.3.max(b.3)),
            None => b,
        });
    }

    /// Every point within `r` of the segment from `a` to `b`, into the mask. Each row visits
    /// only the pixels near the line, so a long diagonal costs its length, not its bounding box.
    fn capsule(&mut self, a: (f32, f32), b: (f32, f32), r: f32) {
        let reach = r + 1.0;
        let Some(bb) = self.bounds(a.0.min(b.0) - reach, a.1.min(b.1) - reach, a.0.max(b.0) + reach, a.1.max(b.1) + reach) else { return };
        self.touch(bb);
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let len2 = dx * dx + dy * dy;
        for py in bb.1..bb.3 {
            let cy = py as f32 + 0.5;
            let (mut xa, mut xb) = (bb.0, bb.2);
            if dy.abs() > 1e-3 {
                // where the line crosses this row, and how far either side its width reaches
                let xc = a.0 + (cy - a.1) * dx / dy;
                let half = reach * len2.sqrt() / dy.abs() + 1.0;
                xa = xa.max((xc - half).floor().max(0.0) as u32);
                xb = xb.min((xc + half).ceil().max(0.0) as u32);
            }
            for px in xa..xb {
                let cx = px as f32 + 0.5;
                let t = if len2 > 0.0 { (((cx - a.0) * dx + (cy - a.1) * dy) / len2).clamp(0.0, 1.0) } else { 0.0 };
                let (ex, ey) = (cx - (a.0 + t * dx), cy - (a.1 + t * dy));
                let d = (ex * ex + ey * ey).sqrt();
                if d < r + 0.5 {
                    self.cover(px, py, r + 0.5 - d, false);
                }
            }
        }
    }

    /// The area between the segment from `a` to `b` and the horizontal at `base`, into the
    /// mask, a pixel column at a time.
    fn trapezoid(&mut self, a: (f32, f32), b: (f32, f32), base: f32) {
        // a segment that runs rightwards has an area under it; one that doesn't (NaN too) has none
        if b.0.partial_cmp(&a.0) != Some(std::cmp::Ordering::Greater) {
            return;
        }
        let Some(bb) = self.bounds(a.0, a.1.min(b.1).min(base), b.0, a.1.max(b.1).max(base)) else { return };
        self.touch(bb);
        for px in bb.0..bb.2 {
            let cx = overlap(px as f32, a.0, b.0);
            // the line's height at the middle of the part of this column the segment spans
            let mid = ((px as f32).max(a.0) + (px as f32 + 1.0).min(b.0)) / 2.0;
            let y = a.1 + (b.1 - a.1) * (mid - a.0) / (b.0 - a.0);
            let (top, bottom) = (y.min(base), y.max(base));
            for py in bb.1..bb.3 {
                let cy = overlap(py as f32, top, bottom);
                if cy > 0.0 {
                    self.cover(px, py, cx * cy, true);
                }
            }
        }
    }

    /// Paint the mask in `color` and clear it.
    fn composite(&mut self, color: Rgb, alpha: f32) {
        let Some((x0, y0, x1, y1)) = self.dirty.take() else { return };
        for py in y0..y1 {
            for px in x0..x1 {
                let i = py as usize * self.w as usize + px as usize;
                let m = std::mem::take(&mut self.mask[i]);
                if m > 0 {
                    self.blend(px, py, color, alpha * m as f32 / 255.0);
                }
            }
        }
    }
}

/// How much of the unit interval starting at `p` lies inside `lo..hi`.
fn overlap(p: f32, lo: f32, hi: f32) -> f32 {
    ((p + 1.0).min(hi) - p.max(lo)).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const GROUND: Rgb = Rgb(0, 0, 0);
    const INK: Rgb = Rgb(255, 255, 255);

    /// The picture as rows of digits: how much ink each pixel holds, 0 (none) to 9 (all).
    fn levels(r: &Raster) -> Vec<String> {
        (0..r.height()).map(|y| (0..r.width()).map(|x| char::from(b'0' + (r.pixel(x, y).unwrap().0 as u32 * 9 / 255) as u8)).collect()).collect()
    }

    fn ink(r: &Raster) -> f32 {
        (0..r.height()).flat_map(|y| (0..r.width()).map(move |x| (x, y))).map(|(x, y)| r.pixel(x, y).unwrap().0 as f32 / 255.0).sum()
    }

    #[test]
    fn a_rectangle_on_pixel_edges_is_solid_and_between_them_is_shared() {
        let mut r = Raster::new(6, 4, GROUND);
        r.fill_rect(1.0, 1.0, 3.0, 3.0, INK, 1.0);
        // half a pixel further right: the column it half covers takes half the ink
        r.fill_rect(3.0, 1.0, 4.5, 2.0, INK, 1.0);
        assert_eq!(levels(&r), ["000000", "099940", "099000", "000000"]);
    }

    #[test]
    fn a_stroke_weighs_its_width_and_is_smooth_on_a_slope() {
        let mut r = Raster::new(40, 20, GROUND);
        r.stroke(&[(5.0, 10.0), (35.0, 10.0)], 2.0, INK, 1.0);
        // a 30 px line 2 px wide, with a round end of radius 1 each side
        let want = 30.0 * 2.0 + std::f32::consts::PI;
        assert!((ink(&r) - want).abs() < 2.0, "ink {} for a line of area {want}", ink(&r));
        assert_eq!(r.pixel(20, 9), Some(INK));
        assert_eq!(r.pixel(20, 10), Some(INK));
        assert_eq!(r.pixel(20, 7), Some(GROUND));

        // on a slope every column holds about the same ink: no staircase of full and empty pixels
        let mut r = Raster::new(40, 20, GROUND);
        r.stroke(&[(-5.0, 2.0), (45.0, 17.0)], 2.0, INK, 1.0);
        let per_column: Vec<f32> = (0..40).map(|x| (0..20).map(|y| r.pixel(x, y).unwrap().0 as f32 / 255.0).sum()).collect();
        let (lo, hi) = per_column.iter().fold((f32::MAX, f32::MIN), |(lo, hi), v| (lo.min(*v), hi.max(*v)));
        assert!(hi - lo < 0.15, "columns hold between {lo} and {hi} pixels of ink");
        assert!(r.pixel(20, 9).unwrap().0 > 0 && r.pixel(20, 9).unwrap().0 < 255 || r.pixel(20, 8).unwrap().0 > 0, "the edge is shaded");
    }

    #[test]
    fn a_translucent_stroke_is_covered_once_at_its_joints() {
        let mut r = Raster::new(20, 20, GROUND);
        r.stroke(&[(2.0, 10.0), (10.0, 10.0), (18.0, 10.0), (10.0, 10.0)], 4.0, INK, 0.5);
        // the joint and the doubled segment are as light as the rest
        assert_eq!(r.pixel(10, 10), r.pixel(5, 10));
        assert_eq!(r.pixel(14, 10), r.pixel(5, 10));
        assert_eq!(r.pixel(5, 10).unwrap().0, 127);
    }

    #[test]
    fn one_point_is_a_dot_and_a_disc_is_round() {
        let mut r = Raster::new(9, 9, GROUND);
        r.stroke(&[(4.5, 4.5)], 5.0, INK, 1.0);
        let dot = levels(&r);
        assert_eq!(dot, ["000000000", "000000000", "001696100", "006999600", "009999900", "006999600", "001696100", "000000000", "000000000"]);
        let mut d = Raster::new(9, 9, GROUND);
        d.disc(4.5, 4.5, 2.5, INK, 1.0);
        assert_eq!(levels(&d), dot);
    }

    #[test]
    fn an_area_fills_down_to_its_base_with_a_shaded_edge() {
        let mut r = Raster::new(8, 6, GROUND);
        r.area(&[(0.0, 5.0), (8.0, 1.0)], 6.0, INK, 1.0);
        assert_eq!(levels(&r), ["00000000", "00000026", "00002699", "00269999", "26999999", "99999999"]);
        // two segments meeting inside a pixel column cover it once between them
        let mut r = Raster::new(4, 2, GROUND);
        r.area(&[(0.0, 0.0), (1.5, 0.0), (4.0, 0.0)], 2.0, INK, 1.0);
        assert_eq!(levels(&r), ["9999", "9999"]);
    }

    #[test]
    fn nothing_panics_and_nothing_leaves_the_buffer() {
        let wild = [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -1e30, 1e30, -3.0, 0.0, 2.5, 7.0, 1e6];
        for (w, h) in [(0, 0), (0, 5), (5, 0), (1, 1), (7, 5)] {
            let mut r = Raster::new(w, h, GROUND);
            let mut n = 0usize;
            let mut next = || {
                n += 1;
                wild[(n * 7 + n / 10) % wild.len()]
            };
            for _ in 0..200 {
                r.fill_rect(next(), next(), next(), next(), INK, next());
                r.disc(next(), next(), next(), INK, next());
                r.stroke(&[(next(), next()), (next(), next()), (next(), next())], next(), INK, next());
                r.stroke(&[(next(), next())], next(), INK, 1.0);
                r.stroke(&[], next(), INK, 1.0);
                r.area(&[(next(), next()), (next(), next())], next(), INK, next());
            }
            assert_eq!(r.clone().into_image().rgba.len(), (w * h * 4) as usize);
            assert!(r.mask.iter().all(|m| *m == 0), "the mask is clear between shapes");
        }
        // a buffer that would not fit is cut, not allocated
        let big = Raster::new(u32::MAX, u32::MAX, GROUND);
        assert_eq!((big.width(), big.height()), (u32::MAX, 0));
        assert_eq!(Raster::new(5000, 5000, GROUND).height(), 3200);
    }
}
