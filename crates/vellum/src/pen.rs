//! The pen: a grid, a clip and a ground held together, so a component's writes cannot land
//! outside its clip or on another ground, and no call passes a foreground and a ground side by
//! side.
//!
//! It began as `plot`'s private helper; `parts`, the widgets and the plots' `draw` take one in
//! place of `(grid, ground, clip)`. A caller with a grid makes one where it draws:
//! `parts::tag(&mut g.pen(ground, clip), x, y, "3", p.purple)`, and a row with a second ground
//! lends it with [`Pen::on`]. The timeline's and the meters' `draw` still take the three apart.

use crate::color::Rgb;
use crate::grid::Grid;
use crate::layout::Rect;
use crate::style::Style;
use crate::text::width;
use crate::widgets::Piece;

/// Writes into one region of a grid: every write lands inside the clip, and on the ground unless
/// it brings its own ([`Pen::put_own`]).
pub struct Pen<'g> {
    pub g: &'g mut Grid,
    /// Never larger than the grid.
    pub clip: Rect,
    pub ground: Rgb,
}

impl Grid {
    /// A pen on this grid that writes on `ground` and nowhere outside `clip`. It paints
    /// nothing until asked to.
    pub fn pen(&mut self, ground: Rgb, clip: Rect) -> Pen<'_> {
        let clip = clip.intersect(self.area());
        Pen { g: self, clip, ground }
    }
}

impl<'g> Pen<'g> {
    /// Claim `r` (inside `clip`) and fill it with the ground: the pen of a component that owns
    /// a rectangle.
    pub fn new(g: &'g mut Grid, r: Rect, ground: Rgb, clip: Rect) -> Pen<'g> {
        let mut pen = g.pen(ground, clip.intersect(r));
        pen.fill(pen.clip);
        pen
    }

    /// The same grid and clip on another ground, lent for as long as the returned pen lives: a
    /// row with two grounds (a zebra stripe, a focus tint) writes its second ground through it.
    /// Nothing is copied or painted.
    pub fn on(&mut self, ground: Rgb) -> Pen<'_> {
        Pen { g: &mut *self.g, clip: self.clip, ground }
    }

    /// Paint `r`, as much of it as is inside the clip, with the ground.
    pub fn fill(&mut self, r: Rect) {
        self.g.fill(r.intersect(self.clip), Style::default().on(self.ground));
    }

    /// Text at (x, y) in `st` on the pen's ground, whatever ground `st` names. Returns the x
    /// after the text, as `Grid::put_clipped` does (past the clip when the text was cut).
    pub fn put(&mut self, x: u16, y: u16, s: &str, st: Style) -> u16 {
        self.g.put_clipped(x, y, s, st.on(self.ground), self.clip)
    }

    /// Text at (x, y) in `st` as given, for a run that brings its own ground (a pill's body, a
    /// status bar's segment). Still inside the clip.
    pub fn put_own(&mut self, x: u16, y: u16, s: &str, st: Style) -> u16 {
        self.g.put_clipped(x, y, s, st, self.clip)
    }

    /// Is the cell inside the clip? Signed, for callers whose arithmetic can leave the grid.
    pub fn inside(&self, x: i64, y: i64) -> bool {
        x >= self.clip.x as i64 && x < self.clip.right() as i64 && y >= self.clip.y as i64 && y < self.clip.bottom() as i64
    }

    /// One character in `fg` on the ground, if (x, y) is inside the clip.
    pub fn ch(&mut self, x: i64, y: i64, c: char, fg: Rgb) {
        if self.inside(x, y) {
            let mut b = [0u8; 4];
            self.g.put_clipped(x as u16, y as u16, c.encode_utf8(&mut b), Style::fg(fg).on(self.ground), self.clip);
        }
    }

    /// Text starting at (x, y), at signed coordinates; the part outside the clip is dropped.
    pub fn text(&mut self, x: i64, y: i64, s: &str, st: Style) {
        if x >= 0 && x < self.clip.right() as i64 && y >= self.clip.y as i64 && y < self.clip.bottom() as i64 {
            self.g.put_clipped(x as u16, y as u16, s, st.on(self.ground), self.clip);
        }
    }

    /// Pieces in a row from (x, y), each on the ground.
    pub fn pieces(&mut self, x: i64, y: i64, ps: &[Piece]) {
        let mut x = x;
        for (s, st) in ps {
            self.text(x, y, s, *st);
            x += width(s) as i64;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grid::assert_lines;

    /// A pen writes on its ground and inside its clip, whatever style and place it is handed;
    /// `put_own` keeps the run's own ground and still stops at the clip.
    #[test]
    fn a_pen_writes_on_its_ground_and_inside_its_clip() {
        let (ground, other, ink) = (Rgb(5, 5, 5), Rgb(9, 9, 9), Rgb(1, 1, 1));
        let mut g = Grid::new(8, 2);
        let mut pen = g.pen(ground, Rect::new(1, 0, 5, 1));
        assert_eq!(pen.put(0, 0, "abcd", Style::fg(ink).on(other)), 4, "the x after the text, cut or not");
        assert_eq!(pen.put_own(4, 0, "wxyz", Style::fg(ink).on(other)), 8);
        pen.put(1, 1, "below the clip", Style::fg(ink));
        pen.ch(-3, 0, 'n', ink);
        pen.text(i64::MAX, 0, "far", Style::fg(ink));
        assert_lines(
            &g.to_styled_text(&[("ground", ground), ("other", other), ("ink", ink)]),
            &[" bcdwx", "", "", ".aaabb..", "........", "", "a = ink on ground", "b = ink on other"],
        );
    }

    /// `on` lends the same grid and clip with another ground, for a row with two grounds (a
    /// zebra stripe, a focus tint): its writes land on that ground and inside the same clip, and
    /// the pen it was lent from writes on its own ground again afterwards.
    #[test]
    fn on_lends_the_grid_and_clip_with_another_ground() {
        let (ground, stripe, ink) = (Rgb(5, 5, 5), Rgb(7, 7, 7), Rgb(1, 1, 1));
        let mut g = Grid::new(8, 2);
        let mut pen = g.pen(ground, Rect::new(1, 0, 6, 2));
        let mut row = pen.on(stripe);
        assert_eq!(row.clip, Rect::new(1, 0, 6, 2), "the clip is lent unchanged");
        row.fill(Rect::new(0, 1, 8, 1));
        row.put(0, 0, "abc", Style::fg(ink).on(ground));
        pen.put(3, 0, "xyz", Style::fg(ink));
        assert_lines(
            &g.to_styled_text(&[("ground", ground), ("stripe", stripe), ("ink", ink)]),
            &[" bcxyz", "", "", ".aabbb..", ".cccccc.", "", "a = ink on stripe", "b = ink on ground", "c = - on stripe"],
        );
    }

    /// `Pen::new` claims its rectangle: every cell of it inside the clip is on the ground
    /// before anything is drawn. A clip larger than the grid is cut to the grid.
    #[test]
    fn a_new_pen_fills_the_rectangle_it_claims() {
        let ground = Rgb(5, 5, 5);
        let mut g = Grid::new(6, 2);
        let pen = Pen::new(&mut g, Rect::new(2, 0, 9, 9), ground, Rect::new(0, 0, u16::MAX, 1));
        assert_eq!(pen.clip, Rect::new(2, 0, 4, 1));
        assert_lines(&g.to_styled_text(&[("ground", ground)]), &["", "", "", "..aaaa", "......", "", "a = - on ground"]);
    }
}
