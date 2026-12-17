//! Selecting what a grid shows: a range of cells, its text, its highlight, and what one more
//! click selects.
//!
//! An app that turns mouse reporting on takes the terminal's own selection away (the terminal
//! hands presses and drags to the app), so the app has to give it back: [`Selection`] is the
//! range between where a drag began and where it is, [`Selection::text`] what that range holds
//! on the frame on screen, [`highlight`] how it shows, [`unit_at`] what a double or triple click
//! selects, and [`Clicks`] tells the second click from the first. `term::clipboard` is the
//! sequence that puts the text on the person's clipboard, and `run::Screen::copy` sends it.
//!
//! The text is read from the grid, the one thing that knows what was on screen:
//!
//! - a wide glyph is taken whole, whichever of its two cells the range ends on;
//! - each row loses its trailing blanks, rows join with a newline, and blank rows at either end
//!   go. A grid does not know which rows are one wrapped paragraph, so a wrapped line copies as
//!   the rows it was drawn as;
//! - a cell the caller's `skip` names (a border, a gutter mark) reads as a blank;
//! - rows the range covers from the clip's left edge lose the indent they share, so a block
//!   copied out of an indented card keeps its shape and not the card's margin.

use crate::color::Palette;
use crate::grid::{Cell, Grid};
use crate::layout::Rect;
use crate::Rgb;

/// Two clicks on one cell this close together (seconds) are a double click.
pub const DOUBLE_CLICK: f64 = 0.45;

/// A range of cells in reading order between two ends, both included. `anchor` is where the
/// drag began and `head` where it is: either may come first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Selection {
    pub anchor: (u16, u16),
    pub head: (u16, u16),
}

impl Selection {
    pub fn new(anchor: (u16, u16), head: (u16, u16)) -> Selection {
        Selection { anchor, head }
    }

    /// The two ends in reading order: the first cell and the last.
    pub fn ordered(&self) -> ((u16, u16), (u16, u16)) {
        if (self.anchor.1, self.anchor.0) <= (self.head.1, self.head.0) {
            (self.anchor, self.head)
        } else {
            (self.head, self.anchor)
        }
    }

    /// The cells the range covers inside `clip`, a row at a time: (row, first column, last
    /// column). The first row starts at the first end, the last row stops at the last end, and
    /// the rows between run the clip's width. A wide glyph cut by either end is taken whole.
    pub fn spans(&self, grid: &Grid, clip: Rect) -> Vec<(u16, u16, u16)> {
        let clip = clip.intersect(grid.area());
        if clip.is_empty() {
            return Vec::new();
        }
        let ((x0, y0), (x1, y1)) = self.ordered();
        let (left, right) = (clip.x, clip.right() - 1);
        let mut out = Vec::new();
        for y in y0.max(clip.y)..=y1.min(clip.bottom() - 1) {
            let mut xs = if y == y0 { x0.max(left) } else { left };
            let mut xe = if y == y1 { x1.min(right) } else { right };
            if xs > xe {
                continue;
            }
            // the right half of a wide glyph brings its lead, and a lead its right half
            if xs > left && grid.get(xs, y).is_some_and(|c| c.width == 0) {
                xs -= 1;
            }
            if xe < right && grid.get(xe, y).is_some_and(|c| c.width == 2) {
                xe += 1;
            }
            out.push((y, xs, xe));
        }
        out
    }

    /// The text the range holds on `grid`, as the module docs say. `skip` names the cells that
    /// are not text (see [`is_rule`]).
    pub fn text(&self, grid: &Grid, clip: Rect, skip: impl Fn(&Cell) -> bool) -> String {
        let clip = clip.intersect(grid.area());
        let mut buf = [0u8; 4];
        // each row's text, and whether the range covers it from the clip's left edge
        let mut rows: Vec<(String, bool)> = Vec::new();
        for (y, xs, xe) in self.spans(grid, clip) {
            let mut s = String::new();
            for x in xs..=xe {
                match grid.get(x, y) {
                    Some(c) if c.width == 0 => {}
                    Some(c) if skip(c) => s.push(' '),
                    Some(c) => s.push_str(c.sym.as_str(&mut buf)),
                    None => {}
                }
            }
            rows.push((s.trim_end().to_string(), xs == clip.x));
        }
        let indent = |s: &str| s.chars().take_while(|c| *c == ' ').count();
        // the indent the covered rows share, measured on each whole row: a range that starts
        // inside its first row still knows where that row began
        let whole = |y: u16| (clip.x..clip.right()).position(|x| grid.get(x, y).is_some_and(|c| !blank(c) && !skip(c)));
        let shared = self.spans(grid, clip).iter().filter_map(|&(y, _, _)| whole(y)).min().unwrap_or(0);
        let lines: Vec<&str> = rows.iter().map(|(s, full)| if *full { &s[shared.min(indent(s))..] } else { s.trim_start() }).collect();
        let first = lines.iter().position(|l| !l.is_empty()).unwrap_or(lines.len());
        let last = lines.iter().rposition(|l| !l.is_empty()).map_or(first, |i| i + 1);
        lines[first..last].join("\n")
    }
}

/// A box-drawing or block glyph (U+2500 to U+259F): a border, a rule, a bar. The `skip` most
/// apps want for [`Selection::text`], and what bounds a word, a field and a line in [`unit_at`].
pub fn is_rule(cell: &Cell) -> bool {
    let mut buf = [0u8; 4];
    cell.sym.as_str(&mut buf).chars().next().is_some_and(|c| ('\u{2500}'..='\u{259f}').contains(&c))
}

/// What one more click selects around a cell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unit {
    /// The run of glyphs with no blank in it, without the punctuation that wraps it: a word, a
    /// path with its line (`src/run.rs:42`), a URL, an id.
    Word,
    /// The run of cells drawn in the clicked cell's ink and attributes, blanks inside included:
    /// a code span, a badge, a link's label. Only useful where the app knows the ink marks one.
    Span,
    /// What sits between two gaps of two or more blanks: a table cell's value.
    Field,
    /// The row, from its first glyph to its last.
    Line,
}

/// The unit around (x, y), inside `clip`; `None` on a blank, on a rule and off the grid.
pub fn unit_at(grid: &Grid, x: u16, y: u16, unit: Unit, clip: Rect) -> Option<Selection> {
    let clip = clip.intersect(grid.area());
    if !clip.contains(x, y) {
        return None;
    }
    // a wide glyph's right half stands for its lead
    let x = if grid.get(x, y)?.width == 0 && x > clip.x { x - 1 } else { x };
    let text = |x: u16| grid.get(x, y).is_some_and(|c| !blank(c) && !is_rule(c));
    let (left, right) = (clip.x, clip.right() - 1);
    // in a field: not a rule, and not a blank of a gap (two blanks or more, or one at an edge)
    let rule = |i: u16| grid.get(i, y).is_none_or(is_rule);
    let gap = |i: u16| !text(i) && (i == left || i == right || !text(i - 1) || !text(i + 1));
    if !text(x) && (unit != Unit::Field || rule(x) || gap(x)) {
        return None;
    }
    // grow from x while `joins(from, to)` lets the next cell in
    let grow = |joins: &dyn Fn(u16) -> bool| {
        let (mut a, mut b) = (x, x);
        while a > left && joins(a - 1) {
            a -= 1;
        }
        while b < right && joins(b + 1) {
            b += 1;
        }
        (a, b)
    };
    let (a, b) = match unit {
        Unit::Word => {
            let (a, b) = grow(&|i| text(i));
            trim_wrapping(grid, y, a, b)
        }
        Unit::Span => {
            let ink = grid.get(x, y)?.style;
            let same = |i: u16| {
                grid.get(i, y)
                    .is_some_and(|c| !is_rule(c) && (c.style.fg, c.style.bold, c.style.italic, c.style.ul) == (ink.fg, ink.bold, ink.italic, ink.ul))
            };
            trim_blanks(grow(&same), &text)
        }
        Unit::Field => trim_blanks(grow(&|i| !rule(i) && !gap(i)), &text),
        Unit::Line => {
            let a = (left..=right).find(|&i| text(i))?;
            let b = (left..=right).rfind(|&i| text(i))?;
            (a, b)
        }
    };
    Some(Selection::new((a, y), (b, y)))
}

fn blank(c: &Cell) -> bool {
    let mut buf = [0u8; 4];
    c.width > 0 && c.sym.as_str(&mut buf).trim().is_empty()
}

fn trim_blanks((mut a, mut b): (u16, u16), text: &dyn Fn(u16) -> bool) -> (u16, u16) {
    while a < b && !text(a) {
        a += 1;
    }
    while b > a && !text(b) {
        b -= 1;
    }
    (a, b)
}

/// A word without what wraps it: closing punctuation, a quote, and a bracket at either end go
/// (one that wraps the whole word, or one with no partner inside it). `(src/run.rs:42),` is
/// `src/run.rs:42`; `f(x)` stays whole.
fn trim_wrapping(grid: &Grid, y: u16, mut a: u16, mut b: u16) -> (u16, u16) {
    let at = |x: u16| {
        let mut buf = [0u8; 4];
        grid.get(x, y).and_then(|c| c.sym.as_str(&mut buf).chars().next()).unwrap_or(' ')
    };
    let count = |a: u16, b: u16, want: char| (a..=b).filter(|&x| at(x) == want).count();
    loop {
        let (first, last) = (at(a), at(b));
        // a bracket goes when it has no partner inside, or when the pair wraps the whole word
        let wraps = matches!((first, last), ('(', ')') | ('[', ']') | ('{', '}') | ('<', '>'));
        let pair = |open: char, close: char| wraps || count(a, b, open) != count(a, b, close);
        let lead = match first {
            '(' => pair('(', ')'),
            '[' => pair('[', ']'),
            '{' => pair('{', '}'),
            '<' => pair('<', '>'),
            '"' | '\'' | '`' | '\u{201c}' | '\u{2018}' => true,
            _ => false,
        };
        let trail = match last {
            ')' => pair('(', ')'),
            ']' => pair('[', ']'),
            '}' => pair('{', '}'),
            '>' => pair('<', '>'),
            '"' | '\'' | '`' | '\u{201d}' | '\u{2019}' | ',' | '.' | ';' | ':' | '!' | '?' | '\u{2026}' => true,
            _ => false,
        };
        // a wide glyph's right half reads as its lead: step over both
        if trail && b > a {
            b -= 1;
            while b > a && grid.get(b, y).is_some_and(|c| c.width == 0) {
                b -= 1;
            }
        } else if lead && a < b {
            a += 1;
        } else {
            return (a, b);
        }
    }
}

/// How a selection shows: the ground under its cells, and the ink a glyph takes when its own
/// would not read on that ground.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Look {
    pub ground: Rgb,
    pub ink: Rgb,
}

impl Look {
    /// The palette's visual-mode ground under its foreground.
    pub fn of(p: &Palette) -> Look {
        Look { ground: p.bg_visual, ink: p.fg }
    }
}

/// The least contrast (WCAG ratio) a glyph's own ink keeps against the selection's ground
/// before it takes the look's ink: 3, the ratio the guidelines ask of large text and of marks.
const READABLE: f32 = 3.0;

/// The least saturation (`(max - min) / max` of the channels) that makes a colour an accent, a
/// colour that says something (a state's green, a link's aqua), and not a grey or the plain
/// ink. Everforest's greys are under 0.1 and its foreground 0.19; its accents start at 0.28.
const ACCENT: f32 = 0.25;

/// What a glyph is to a selection drawn over it.
#[derive(PartialEq)]
enum Shape {
    /// A cap that rounds the end of a filled run (the powerline glyphs a pill ends in): it is
    /// the shape of a ground the cell just lost.
    Cap,
    /// A block element: a bar's cells, a shade. Its colour is the mark itself.
    Block,
    Text,
}

fn shape(sym: &str) -> Shape {
    match sym.chars().next() {
        Some('\u{e0b0}'..='\u{e0bf}') => Shape::Cap,
        Some('\u{2580}'..='\u{259f}') => Shape::Block,
        _ => Shape::Text,
    }
}

/// Show `sel` on what is already drawn: every cell it covers inside `clip` moves to the look's
/// ground, whatever ground it was on (a zebra stripe, a focus tint, a badge's fill), and keeps
/// its glyph and its attributes. What the glyph is drawn in:
///
/// - text keeps its colour only when that is an accent (a saturated colour: a state, a link)
///   that still reads on the new ground; every other ink, a grey included, becomes the look's
///   ink. Why not keep a grey that passes the contrast test: grey on the selection is the
///   weakest text of a selected row, and a selection is read, not skimmed;
/// - a cap at the end of a filled run (a pill's rounded ends) is drawn in the look's ground,
///   so it vanishes into the highlight. Why: its fill is gone, and in any ink it is a bright
///   half disc beside the text it used to frame;
/// - a block element keeps its own colour, whatever its contrast: lifted to the look's ink, a
///   bar's track turns into a solid bright block.
///
/// Dim and reverse go, since both are drawn from the ground the cell just lost. No glyph
/// changes, and nothing outside the range or the clip.
pub fn highlight(grid: &mut Grid, sel: &Selection, clip: Rect, look: Look) {
    let mut buf = [0u8; 4];
    for (y, xs, xe) in sel.spans(grid, clip) {
        for x in xs..=xe {
            let Some(cell) = grid.get_mut(x, y) else { continue };
            let shape = shape(cell.sym.as_str(&mut buf));
            let style = &mut cell.style;
            // a reversed cell shows its ground's colour as its ink
            let own = if style.reverse { style.bg } else { style.fg };
            style.fg = Some(match (shape, own) {
                (Shape::Cap, _) => look.ground,
                (Shape::Block, Some(own)) => own,
                (Shape::Text, Some(own)) if !style.reverse && saturation(own) >= ACCENT && contrast(own, look.ground) >= READABLE => own,
                _ => look.ink,
            });
            (style.bg, style.dim, style.reverse) = (Some(look.ground), false, false);
        }
    }
}

/// How far a colour is from grey, 0 to 1: the spread of its channels over the largest.
fn saturation(c: Rgb) -> f32 {
    let (max, min) = (c.0.max(c.1).max(c.2), c.0.min(c.1).min(c.2));
    if max == 0 {
        0.0
    } else {
        (max - min) as f32 / max as f32
    }
}

/// WCAG contrast ratio of two colours, 1 to 21.
pub(crate) fn contrast(a: Rgb, b: Rgb) -> f32 {
    let lum = |c: Rgb| {
        let lin = |v: u8| {
            let v = v as f32 / 255.0;
            if v <= 0.03928 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * lin(c.0) + 0.7152 * lin(c.1) + 0.0722 * lin(c.2)
    };
    let (la, lb) = (lum(a), lum(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

/// Counts the clicks that land on one cell in a row: 1, 2 (a double click), 3 (a triple), then
/// 1 again. Time is the caller's, as everywhere.
#[derive(Clone, Copy, Debug, Default)]
pub struct Clicks {
    last: Option<((u16, u16), f64)>,
    count: u8,
}

impl Clicks {
    /// A click at `at`: which one of a run it is. A click on another cell, or more than
    /// [`DOUBLE_CLICK`] after the last, starts again at 1.
    pub fn click(&mut self, at: (u16, u16), now: f64) -> u8 {
        let again = self.last.is_some_and(|(cell, t)| cell == at && now - t <= DOUBLE_CLICK && now >= t);
        self.count = if again && self.count < 3 { self.count + 1 } else { 1 };
        self.last = Some((at, now));
        self.count
    }

    /// Forget the run: the next click is a first click.
    pub fn reset(&mut self) {
        *self = Clicks::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::EVERFOREST;
    use crate::grid::assert_lines;
    use crate::Style;

    const P: Palette = EVERFOREST;

    fn page(rows: &[&str]) -> Grid {
        let w = rows.iter().map(|r| crate::text::width(r)).max().unwrap_or(0) as u16;
        let mut g = Grid::new(w, rows.len() as u16);
        g.fill(g.area(), Style::fg(P.fg).on(P.bg0));
        for (y, r) in rows.iter().enumerate() {
            g.put(0, y as u16, r, Style::fg(P.fg).on(P.bg0));
        }
        g
    }

    fn text_of(g: &Grid, sel: Option<Selection>) -> Option<String> {
        sel.map(|s| s.text(g, g.area(), is_rule))
    }

    #[test]
    fn a_range_reads_in_order_whichever_end_came_first() {
        let g = page(&["alpha beta", "gamma     ", "delta eps "]);
        let down = Selection::new((6, 0), (4, 2));
        let up = Selection::new((4, 2), (6, 0));
        assert_eq!(down.spans(&g, g.area()), vec![(0, 6, 9), (1, 0, 9), (2, 0, 4)]);
        assert_eq!(up.spans(&g, g.area()), down.spans(&g, g.area()));
        assert_eq!(down.text(&g, g.area(), is_rule), "beta\ngamma\ndelta");
    }

    #[test]
    fn rows_lose_trailing_blanks_and_blank_rows_at_the_ends_go() {
        let g = page(&["          ", "one       ", "          ", "two       ", "          "]);
        assert_eq!(Selection::new((0, 0), (9, 4)).text(&g, g.area(), is_rule), "one\n\ntwo");
        assert_eq!(Selection::new((0, 0), (9, 0)).text(&g, g.area(), is_rule), "");
    }

    #[test]
    fn a_wide_glyph_is_taken_whole_from_either_half() {
        let g = page(&["a漢字b"]);
        // 漢 is cells 1-2, 字 cells 3-4: a range from 漢's right half to 字's lead takes both
        let sel = Selection::new((2, 0), (3, 0));
        assert_eq!(sel.spans(&g, g.area()), vec![(0, 1, 4)]);
        assert_eq!(sel.text(&g, g.area(), is_rule), "漢字");
    }

    #[test]
    fn skipped_cells_read_as_blanks_and_the_shared_indent_goes() {
        let g = page(&["│ fn main() {  │", "│     run();   │", "│ }            │"]);
        let all = Selection::new((0, 0), (15, 2));
        assert_eq!(all.text(&g, g.area(), is_rule), "fn main() {\n    run();\n}");
        assert_eq!(all.text(&g, g.area(), |_| false), "│ fn main() {  │\n│     run();   │\n│ }            │");
        // a range that starts inside the first row keeps the later rows' shape
        assert_eq!(Selection::new((5, 0), (15, 1)).text(&g, g.area(), is_rule), "main() {\n    run();");
    }

    #[test]
    fn the_clip_bounds_the_range() {
        let g = page(&["0123456789", "abcdefghij", "ABCDEFGHIJ"]);
        let sel = Selection::new((0, 0), (9, 2));
        let clip = Rect::new(2, 1, 5, 9);
        assert_eq!(sel.spans(&g, clip), vec![(1, 2, 6), (2, 2, 6)]);
        assert_eq!(sel.text(&g, clip, is_rule), "cdefg\nCDEFG");
        assert_eq!(sel.spans(&g, Rect::new(40, 40, 5, 5)), vec![]);
    }

    #[test]
    fn a_double_click_takes_the_word_without_what_wraps_it() {
        let g = page(&["see (src/run.rs:42), `f(x)` or \"quoted\"… https://a.b/c?d=1. "]);
        let word = |x: u16| text_of(&g, unit_at(&g, x, 0, Unit::Word, g.area()));
        assert_eq!(word(0).as_deref(), Some("see"));
        assert_eq!(word(8).as_deref(), Some("src/run.rs:42"));
        assert_eq!(word(4).as_deref(), Some("src/run.rs:42"), "the bracket itself selects what it wraps");
        assert_eq!(word(23).as_deref(), Some("f(x)"));
        assert_eq!(word(34).as_deref(), Some("quoted"));
        assert_eq!(word(45).as_deref(), Some("https://a.b/c?d=1"));
        assert_eq!(word(3), None, "a blank selects nothing");
    }

    #[test]
    fn a_word_stops_at_a_rule_and_takes_wide_glyphs_whole() {
        let g = page(&["│漢字x│ ─── "]);
        assert_eq!(text_of(&g, unit_at(&g, 2, 0, Unit::Word, g.area())).as_deref(), Some("漢字x"));
        assert_eq!(unit_at(&g, 2, 0, Unit::Word, g.area()), Some(Selection::new((1, 0), (5, 0))));
        assert_eq!(unit_at(&g, 0, 0, Unit::Word, g.area()), None, "a border is not text");
        assert_eq!(unit_at(&g, 8, 0, Unit::Word, g.area()), None);
    }

    #[test]
    fn a_field_is_what_sits_between_wide_gaps() {
        let g = page(&[" #412  fix the flaky test  2 h ago │ open "]);
        let field = |x: u16| text_of(&g, unit_at(&g, x, 0, Unit::Field, g.area()));
        assert_eq!(field(2).as_deref(), Some("#412"));
        assert_eq!(field(10).as_deref(), Some("fix the flaky test"));
        assert_eq!(field(10), field(14), "the blank between two words is in the field");
        assert_eq!(field(28).as_deref(), Some("2 h ago"));
        assert_eq!(field(38).as_deref(), Some("open"));
        assert_eq!(field(5), None, "a gap is no field");
    }

    #[test]
    fn a_span_is_the_run_in_one_ink_and_a_line_the_row() {
        let mut g = page(&["│ run cargo test -p vellum now  │"]);
        g.put(6, 0, "cargo test -p vellum", Style::fg(P.aqua).on(P.bg0));
        assert_eq!(text_of(&g, unit_at(&g, 12, 0, Unit::Span, g.area())).as_deref(), Some("cargo test -p vellum"));
        assert_eq!(text_of(&g, unit_at(&g, 2, 0, Unit::Span, g.area())).as_deref(), Some("run"));
        assert_eq!(text_of(&g, unit_at(&g, 12, 0, Unit::Line, g.area())).as_deref(), Some("run cargo test -p vellum now"));
        assert_eq!(unit_at(&g, 30, 0, Unit::Line, g.area()), None, "a click on a blank selects nothing");
    }

    #[test]
    fn the_highlight_moves_every_ground_and_keeps_ink_that_reads() {
        let mut g = Grid::new(14, 2);
        g.fill(g.area(), Style::fg(P.fg).on(P.bg0));
        g.put(0, 0, "plain ", Style::fg(P.fg).on(P.bg0));
        g.put(6, 0, "ok ", Style::fg(P.green).on(P.bg1));
        g.put(9, 0, "faint", Style::fg(P.bg3).on(P.bg0).dim());
        g.put(0, 1, "inverse", Style { reverse: true, ..Style::fg(P.bg0).on(P.purple) });
        let area = g.area();
        highlight(&mut g, &Selection::new((2, 0), (3, 1)), area, Look::of(&P));
        assert_lines(
            &g.to_styled_text(&[
                ("ground", P.bg0),
                ("stripe", P.bg1),
                ("selected", P.bg_visual),
                ("ink", P.fg),
                ("green", P.green),
                ("purple", P.purple),
            ]),
            &[
                "plain ok faint",
                "inverse",
                "",
                "aabbbbcccbbbbb",
                "bbbbdddaaaaaaa",
                "",
                "a = ink on ground",
                "b = ink on selected",
                "c = green on selected",
                "d = ground on purple reverse",
            ],
        );
    }

    /// Under a selection only an accent keeps its colour. A grey (an age cell, a dim note) is
    /// plain ink: grey on plum was the lowest contrast in a selected row. A pill's caps vanish
    /// into the highlight (glyph kept, drawn in the ground's colour), where lifting their ink
    /// made a solid cream block of a count pill; a block glyph keeps its own colour, so a bar
    /// stays a bar. Found by a reviewer on the table shots, 2026-12-16.
    #[test]
    fn the_highlight_lifts_greys_hides_pill_caps_and_leaves_blocks_their_colour() {
        let mut g = Grid::new(16, 1);
        g.fill(g.area(), Style::fg(P.fg).on(P.bg0));
        g.put(0, 0, "2 h", Style::fg(P.grey1).on(P.bg1));
        g.put(4, 0, "ok", Style::fg(P.green).on(P.bg1));
        let area = g.area();
        crate::parts::pill(&mut g.pen(P.bg0, area), 7, 0, "3", crate::parts::Pill { fill: P.grey2, ink: P.bg0 });
        g.put(11, 0, "██▌", Style::fg(P.bg3).on(P.bg0));
        let glyphs = g.to_text();
        highlight(&mut g, &Selection::new((0, 0), (15, 0)), area, Look::of(&P));
        assert_eq!(g.to_text(), glyphs, "no glyph changes");
        assert_lines(
            &g.to_styled_text(&[("selected", P.bg_visual), ("ink", P.fg), ("green", P.green), ("track", P.bg3)]),
            &[
                glyphs.trim_end(),
                "",
                "aaaabbacdcaeeeaa",
                "",
                "a = ink on selected",
                "b = green on selected",
                "c = selected on selected",
                "d = ink on selected bold",
                "e = track on selected",
            ],
        );
    }

    #[test]
    fn the_highlight_stays_in_its_clip_and_takes_wide_glyphs_whole() {
        let mut g = page(&["a漢字b", "cdefgh"]);
        let before = g.clone();
        highlight(&mut g, &Selection::new((2, 0), (5, 1)), Rect::new(0, 0, 6, 1), Look::of(&P));
        let on = |x: u16, y: u16| g.get(x, y).unwrap().style.bg == Some(P.bg_visual);
        assert_eq!((0..6).map(|x| on(x, 0)).collect::<Vec<_>>(), [false, true, true, true, true, true]);
        assert_eq!(g.cells[6..], before.cells[6..], "the row outside the clip is untouched");
    }

    /// Any range, clip and unit on any grid: nothing panics, the highlight changes no glyph and
    /// no cell outside the clip, and a unit lies inside the clip on the clicked row.
    #[test]
    fn fuzz_no_input_panics_and_the_highlight_stays_in_its_clip() {
        let mut seed = 0x5e1ec7u64;
        let mut rnd = |n: u64| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) % n.max(1)
        };
        let glyphs = ["a", " ", " ", "漢", "│", "─", "(", ")", ".", "e\u{301}", "🙂", "`", "x"];
        for case in 0..3000 {
            let (w, h) = (rnd(14) as u16, rnd(5) as u16);
            let mut g = Grid::new(w, h);
            for y in 0..h {
                let row: String = (0..w).map(|_| glyphs[rnd(glyphs.len() as u64) as usize]).collect();
                g.put(0, y, &row, if rnd(2) == 0 { Style::fg(P.fg).on(P.bg0) } else { Style { reverse: true, ..Style::fg(P.aqua).on(P.bg1) } });
            }
            let far = |r: &mut dyn FnMut(u64) -> u64| if r(9) == 0 { u16::MAX } else { r(18) as u16 };
            let sel = Selection::new((far(&mut rnd), far(&mut rnd)), (far(&mut rnd), far(&mut rnd)));
            let clip = Rect::new(far(&mut rnd), far(&mut rnd), far(&mut rnd), far(&mut rnd));
            let _ = sel.text(&g, clip, is_rule);
            let mut lit = g.clone();
            highlight(&mut lit, &sel, clip, Look::of(&P));
            let inside = clip.intersect(g.area());
            for y in 0..h {
                for x in 0..w {
                    let (was, is) = (g.get(x, y).unwrap(), lit.get(x, y).unwrap());
                    assert_eq!((&was.sym, was.width), (&is.sym, is.width), "case {case}: a glyph changed at ({x},{y})");
                    assert!(inside.contains(x, y) || was == is, "case {case}: ({x},{y}) is outside the clip and changed");
                }
            }
            let (x, y) = (far(&mut rnd), far(&mut rnd));
            for unit in [Unit::Word, Unit::Span, Unit::Field, Unit::Line] {
                if let Some(s) = unit_at(&g, x, y, unit, clip) {
                    let ((a, ya), (b, yb)) = s.ordered();
                    assert!(
                        ya == y && yb == y && a <= b && inside.contains(a, y) && inside.contains(b, y),
                        "case {case}: {unit:?} at ({x},{y}) gave {s:?} in {inside:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn clicks_count_to_three_on_one_cell_within_the_interval() {
        let mut c = Clicks::default();
        assert_eq!(c.click((3, 1), 10.0), 1);
        assert_eq!(c.click((3, 1), 10.3), 2);
        assert_eq!(c.click((3, 1), 10.6), 3);
        assert_eq!(c.click((3, 1), 10.7), 1, "a fourth click starts again");
        assert_eq!(c.click((3, 1), 11.5), 1, "too slow");
        assert_eq!(c.click((4, 1), 11.6), 1, "another cell");
        assert_eq!(c.click((4, 1), 11.7), 2);
        c.reset();
        assert_eq!(c.click((4, 1), 11.8), 1);
    }
}
