//! Muting: a region of a grid, or a picture, drawn quieter after it was drawn.
//!
//! [`region`] is a pass over cells a component already drew, not a component: every ink
//! (a cell's foreground and underline colour) and every ground that is not the region's own
//! is blended toward that ground in OKLab, so whatever drew the region (a widget, a plot, a
//! drawer from another crate) recedes alike with no colour table of its own. Why a pass and not
//! a setting a drawer reads: it holds for drawers that know nothing of it, and a caller applies
//! it once over a region, so nothing nests.
//!
//! What it guarantees, held by the tests below:
//! - It changes no cell outside its rectangle, and never panics (off the grid, empty, wide
//!   glyphs cut by the rectangle).
//! - No colour moves away from the ground (distance in OKLab); the ground itself is unchanged.
//! - A glyph inked in a colour that is a ground in the region (a pill's round caps, which are
//!   the pill's body colour on the row's ground) is blended as that ground is, so it stays
//!   matched to the body beside it.
//! - An ink is never blended under [`Mute::floor`] (a WCAG contrast ratio against the ground
//!   it sits on, muted: the region's, or a cell's own such as a soft pill's wash), nor under
//!   the contrast it had before when that was lower: dim text stays readable.
//! - A line (a box-drawing glyph: a border, a rule) is a mark, not text: it is blended as a
//!   ground is, with no floor, so a dim border recedes with its box.
//!
//! It is not idempotent: muting a region twice blends it twice. A caller mutes a region once.

use crate::color::{Oklab, Rgb};
use crate::grid::Grid;
use crate::image::Image;
use crate::layout::Rect;
use crate::select::contrast;
use std::collections::{HashMap, HashSet};

/// What a muted colour keeps of its own.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Hue {
    /// Its hue: a red stays a quieter red.
    Keep,
    /// None: it takes the ground's tint at the blended lightness, so a red and a green go the
    /// same grey.
    Strip,
}

/// How far a muted region recedes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Mute {
    /// How far each colour moves toward the ground, 0 (not at all) to 1 (onto it).
    pub toward: f32,
    pub hue: Hue,
    /// The least WCAG contrast an ink is blended down to against the ground (1 for none).
    pub floor: f32,
}

impl Mute {
    /// What a finished part of a page takes: "done, needs less attention". Its colours keep
    /// their hue, a bit quieter; text stays readable.
    pub const DONE: Mute = Mute { toward: 0.3, hue: Hue::Keep, floor: 3.0 };

    /// A ground's colour, muted: blended toward `ground`, with no floor.
    pub fn ground(self, c: Rgb, ground: Rgb) -> Rgb {
        self.blend(c, ground, self.toward)
    }

    /// An ink's colour, muted: as a ground is, but never under the floor's contrast against
    /// `ground`; an ink already under it keeps its colour.
    pub fn ink(self, c: Rgb, ground: Rgb) -> Rgb {
        self.ink_on(c, ground, ground, ground)
    }

    /// An ink's colour, muted toward `ground` but held against `on`, the ground it is read
    /// against once muted (a soft pill's muted wash), at the floor or at the contrast it had on
    /// `was`, its ground before muting, whichever is lower: muting never makes text harder to
    /// read than it was, down to the floor, and an ink that was under the floor still recedes
    /// as far as its ground's receding allows.
    pub fn ink_on(self, c: Rgb, ground: Rgb, on: Rgb, was: Rgb) -> Rgb {
        let full = self.ground(c, ground);
        let floor = if self.floor.is_nan() { 1.0 } else { self.floor }.min(contrast(c, was));
        if contrast(full, on) >= floor {
            return full;
        }
        if contrast(c, on) <= floor {
            return c;
        }
        // the furthest blend that still holds the floor; `lo` always holds it, so the result
        // does even where contrast is not monotonic in `t` (an ink crossing its own ground)
        let (mut lo, mut hi) = (0.0f32, self.toward.clamp(0.0, 1.0));
        for _ in 0..16 {
            let mid = (lo + hi) / 2.0;
            if contrast(self.blend(c, ground, mid), on) >= floor {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        self.blend(c, ground, lo)
    }

    /// `c` moved `t` of the way to `ground` in OKLab: its lightness always, its tint as `hue`
    /// says. A result that rounding to 8 bits put further from the ground than `c` is `c`.
    fn blend(self, c: Rgb, ground: Rgb, t: f32) -> Rgb {
        let t = if t.is_nan() { 0.0 } else { t.clamp(0.0, 1.0) };
        if t == 0.0 || c == ground {
            return c;
        }
        let (a, g) = (c.to_oklab(), ground.to_oklab());
        let l = a.l + (g.l - a.l) * t;
        let out = match self.hue {
            Hue::Keep => Rgb::from_oklab(Oklab { l, a: a.a + (g.a - a.a) * t, b: a.b + (g.b - a.b) * t }),
            Hue::Strip => Rgb::from_oklab(Oklab { l, a: g.a, b: g.b }),
        };
        if distance(out, ground) > distance(c, ground) {
            c
        } else {
            out
        }
    }
}

/// Mute the cells of `r` drawn on `ground` (see the module docs): each ink and each ground
/// that is not `ground` blended toward it; the glyphs, their widths and their attributes stay.
pub fn region(g: &mut Grid, r: Rect, ground: Rgb, m: Mute) {
    let r = r.intersect(g.area());
    let cells = || (r.y..r.bottom()).flat_map(move |y| (r.x..r.right()).map(move |x| (x, y)));
    // the region's grounds: a glyph inked in one of them is part of that ground (a pill's
    // round caps), not ink, and goes as the ground beside it goes
    let grounds: HashSet<Rgb> = cells().filter_map(|(x, y)| g.get(x, y).and_then(|c| c.style.bg)).filter(|b| *b != ground).collect();
    // a colour muted as a ground (`None`), or as an ink held at the floor against the muted
    // ground it sits on (`Some`)
    let mut seen: HashMap<(Rgb, Option<(Rgb, Rgb)>), Rgb> = HashMap::new();
    let mut quiet = |c: Rgb, on: Option<(Rgb, Rgb)>| {
        *seen.entry((c, on)).or_insert_with(|| match on {
            None => m.ground(c, ground),
            Some((on, was)) => m.ink_on(c, ground, on, was),
        })
    };
    for (x, y) in cells() {
        let Some(cell) = g.get_mut(x, y) else { continue };
        let line = is_line(&cell.sym);
        let st = &mut cell.style;
        let was = st.bg.unwrap_or(ground);
        st.bg = st.bg.map(|c| if c == ground { c } else { quiet(c, None) });
        let on = st.bg.unwrap_or(ground);
        let as_ink = |c: &Rgb| if line || grounds.contains(c) { None } else { Some((on, was)) };
        st.fg = st.fg.map(|c| quiet(c, as_ink(&c)));
        st.ul_color = st.ul_color.map(|c| quiet(c, as_ink(&c)));
    }
}

/// Whether a cell holds a line (a box-drawing glyph: a border, a rule, a separator), which is a
/// mark and not text, so it recedes as a ground does, with no floor.
fn is_line(sym: &crate::grid::Sym) -> bool {
    matches!(sym, crate::grid::Sym::Char('\u{2500}'..='\u{257F}'))
}

/// A picture's pixels muted as a ground is (no floor: an anti-aliased edge must recede with the
/// line it belongs to), its alpha kept. A new picture, with its own id.
pub fn image(img: &Image, ground: Rgb, m: Mute) -> Image {
    let mut seen: HashMap<[u8; 3], Rgb> = HashMap::new();
    let mut rgba = img.rgba.clone();
    for px in rgba.as_chunks_mut::<4>().0 {
        let c = *seen.entry([px[0], px[1], px[2]]).or_insert_with(|| m.ground(Rgb(px[0], px[1], px[2]), ground));
        px[..3].copy_from_slice(&[c.0, c.1, c.2]);
    }
    Image::from_rgba(img.w, img.h, rgba)
}

/// The distance between two colours in OKLab.
pub fn distance(a: Rgb, b: Rgb) -> f32 {
    let (a, b): (Oklab, Oklab) = (a.to_oklab(), b.to_oklab());
    ((a.l - b.l).powi(2) + (a.a - b.a).powi(2) + (a.b - b.b).powi(2)).sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::EVERFOREST;
    use crate::grid::assert_lines;
    use crate::parts::{self, Pill};
    use crate::style::Style;

    const P: &crate::color::Palette = &EVERFOREST;

    /// A row of what a page holds: body text, a bold title, a red cross, a pill and a link-ish
    /// underline, on the pane's ground.
    fn row(w: u16) -> Grid {
        let mut g = Grid::new(w, 1);
        let a = g.area();
        let mut pen = g.pen(P.bg0, a);
        pen.fill(a);
        let x = pen.put(0, 0, "✗", Style::fg(P.red).bold());
        let x = pen.put(x + 1, 0, "Ship", Style::fg(P.fg).bold());
        let x = pen.put(x + 1, 0, "notes", Style::fg(P.grey1));
        let x = parts::pill(&mut pen, x + 1, 0, "ok", Pill { fill: P.green, ink: P.bg0 });
        pen.put(x + 1, 0, "go", Style::fg(P.blue).underline(crate::style::Underline::Single, Some(P.blue)));
        g
    }

    /// Muted: every ink a quieter version of itself, the pill's body and caps the same quieter
    /// green, the pill's text (inked in the ground) and every blank on the ground unchanged.
    /// Bold, underline and the glyphs stay.
    #[test]
    fn a_muted_row_keeps_its_glyphs_and_quiets_every_colour() {
        let mut g = row(24);
        let a = g.area();
        region(&mut g, a, P.bg0, Mute::DONE);
        let m = |c| Mute::DONE.ink(c, P.bg0);
        let body = Mute::DONE.ground(P.green, P.bg0);
        assert_lines(
            &g.to_styled_text(&[
                ("ground", P.bg0),
                ("red·m", m(P.red)),
                ("fg·m", m(P.fg)),
                ("grey1·m", m(P.grey1)),
                ("green·m", body),
                ("blue·m", m(P.blue)),
            ]),
            &[
                "✗ Ship notes \u{e0b6}ok\u{e0b4} go",
                "",
                "abccccbdddddbeffebggbbbb",
                "",
                "a = red·m on ground bold",
                "b = - on ground",
                "c = fg·m on ground bold",
                "d = grey1·m on ground",
                "e = green·m on ground",
                "f = ground on green·m bold",
                "g = blue·m on ground ul=single ul_color=blue·m",
            ],
        );
        // the muted colours are not the colours they came from
        for c in [P.red, P.fg, P.blue] {
            assert_ne!(m(c), c, "{c:?}");
        }
        assert_ne!(body, P.green);
    }

    /// Body text stays comfortably readable muted, and the dimmest text colour the palette
    /// uses (grey1) stays at the floor or above.
    #[test]
    fn muted_text_stays_readable() {
        let fg = contrast(Mute::DONE.ink(P.fg, P.bg0), P.bg0);
        let grey1 = contrast(Mute::DONE.ink(P.grey1, P.bg0), P.bg0);
        assert!(fg >= 4.0, "fg muted: {fg:.2}:1");
        assert!(grey1 >= 3.0 - 0.05, "grey1 muted: {grey1:.2}:1");
        assert!(fg < contrast(P.fg, P.bg0), "fg recedes");
        assert!(grey1 < contrast(P.grey1, P.bg0), "grey1 recedes too, down to the floor");
        // an ink already under the floor keeps its colour
        assert_eq!(Mute::DONE.ink(P.bg4, P.bg0), P.bg4);
    }

    /// A line (a box-drawing glyph: a card's border, a rule) is a mark, not text: it recedes as
    /// a ground does, with no floor, so a border drawn in a dim grey under the floor still goes
    /// quieter with its box. A letter in that same grey keeps its colour (the floor).
    #[test]
    fn a_line_recedes_as_a_ground_does_and_text_keeps_the_floor() {
        let mut g = Grid::new(4, 3);
        let a = g.area();
        let mut pen = g.pen(P.bg0, a);
        pen.fill(a);
        let line = Style::fg(P.bg3);
        pen.put(0, 0, "╭──╮", line);
        pen.put(0, 1, "│", line);
        pen.put(1, 1, "ab", Style::fg(P.bg3));
        pen.put(3, 1, "│", line);
        pen.put(0, 2, "╰──╯", line);
        region(&mut g, a, P.bg0, Mute::DONE);
        let quiet = Mute::DONE.ground(P.bg3, P.bg0);
        assert_ne!(quiet, P.bg3, "the border's grey recedes");
        assert_lines(
            &g.to_styled_text(&[("ground", P.bg0), ("bg3", P.bg3), ("bg3·m", quiet)]),
            &["╭──╮", "│ab│", "╰──╯", "", "aaaa", "abba", "aaaa", "", "a = bg3·m on ground", "b = bg3 on ground"],
        );
    }

    /// An ink on a ground of its own (a soft pill's wash, a code block's ground) holds the floor
    /// against that ground as muted, which is what it is read against, not against the
    /// region's: a muted tag's text stays at 3:1 or more on its muted wash.
    #[test]
    fn text_on_its_own_ground_holds_the_floor_against_it() {
        let mut g = Grid::new(12, 1);
        let a = g.area();
        let mut pen = g.pen(P.bg0, a);
        pen.fill(a);
        for (i, ink) in [P.aqua, P.purple, P.red, P.yellow].into_iter().enumerate() {
            parts::tag(&mut pen, 3 * i as u16, 0, "a", ink);
        }
        let before = g.clone();
        region(&mut g, a, P.bg0, Mute::DONE);
        for x in (1..12).step_by(3) {
            let (b, c) = (before.get(x, 0).unwrap().style, g.get(x, 0).unwrap().style);
            let (fg, bg) = (c.fg.unwrap(), c.bg.unwrap());
            assert_eq!(bg, Mute::DONE.ground(b.bg.unwrap(), P.bg0), "the wash is muted as a ground");
            assert!(contrast(fg, bg) >= 3.0 - 0.05, "x {x}: {:.2}:1 on its wash", contrast(fg, bg));
            assert_ne!(fg, b.fg.unwrap(), "x {x}: and the text still recedes");
            assert!(distance(fg, P.bg0) <= distance(b.fg.unwrap(), P.bg0) + 1e-6);
        }
        // an ink already under the floor on its own ground (a changed token in a diff: orange
        // on the strong green tint) recedes with that ground, never under the contrast it had
        let mut g = Grid::new(1, 1);
        g.put(0, 0, "a", Style::fg(P.orange).on(P.hl_green));
        let a = g.area();
        region(&mut g, a, P.bg0, Mute::DONE);
        let c = g.get(0, 0).unwrap().style;
        let (fg, bg) = (c.fg.unwrap(), c.bg.unwrap());
        assert!(contrast(P.orange, P.hl_green) < 3.0, "the case: under the floor before muting");
        assert_ne!(fg, P.orange, "the token recedes with its tint");
        assert!(contrast(fg, bg) >= contrast(P.orange, P.hl_green) - 0.05, "{:.2}:1", contrast(fg, bg));
    }

    /// `Strip` takes every hue away: a red and a green of one lightness go one grey.
    #[test]
    fn strip_takes_the_grounds_tint() {
        let s = Mute { toward: 0.5, hue: Hue::Strip, floor: 1.0 };
        let (r, g) = (s.ink(P.red, P.bg0), s.ink(P.green, P.bg0));
        let (ro, go, bo) = (r.to_oklab(), g.to_oklab(), P.bg0.to_oklab());
        for o in [ro, go] {
            assert!((o.a - bo.a).abs() < 0.01 && (o.b - bo.b).abs() < 0.01, "{o:?} has the ground's tint {bo:?}");
        }
    }

    /// A picture recedes with the cells: each pixel blended as a ground is, alpha kept.
    #[test]
    fn a_picture_is_muted_pixel_by_pixel() {
        let img = Image::from_rgba(2, 1, vec![P.red.0, P.red.1, P.red.2, 255, P.bg0.0, P.bg0.1, P.bg0.2, 128]);
        let out = image(&img, P.bg0, Mute::DONE);
        let r = Mute::DONE.ground(P.red, P.bg0);
        assert_eq!(out.rgba, vec![r.0, r.1, r.2, 255, P.bg0.0, P.bg0.1, P.bg0.2, 128]);
        assert_ne!(out.id, img.id, "a muted picture is another picture to the terminal");
    }

    /// For any grid, rectangle and factor: no panic, nothing outside the rectangle changes, the
    /// glyphs and widths inside do not change, and no colour moves away from the ground.
    #[test]
    fn fuzz_mute_stays_in_its_rect_and_never_moves_a_colour_away() {
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut below = |n: u32| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % n.max(1) as u64) as u32
        };
        let colors = [
            P.bg0,
            P.bg1,
            P.bg3,
            P.fg,
            P.grey0,
            P.grey1,
            P.red,
            P.green,
            P.yellow,
            P.purple,
            P.bg_red,
            Rgb(0, 0, 0),
            Rgb(255, 255, 255),
            Rgb(46, 53, 59),
        ];
        let words = ["a", "日本", "👍", "x日y", " ", "é", "wide漢字", "👩\u{200d}💻", "--", "co\u{AD}op"];
        for case in 0..400 {
            let (w, h) = (1 + below(30) as u16, 1 + below(5) as u16);
            let mut g = Grid::new(w, h);
            let ground = colors[below(colors.len() as u32) as usize];
            for _ in 0..below(14) {
                let mut st = Style::default();
                if below(5) > 0 {
                    st.fg = Some(colors[below(colors.len() as u32) as usize]);
                }
                if below(4) > 0 {
                    st.bg = Some(if below(2) == 0 { ground } else { colors[below(colors.len() as u32) as usize] });
                }
                if below(4) == 0 {
                    st.ul = crate::style::Underline::Curly;
                    st.ul_color = Some(colors[below(colors.len() as u32) as usize]);
                }
                st.bold = below(2) == 0;
                g.put(below(w as u32) as u16, below(h as u32) as u16, words[below(words.len() as u32) as usize], st);
            }
            let r = match below(6) {
                0 => Rect::new(u16::MAX - below(3) as u16, 0, u16::MAX, u16::MAX),
                1 => Rect::new(0, 0, 0, 0),
                2 => g.area(),
                _ => Rect::new(below(w as u32) as u16, below(h as u32) as u16, below(w as u32 + 3) as u16, below(h as u32 + 2) as u16),
            };
            let m = Mute {
                toward: [0.0, 0.2, 0.35, 0.5, 1.0, f32::NAN, -1.0, 7.0][below(8) as usize],
                hue: if below(2) == 0 { Hue::Keep } else { Hue::Strip },
                floor: [1.0, 3.0, 4.5, 30.0, f32::NAN][below(5) as usize],
            };
            let before = g.clone();
            region(&mut g, r, ground, m);
            let inside = r.intersect(g.area());
            for y in 0..h {
                for x in 0..w {
                    let (b, a) = (before.get(x, y).unwrap(), g.get(x, y).unwrap());
                    assert_eq!((&b.sym, b.width), (&a.sym, a.width), "case {case} ({x},{y}): the glyph is kept");
                    let within = x >= inside.x && x < inside.right() && y >= inside.y && y < inside.bottom();
                    if !within {
                        assert_eq!(b, a, "case {case} ({x},{y}) outside {r:?}");
                        continue;
                    }
                    for (was, now) in [(b.style.fg, a.style.fg), (b.style.bg, a.style.bg), (b.style.ul_color, a.style.ul_color)] {
                        assert_eq!(was.is_some(), now.is_some(), "case {case}: a colour is neither added nor taken away");
                        if let (Some(was), Some(now)) = (was, now) {
                            assert!(
                                distance(now, ground) <= distance(was, ground) + 1e-6,
                                "case {case} ({x},{y}) {m:?}: {was:?} -> {now:?} moved away from {ground:?}"
                            );
                        }
                    }
                    if b.style.bg == Some(ground) {
                        assert_eq!(a.style.bg, Some(ground), "case {case}: the ground is unchanged");
                    }
                }
            }
        }
    }
}
