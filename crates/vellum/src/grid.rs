//! The cell grid: the only path to the terminal.
//!
//! Components draw into a `Grid`; `diff` compares it with the previous frame and emits only the
//! changed cells, with minimal SGR transitions, cursor moves and OSC 8 open/close, wrapped in
//! synchronized output (DEC mode 2026) so Zellij and Ghostty present the frame atomically.
//! Every width, colour-bleed or link-bleed bug gets fixed here, once.

use crate::color::Rgb;
use crate::layout::Rect;
use crate::style::{sgr_transition, Style, Underline};
use crate::text::{clean, graphemes};
use std::fmt::Write;

/// A cell's symbol. Most cells hold one `char`, so they never allocate.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Sym {
    Char(char),
    Str(Box<str>),
}

impl Sym {
    pub fn as_str<'a>(&'a self, buf: &'a mut [u8; 4]) -> &'a str {
        match self {
            Sym::Char(c) => c.encode_utf8(buf),
            Sym::Str(s) => s,
        }
    }
    fn from(g: &str) -> Sym {
        let mut it = g.chars();
        match (it.next(), it.next()) {
            (Some(c), None) => Sym::Char(c),
            _ => Sym::Str(g.into()),
        }
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Cell {
    pub sym: Sym,
    /// 1 or 2 for a lead cell; 0 marks the right half of a wide grapheme.
    pub width: u8,
    pub style: Style,
}

impl Default for Cell {
    fn default() -> Self {
        Cell { sym: Sym::Char(' '), width: 1, style: Style::default() }
    }
}

#[derive(Clone, Debug)]
pub struct Grid {
    pub w: u16,
    pub h: u16,
    pub cells: Vec<Cell>,
    /// OSC 8 targets; `Style::link` indexes this (1-based).
    pub links: Vec<String>,
}

impl Grid {
    pub fn new(w: u16, h: u16) -> Grid {
        Grid { w, h, cells: vec![Cell::default(); w as usize * h as usize], links: Vec::new() }
    }

    pub fn area(&self) -> Rect {
        Rect::new(0, 0, self.w, self.h)
    }

    fn idx(&self, x: u16, y: u16) -> usize {
        y as usize * self.w as usize + x as usize
    }

    pub fn get(&self, x: u16, y: u16) -> Option<&Cell> {
        (x < self.w && y < self.h).then(|| &self.cells[self.idx(x, y)])
    }

    pub fn get_mut(&mut self, x: u16, y: u16) -> Option<&mut Cell> {
        if x < self.w && y < self.h {
            let i = self.idx(x, y);
            Some(&mut self.cells[i])
        } else {
            None
        }
    }

    pub fn link(&mut self, url: &str) -> u16 {
        // the URL goes inside an OSC 8 sequence verbatim: a control byte (ESC, BEL) in it would
        // end that sequence early and let the rest act as terminal commands, so drop them
        let clean: String = url.chars().filter(|c| !c.is_control()).collect();
        let url = clean.as_str();
        if let Some(i) = self.links.iter().position(|l| l == url) {
            return i as u16 + 1;
        }
        self.links.push(url.to_string());
        self.links.len() as u16
    }

    /// Clear one cell, repairing any wide grapheme it was half of.
    fn clear_at(&mut self, x: u16, y: u16) {
        let i = self.idx(x, y);
        let style = self.cells[i].style;
        if self.cells[i].width == 0 && x > 0 {
            let j = self.idx(x - 1, y);
            self.cells[j].sym = Sym::Char(' ');
            self.cells[j].width = 1;
        }
        if self.cells[i].width == 2 && x + 1 < self.w {
            let j = self.idx(x + 1, y);
            self.cells[j] = Cell { sym: Sym::Char(' '), width: 1, style: self.cells[j].style };
        }
        self.cells[i] = Cell { sym: Sym::Char(' '), width: 1, style };
    }

    /// Put text at (x, y) clipped to `clip`; returns the x after the last drawn cell.
    /// A wide grapheme that would straddle the clip edge becomes a space, as terminals do.
    pub fn put_clipped(&mut self, x: u16, y: u16, s: &str, style: Style, clip: Rect) -> u16 {
        let s = clean(s);
        let mut cx = x as i32;
        if y < clip.y || y >= clip.bottom() || y >= self.h {
            return (x as usize + crate::text::width(&s)).min(u16::MAX as usize) as u16;
        }
        for (g, gw) in graphemes(&s) {
            let right = clip.right().min(self.w) as i32;
            if cx >= right {
                cx += gw as i32;
                continue;
            }
            if cx < clip.x as i32 {
                cx += gw as i32;
                continue;
            }
            let ux = cx as u16;
            if gw == 2 && cx + 1 >= right {
                self.clear_at(ux, y);
                let i = self.idx(ux, y);
                self.cells[i].style = style;
                cx += 2;
                continue;
            }
            self.clear_at(ux, y);
            if gw == 2 {
                self.clear_at(ux + 1, y);
            }
            let i = self.idx(ux, y);
            self.cells[i] = Cell { sym: Sym::from(g), width: gw as u8, style };
            if gw == 2 {
                self.cells[i + 1] = Cell { sym: Sym::Char(' '), width: 0, style };
            }
            cx += gw as i32;
        }
        cx.clamp(0, u16::MAX as i32) as u16
    }

    pub fn put(&mut self, x: u16, y: u16, s: &str, style: Style) -> u16 {
        let a = self.area();
        self.put_clipped(x, y, s, style, a)
    }

    pub fn fill(&mut self, r: Rect, style: Style) {
        let r = r.intersect(self.area());
        for y in r.y..r.bottom() {
            for x in r.x..r.right() {
                self.clear_at(x, y);
                let i = self.idx(x, y);
                self.cells[i].style = style;
            }
        }
    }

    /// Change the background under a rectangle, keeping the text.
    pub fn tint(&mut self, r: Rect, bg: Rgb) {
        let r = r.intersect(self.area());
        for y in r.y..r.bottom() {
            for x in r.x..r.right() {
                let i = self.idx(x, y);
                self.cells[i].style.bg = Some(bg);
            }
        }
    }

    /// Copy `src`'s rows [sy, sy+h) into self at (dx, dy), clipped to `clip`. A wide glyph of
    /// self that a copied cell covers half of loses its other half to a blank, as on a terminal.
    pub fn blit(&mut self, src: &Grid, sy: u16, h: u16, dx: u16, dy: i32, clip: Rect) {
        let clip = clip.intersect(self.area());
        // no source row past src.h is copied, so the loop never needs more than that many
        for row in 0..h.min(src.h.saturating_sub(sy)) {
            let ty = dy.saturating_add(row as i32);
            if ty < clip.y as i32 || ty >= clip.bottom() as i32 {
                continue;
            }
            let syy = sy + row;
            for x in 0..src.w {
                let Some(tx) = dx.checked_add(x).filter(|tx| *tx >= clip.x && *tx < clip.right()) else { continue };
                let mut c = src.cells[src.idx(x, syy)].clone();
                if c.style.link != 0 {
                    let url = src.links[c.style.link as usize - 1].clone();
                    c.style.link = self.link(&url);
                }
                // a wide lead whose right half falls outside the clip becomes a space
                if c.width == 2 && tx + 1 >= clip.right() {
                    c = Cell { sym: Sym::Char(' '), width: 1, style: c.style };
                }
                if c.width == 0 && tx == clip.x {
                    c = Cell { sym: Sym::Char(' '), width: 1, style: c.style };
                }
                self.clear_at(tx, ty as u16);
                let i = self.idx(tx, ty as u16);
                self.cells[i] = c;
            }
        }
    }

    /// Plain text of the grid, one line per row, trailing spaces trimmed (snapshot tests).
    pub fn to_text(&self) -> String {
        let mut out = String::new();
        let mut buf = [0u8; 4];
        for y in 0..self.h {
            let mut line = String::new();
            for x in 0..self.w {
                let c = &self.cells[self.idx(x, y)];
                if c.width == 0 {
                    continue;
                }
                line.push_str(c.sym.as_str(&mut buf));
            }
            out.push_str(line.trim_end());
            out.push('\n');
        }
        out
    }

    /// Text and style of the grid, for snapshot tests where a wrong ground or colour must show.
    ///
    /// Three blocks with a blank line between them:
    ///
    /// 1. the rows, as [`Grid::to_text`] prints them;
    /// 2. the style map, one key for each cell: `.` is the default style, `<` the right half of
    ///    the wide glyph on its left, and `a`-`z`, `A`-`Z`, `0`-`9` name the styles in the order
    ///    the rows first use them;
    /// 3. the legend, one line for each key: `<fg> on <ground>`, then the attributes that are
    ///    set, in [`Style`]'s field order. A colour prints as its name in `names` (the first
    ///    match), else as `#rrggbb`; `-` is the terminal's own colour.
    ///
    /// ```
    /// use vellum::{color::EVERFOREST as P, grid::assert_lines, Grid, Rect, Style};
    ///
    /// let mut g = Grid::new(8, 2);
    /// g.fill(Rect::new(0, 0, 8, 1), Style::default().on(P.bg1));
    /// g.put(1, 0, "日本", Style::fg(P.red).on(P.bg1).bold());
    /// g.put(1, 1, "ok", Style::fg(P.green));
    /// let names = [("ground", P.bg1), ("red", P.red)];
    /// assert_lines(&g.to_styled_text(&names), &[
    ///     " 日本",
    ///     " ok",
    ///     "",
    ///     "ab<b<aaa",
    ///     ".cc.....",
    ///     "",
    ///     "a = - on ground",
    ///     "b = red on ground bold",
    ///     "c = #a7c080 on -",
    /// ]);
    /// ```
    ///
    /// Panics past 62 styles: a grid with that many is not a spec anyone reads; snapshot a part.
    pub fn to_styled_text(&self, names: &[(&str, Rgb)]) -> String {
        let (map, styles) = self.style_map();
        let mut out = self.to_text();
        out.push('\n');
        out.push_str(&map);
        if !styles.is_empty() {
            out.push('\n');
        }
        for (key, style) in STYLE_KEYS.chars().zip(&styles) {
            let _ = writeln!(out, "{key} = {}", style_legend(style, names, &self.links));
        }
        out
    }

    /// One key for each cell, a line for each row, and the styles the letter keys stand for.
    fn style_map(&self) -> (String, Vec<Style>) {
        let mut map = String::new();
        let mut styles: Vec<Style> = Vec::new();
        for y in 0..self.h {
            for x in 0..self.w {
                let c = &self.cells[self.idx(x, y)];
                if c.width == 0 {
                    map.push('<');
                } else if c.style == Style::default() {
                    map.push('.');
                } else {
                    let known = styles.iter().position(|s| *s == c.style);
                    let i = known.unwrap_or_else(|| {
                        styles.push(c.style);
                        styles.len() - 1
                    });
                    assert!(i < STYLE_KEYS.len(), "to_styled_text: more than {} styles, snapshot a smaller part of the grid", STYLE_KEYS.len());
                    map.push(STYLE_KEYS.as_bytes()[i] as char);
                }
            }
            map.push('\n');
        }
        (map, styles)
    }

    /// The whole grid as ANSI lines, for `margin render --ansi` (no cursor addressing).
    pub fn to_ansi(&self) -> String {
        let mut out = String::new();
        let mut buf = [0u8; 4];
        for y in 0..self.h {
            let mut cur = Style::default();
            let mut link = 0u16;
            for x in 0..self.w {
                let c = &self.cells[self.idx(x, y)];
                if c.width == 0 {
                    continue;
                }
                emit_style(&mut out, &mut cur, &c.style);
                emit_link(&mut out, &mut link, c.style.link, &self.links);
                out.push_str(c.sym.as_str(&mut buf));
            }
            emit_link(&mut out, &mut link, 0, &self.links);
            out.push_str("\x1b[0m\n");
        }
        out
    }
}

const STYLE_KEYS: &str = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";

/// A style as [`Grid::to_styled_text`]'s legend spells it: `<fg> on <ground>`, then what is set.
fn style_legend(s: &Style, names: &[(&str, Rgb)], links: &[String]) -> String {
    let color = |c: Option<Rgb>| match (c, names.iter().find(|(_, named)| Some(*named) == c)) {
        (None, _) => "-".to_string(),
        (Some(_), Some((name, _))) => name.to_string(),
        (Some(c), None) => c.to_hex(),
    };
    let mut out = format!("{} on {}", color(s.fg), color(s.bg));
    for (set, name) in [(s.bold, "bold"), (s.italic, "italic"), (s.dim, "dim"), (s.strike, "strike"), (s.reverse, "reverse")] {
        if set {
            let _ = write!(out, " {name}");
        }
    }
    if s.ul != Underline::None {
        let _ = write!(out, " ul={}", format!("{:?}", s.ul).to_lowercase());
    }
    if s.ul_color.is_some() {
        let _ = write!(out, " ul_color={}", color(s.ul_color));
    }
    if s.link != 0 {
        let _ = write!(out, " link={}", links[s.link as usize - 1]);
    }
    out
}

/// Assert that `got` is exactly the lines of `want`. On a mismatch both print in full, line
/// under line with the differing ones marked, where `assert_eq!` would print a snapshot as two
/// long escaped strings. Each line prints as the string literal a spec holds.
#[track_caller]
pub fn assert_lines(got: &str, want: &[&str]) {
    let got: Vec<&str> = got.lines().collect();
    if got == want {
        return;
    }
    let mut report = String::new();
    for i in 0..got.len().max(want.len()) {
        match (want.get(i), got.get(i)) {
            (Some(w), Some(g)) if w == g => {
                let _ = writeln!(report, "  {w:?}");
            }
            (w, g) => {
                if let Some(w) = w {
                    let _ = writeln!(report, "- {w:?}");
                }
                if let Some(g) = g {
                    let _ = writeln!(report, "+ {g:?}");
                }
            }
        }
    }
    panic!("lines differ (- want, + got):\n{report}");
}

fn emit_style(out: &mut String, cur: &mut Style, next: &Style) {
    let mut p = String::new();
    if sgr_transition(cur, next, &mut p) {
        out.push_str("\x1b[");
        out.push_str(&p);
        out.push('m');
    }
    *cur = *next;
}

fn emit_link(out: &mut String, cur: &mut u16, next: u16, links: &[String]) {
    if *cur == next {
        return;
    }
    if next == 0 {
        out.push_str("\x1b]8;;\x1b\\");
    } else {
        let _ = write!(out, "\x1b]8;;{}\x1b\\", links[next as usize - 1]);
    }
    *cur = next;
}

/// Whether [`diff`] erases the screen to get from `prev` to `next`: on the first frame and after
/// a resize. Erasing takes the terminal's image placements with it, so whoever keeps pictures
/// on screen ([`crate::image::Layer`]) asks this to know they must be sent again.
pub fn repaints(prev: Option<&Grid>, next: &Grid) -> bool {
    prev.is_none_or(|p| p.w != next.w || p.h != next.h)
}

/// Emit the escape sequences that turn `prev` (what the terminal shows) into `next`.
/// With `prev = None` (first frame, resize) the whole screen is redrawn.
pub fn diff(prev: Option<&Grid>, next: &Grid, out: &mut String) -> usize {
    let full = repaints(prev, next);
    let mut cur = Style::default();
    let mut link = 0u16;
    let mut written = 0usize;
    // cursor position as the terminal sees it; None = unknown
    let mut at: Option<(u16, u16)> = None;
    out.push_str("\x1b[0m");
    if full {
        out.push_str("\x1b[H\x1b[2J");
        at = Some((0, 0));
    }
    let mut buf = [0u8; 4];
    for y in 0..next.h {
        for x in 0..next.w {
            let i = next.idx(x, y);
            let c = &next.cells[i];
            if c.width == 0 {
                continue;
            }
            let changed = full || {
                let p = prev.unwrap();
                p.cells[i] != *c
                    // a wide cell's right half changed underneath (e.g. old wide glyph replaced)
                    || (c.width == 2 && x + 1 < next.w && p.cells[i + 1] != next.cells[i + 1])
                    || link_target(p, i) != link_target(next, i)
            };
            if !changed {
                continue;
            }
            if at != Some((x, y)) {
                let _ = write!(out, "\x1b[{};{}H", y + 1, x + 1);
            }
            emit_style(out, &mut cur, &c.style);
            emit_link(out, &mut link, c.style.link, &next.links);
            out.push_str(c.sym.as_str(&mut buf));
            written += 1;
            let nx = x + c.width as u16;
            // after writing the last column the cursor's position is terminal-specific (pending wrap)
            at = if nx >= next.w { None } else { Some((nx, y)) };
        }
    }
    emit_link(out, &mut link, 0, &next.links);
    out.push_str("\x1b[0m");
    written
}

fn link_target(g: &Grid, i: usize) -> Option<&str> {
    let l = g.cells[i].style.link;
    (l != 0).then(|| g.links[l as usize - 1].as_str())
}

/// Wrap a frame in synchronized output so the terminal shows it all at once.
pub fn synchronized(body: &str) -> String {
    format!("\x1b[?2026h{body}\x1b[?2026l")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn link_drops_control_bytes() {
        let mut g = Grid::new(4, 1);
        let id = g.link("https://x\x1b]0;PWNED\x07/");
        g.put(0, 0, "ab", Style { link: id, ..Style::default() });
        let mut out = String::new();
        diff(None, &g, &mut out);
        assert!(!out.contains("\x1b]0;") && !out.contains('\x07'), "{out:?}");
    }
    #[test]
    fn put_wide_and_overwrite() {
        let mut g = Grid::new(6, 1);
        g.put(0, 0, "a日b", Style::default());
        assert_eq!(g.to_text(), "a日b\n");
        assert_eq!(g.cells[2].width, 0);
        // overwriting the right half of a wide glyph clears the left half too
        g.put(2, 0, "x", Style::default());
        assert_eq!(g.to_text(), "a xb\n");
        // a wide glyph at the clip edge becomes a space
        let mut g = Grid::new(3, 1);
        g.put(2, 0, "日", Style::default());
        assert_eq!(g.to_text(), "\n");
    }
    #[test]
    fn nfc_on_put() {
        let mut g = Grid::new(4, 1);
        g.put(0, 0, "e\u{301}x", Style::default());
        assert_eq!(g.to_text(), "éx\n");
    }
    /// A soft hyphen is stripped where text becomes cells (`text::clean`): it takes no cell,
    /// no cell holds it, and so `diff` never sends one.
    #[test]
    fn put_strips_a_soft_hyphen() {
        let mut g = Grid::new(6, 1);
        let end = g.put(0, 0, "co\u{AD}op\u{AD}", Style::default());
        assert_eq!((g.to_text().as_str(), end), ("coop\n", 4));
        let mut bytes = String::new();
        diff(None, &g, &mut bytes);
        assert!(!bytes.contains('\u{AD}'), "{bytes:?}");
    }
    /// A flag and a base with a spacing vowel take the two cells the terminal gives them, so
    /// what follows lands where the terminal's cursor is.
    #[test]
    fn put_gives_a_flag_and_a_spacing_vowel_two_cells() {
        let mut g = Grid::new(10, 1);
        let ink = Style::fg(Rgb(1, 1, 1));
        let end = g.put(0, 0, "\u{1F1EF}\u{1F1F5}|\u{E01}\u{E33}|\u{915}\u{93F}|", ink);
        assert_eq!(end, 9);
        assert_lines(
            &g.to_styled_text(&[("ink", Rgb(1, 1, 1))]),
            &["\u{1F1EF}\u{1F1F5}|\u{E01}\u{E33}|\u{915}\u{93F}|", "", "a<aa<aa<a.", "", "a = ink on -"],
        );
    }
    /// sulin's decision (2026-12-15): a tab draws as exactly one blank cell in the style of the
    /// text it is in. No tab stops, so a string's width never depends on where it starts, and
    /// `text::width` agrees. The cell holds a space: a raw tab sent to the terminal would move
    /// its cursor to a tab stop (8 cells in Ghostty, ran `sheet --widths 9`).
    #[test]
    fn put_draws_a_tab_as_one_blank_cell_in_its_style() {
        let (ink, ground) = (Rgb(1, 1, 1), Rgb(5, 5, 5));
        let mut g = Grid::new(6, 1);
        let end = g.put(1, 0, "a\tb\t", Style::fg(ink).on(ground));
        assert_eq!(end, 5);
        assert_lines(&g.to_styled_text(&[("ink", ink), ("ground", ground)]), &[" a b", "", ".aaaa.", "", "a = ink on ground"]);
        assert_eq!(crate::text::width("a\tb\t"), 4);
        let mut bytes = String::new();
        diff(None, &g, &mut bytes);
        assert!(!bytes.contains('\t'), "{bytes:?}");
        // a tab is one cell wherever it starts, and it stops at the clip like any other cell
        let mut g = Grid::new(6, 1);
        assert_eq!(g.put_clipped(3, 0, "\t\t\tx", Style::default().on(ground), Rect::new(0, 0, 5, 1)), 7);
        assert_lines(&g.to_styled_text(&[("ground", ground)]), &["", "", "...aa.", "", "a = - on ground"]);
    }
    #[test]
    fn styled_text_keys_each_cell_and_spells_each_style_once() {
        let (ground, ink, wave) = (Rgb(0x2d, 0x35, 0x3b), Rgb(0xd3, 0xc6, 0xaa), Rgb(0xe6, 0x7e, 0x80));
        let mut g = Grid::new(7, 3);
        g.fill(Rect::new(0, 0, 7, 1), Style::default().on(ground));
        g.put(1, 0, "a日b", Style::fg(ink).on(ground).bold().italic());
        let link = g.link("https://x.test");
        g.put(0, 1, "go", Style { link, ..Style::fg(ink) }.underline(Underline::Curly, Some(wave)));
        g.put(3, 1, "x", Style::default().dim().strike());
        g.put(5, 1, "y", Style { reverse: true, ..Style::fg(wave).on(ink) });
        g.put(0, 2, "plain", Style::default());
        assert_lines(
            &g.to_styled_text(&[("ground", ground), ("ink", ink)]),
            &[
                " a日b",
                "go x y",
                "plain",
                "",
                "abb<baa",
                "cc.d.e.",
                ".......",
                "",
                "a = - on ground",
                "b = ink on ground bold italic",
                "c = ink on - ul=curly ul_color=#e67e80 link=https://x.test",
                "d = - on - dim strike",
                "e = #e67e80 on ink reverse",
            ],
        );
    }
    #[test]
    fn styled_text_of_an_unstyled_grid_has_no_legend() {
        let mut g = Grid::new(3, 2);
        g.put(0, 1, "日", Style::default());
        assert_lines(&g.to_styled_text(&[]), &["", "日", "", "...", ".<."]);
        assert_eq!(Grid::new(0, 0).to_styled_text(&[]), "\n");
    }
    #[test]
    fn styled_text_shows_a_ground_that_differs_under_one_cell() {
        let ground = Rgb(1, 1, 1);
        let mut g = Grid::new(4, 1);
        g.put(0, 0, "tidy", Style::default().on(ground));
        let tidy = g.to_styled_text(&[("ground", ground)]);
        g.tint(Rect::new(2, 0, 1, 1), Rgb(1, 1, 2));
        assert_eq!(g.to_text(), "tidy\n", "the text alone cannot tell");
        assert_lines(&tidy, &["tidy", "", "aaaa", "", "a = - on ground"]);
        assert_lines(&g.to_styled_text(&[("ground", ground)]), &["tidy", "", "aaba", "", "a = - on ground", "b = - on #010102"]);
    }
    #[test]
    #[should_panic(expected = "more than 62 styles")]
    fn styled_text_refuses_more_styles_than_it_has_keys() {
        let mut g = Grid::new(63, 1);
        for x in 0..63 {
            g.put(x, 0, "x", Style::fg(Rgb(x as u8, 0, 0)));
        }
        g.to_styled_text(&[]);
    }
    #[test]
    #[should_panic(expected = "lines differ (- want, + got):\n  \"tidy\"\n- \"aaaa\"\n+ \"aaba\"\n+ \"extra\"\n")]
    fn assert_lines_marks_the_lines_that_differ() {
        assert_lines("tidy\naaba\nextra\n", &["tidy", "aaaa"]);
    }
    #[test]
    fn diff_emits_only_changes() {
        let mut a = Grid::new(10, 2);
        a.put(0, 0, "hello", Style::default());
        let mut b = a.clone();
        let mut out = String::new();
        assert_eq!(diff(Some(&a), &b, &mut out), 0);
        b.put(1, 1, "yo", Style::fg(Rgb(1, 2, 3)));
        out.clear();
        assert_eq!(diff(Some(&a), &b, &mut out), 2);
        assert!(out.contains("\x1b[2;2H"));
        assert!(out.contains("38;2;1;2;3"));
        // consecutive cells don't repeat the cursor move
        assert_eq!(out.matches('H').count(), 1);
    }
    #[test]
    fn diff_full_on_resize_and_links_close() {
        let mut g = Grid::new(4, 1);
        let l = g.link("https://x.test");
        g.put(0, 0, "ab", Style { link: l, ..Default::default() });
        let mut out = String::new();
        diff(None, &g, &mut out);
        assert!(out.contains("\x1b[2J"));
        assert!(out.contains("\x1b]8;;https://x.test\x1b\\ab\x1b]8;;\x1b\\"));
    }
    #[test]
    fn blit_clips() {
        let mut src = Grid::new(4, 3);
        src.put(0, 0, "aaaa", Style::default());
        src.put(0, 1, "bbbb", Style::default());
        src.put(0, 2, "cccc", Style::default());
        let mut dst = Grid::new(4, 3);
        dst.blit(&src, 1, 2, 0, 0, dst.area());
        assert_eq!(dst.to_text(), "bbbb\ncccc\n\n");
        let mut dst = Grid::new(4, 3);
        dst.blit(&src, 0, 3, 0, -2, dst.area());
        assert_eq!(dst.to_text(), "cccc\n\n\n");
    }
    #[test]
    fn blit_over_half_of_a_wide_glyph_blanks_its_other_half() {
        let mut stamp = Grid::new(1, 1);
        stamp.put(0, 0, "x", Style::default());
        let page = || {
            let mut g = Grid::new(4, 1);
            g.put(0, 0, "a日b", Style::default());
            g
        };
        // over the right half: the lead goes too, as on a terminal
        let mut over_right = page();
        over_right.blit(&stamp, 0, 1, 2, 0, over_right.area());
        assert_lines(&over_right.to_styled_text(&[]), &["a xb", "", "...."]);
        // over the lead: the right half becomes a blank cell of its own
        let mut over_lead = page();
        over_lead.blit(&stamp, 0, 1, 1, 0, over_lead.area());
        assert_lines(&over_lead.to_styled_text(&[]), &["ax b", "", "...."]);
    }
    #[test]
    fn blit_takes_a_place_or_a_source_row_past_the_edge() {
        let mut src = Grid::new(3, 2);
        src.put(0, 0, "abc", Style::default());
        let mut dst = Grid::new(4, 2);
        dst.blit(&src, u16::MAX, u16::MAX, 0, 0, dst.area());
        dst.blit(&src, 0, u16::MAX, u16::MAX, i32::MAX, dst.area());
        dst.blit(&src, 0, 2, u16::MAX, i32::MIN, Rect::new(u16::MAX, u16::MAX, u16::MAX, u16::MAX));
        dst.blit(&src, 0, 2, u16::MAX, 0, dst.area());
        assert_eq!(dst.to_text(), "\n\n");
    }
}

/// The oracle for [`diff`]: a model terminal applies the bytes `diff` emits to the screen `diff`
/// was told the terminal shows, and must end up showing the next grid, styles and links included.
/// The model terminal (`Vt`) also serves the tests of `term` and `run`, which feed it everything
/// a terminal is sent from entering to leaving.
#[cfg(test)]
pub(crate) mod oracle {
    use super::*;
    use crate::text::grapheme_width;
    use std::collections::BTreeSet;
    use unicode_segmentation::UnicodeSegmentation;

    /// What a terminal holds in one cell. `width` 0 is the right half of a wide glyph, which
    /// carries its lead's style and link. `link` is the OSC 8 target, empty for none.
    #[derive(Clone, PartialEq)]
    struct Shown {
        text: String,
        width: u8,
        style: Style,
        link: String,
    }

    /// A cell as a styled snapshot's legend would spell it, for the mismatch report.
    impl std::fmt::Display for Shown {
        fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            write!(f, "{:?} ({} wide) {}", self.text, self.width, style_legend(&self.style, &[], &[]))?;
            if self.link.is_empty() {
                Ok(())
            } else {
                write!(f, " link={}", self.link)
            }
        }
    }

    /// A terminal that knows the sequences vellum emits and nothing else. From `diff`: CUP, ED 2,
    /// SGR, OSC 8 and text. From `term` and `run`: the alternate screen, the cursor's visibility,
    /// the modes `term::Modes` names, the kitty keyboard levels, synchronized updates and kitty
    /// graphics. It panics on any other sequence and on text whose place depends on the terminal
    /// (after the last column, past the right edge), so a new sequence fails here first.
    pub(crate) struct Vt {
        w: u16,
        h: u16,
        cells: Vec<Shown>,
        /// `None` after a glyph in the last column: terminals disagree on where the cursor is.
        at: Option<(u16, u16)>,
        pen: Style,
        link: String,
        alt_screen: bool,
        cursor_hidden: bool,
        /// The DEC private modes that are set, of those in `REPORTING`.
        reporting: BTreeSet<u16>,
        /// Entries on the kitty keyboard stack.
        key_level: u8,
        /// Inside a synchronized update: a real terminal shows nothing of it until it ends.
        updating: bool,
        /// The kitty graphics commands received, in order.
        pub(crate) graphics: Vec<String>,
        /// The texts OSC 52 put on the clipboard, in order.
        pub(crate) clipboard: Vec<String>,
    }

    /// The modes an app turns on to be told things: focus, bracketed paste, the mouse.
    const REPORTING: [u16; 6] = [1000, 1002, 1003, 1004, 1006, 2004];

    impl Vt {
        /// A terminal with `cells` on screen, its cursor anywhere and its pen as the last writer
        /// left it: `diff` may assume neither.
        fn with(w: u16, h: u16, cells: Vec<Shown>) -> Vt {
            Vt {
                w,
                h,
                cells,
                at: None,
                pen: stale(),
                link: String::new(),
                alt_screen: false,
                cursor_hidden: false,
                reporting: BTreeSet::new(),
                key_level: 0,
                updating: false,
                graphics: Vec::new(),
                clipboard: Vec::new(),
            }
        }

        fn showing(g: &Grid) -> Vt {
            Vt::with(g.w, g.h, shown(g))
        }

        /// A screen `diff` knows nothing about: the first frame, or the terminal after a resize.
        pub(crate) fn junk(w: u16, h: u16) -> Vt {
            Vt::with(w, h, leftovers(w, h))
        }

        /// The window changed size: what the screen holds now is the terminal's choice, and the
        /// modes are as they were.
        pub(crate) fn resize(&mut self, w: u16, h: u16) {
            (self.w, self.h, self.cells, self.at) = (w, h, leftovers(w, h), None);
        }

        pub(crate) fn feed(&mut self, bytes: &str) {
            let mut rest = bytes;
            while !rest.is_empty() {
                rest = if let Some(csi) = rest.strip_prefix("\x1b[") {
                    self.csi(csi)
                } else if let Some(osc) = rest.strip_prefix("\x1b]") {
                    self.osc(osc)
                } else if let Some(apc) = rest.strip_prefix("\x1b_") {
                    self.apc(apc)
                } else {
                    self.text(rest)
                };
            }
        }

        /// One control sequence, `s` starting after `ESC [`; returns what follows it.
        fn csi<'a>(&mut self, s: &'a str) -> &'a str {
            let end = s.find(|c| ('\x40'..='\x7e').contains(&c)).expect("an unfinished control sequence");
            let (params, rest) = (&s[..end], &s[end + 1..]);
            match (&s[end..=end], params) {
                ("H", "") => self.at = Some((0, 0)),
                ("H", _) => self.move_to(params),
                ("J", "2") => self.erase_all(),
                ("m", _) => self.sgr(params),
                ("h", _) if params.starts_with('?') => self.set_mode(&params[1..], true),
                ("l", _) if params.starts_with('?') => self.set_mode(&params[1..], false),
                ("u", ">1") => self.key_level += 1,
                // popping an empty stack does nothing, on kitty and Ghostty alike
                ("u", "<") => self.key_level = self.key_level.saturating_sub(1),
                (other, _) => panic!("the model terminal does not know ESC [ {params} {other}"),
            }
            rest
        }

        /// One DEC private mode, set or reset.
        fn set_mode(&mut self, mode: &str, on: bool) {
            match mode.parse::<u16>() {
                Ok(25) => self.cursor_hidden = !on,
                Ok(1049) => self.alt_screen = on,
                Ok(2026) => self.updating = on,
                Ok(n) if REPORTING.contains(&n) => {
                    if on {
                        self.reporting.insert(n);
                    } else {
                        self.reporting.remove(&n);
                    }
                }
                _ => panic!("the model terminal does not know mode ?{mode}"),
            }
        }

        /// One APC, `s` starting after `ESC _`: only a kitty graphics command.
        fn apc<'a>(&mut self, s: &'a str) -> &'a str {
            let Some((command, rest)) = s.strip_prefix('G').and_then(|s| s.split_once("\x1b\\")) else {
                panic!("the model terminal does not know ESC _ {:?}", s.split('\x1b').next().unwrap_or(s));
            };
            self.graphics.push(command.to_string());
            rest
        }

        /// Which screen, the cursor, the reporting modes and the keyboard level, as one line a
        /// test can compare: what entering changes and leaving must put back.
        pub(crate) fn modes(&self) -> String {
            let screen = if self.alt_screen { "alt" } else { "main" };
            let cursor = if self.cursor_hidden { "hidden" } else { "shown" };
            let reporting: Vec<String> = self.reporting.iter().map(u16::to_string).collect();
            let reporting = if reporting.is_empty() { "none".into() } else { reporting.join(" ") };
            let updating = if self.updating { ", inside an update" } else { "" };
            format!("{screen} screen, cursor {cursor}, modes {reporting}, key level {}{updating}", self.key_level)
        }

        fn move_to(&mut self, params: &str) {
            let (row, col) = params.split_once(';').expect("CUP takes row;column");
            let (y, x) = (row.parse::<u16>().unwrap() - 1, col.parse::<u16>().unwrap() - 1);
            assert!(x < self.w && y < self.h, "the cursor moved to ({x},{y}), off a {}x{} screen", self.w, self.h);
            self.at = Some((x, y));
        }

        /// ED 2: every cell blank, on the pen's background as terminals erase.
        fn erase_all(&mut self) {
            let blank = Shown { text: " ".into(), width: 1, style: Style { bg: self.pen.bg, ..Style::default() }, link: String::new() };
            self.cells.fill(blank);
        }

        fn sgr(&mut self, params: &str) {
            let mut codes = params.split(';');
            while let Some(code) = codes.next() {
                let pen = &mut self.pen;
                match code {
                    "0" => *pen = Style::default(),
                    "1" => pen.bold = true,
                    "2" => pen.dim = true,
                    "22" => (pen.bold, pen.dim) = (false, false),
                    "3" => pen.italic = true,
                    "23" => pen.italic = false,
                    "4" => pen.ul = Underline::Single,
                    "4:3" => pen.ul = Underline::Curly,
                    "4:4" => pen.ul = Underline::Dotted,
                    "4:5" => pen.ul = Underline::Dashed,
                    "24" => pen.ul = Underline::None,
                    "7" => pen.reverse = true,
                    "27" => pen.reverse = false,
                    "9" => pen.strike = true,
                    "29" => pen.strike = false,
                    "38" => pen.fg = Some(truecolor(&mut codes)),
                    "39" => pen.fg = None,
                    "48" => pen.bg = Some(truecolor(&mut codes)),
                    "49" => pen.bg = None,
                    "59" => pen.ul_color = None,
                    _ => match code.strip_prefix("58:2::") {
                        Some(channels) => pen.ul_color = Some(rgb(channels.split(':'))),
                        None => panic!("the model terminal does not know SGR {code} (in {params})"),
                    },
                }
            }
        }

        /// One OSC, `s` starting after `ESC ]`: a hyperlink's open or close, or a copy to the
        /// clipboard (OSC 52, selection `c`, base64 with nothing else in it).
        fn osc<'a>(&mut self, s: &'a str) -> &'a str {
            if let Some((payload, rest)) = s.strip_prefix("52;c;").and_then(|s| s.split_once("\x1b\\")) {
                let text = unbase64(payload).unwrap_or_else(|| panic!("an OSC 52 payload that is not base64: {payload:?}"));
                assert!(!text.is_empty(), "an empty OSC 52 payload clears the clipboard");
                self.clipboard.push(String::from_utf8(text).expect("copied text is UTF-8"));
                return rest;
            }
            let Some((url, rest)) = s.strip_prefix("8;;").and_then(|s| s.split_once("\x1b\\")) else {
                panic!("the model terminal does not know ESC ] {:?}", s.split('\x1b').next().unwrap_or(s));
            };
            self.link = url.to_string();
            rest
        }

        /// The text up to the next escape, a glyph at a time.
        fn text<'a>(&mut self, s: &'a str) -> &'a str {
            let (run, rest) = s.split_at(s.find('\x1b').unwrap_or(s.len()));
            for glyph in run.graphemes(true) {
                self.put(glyph, grapheme_width(glyph) as u16);
            }
            rest
        }

        fn put(&mut self, glyph: &str, width: u16) {
            assert!(width > 0, "{glyph:?} takes no cell: a terminal would act on it or drop it");
            let (x, y) = self.at.unwrap_or_else(|| panic!("{glyph:?} written where the cursor's place is the terminal's choice"));
            assert!(x + width <= self.w, "{glyph:?} at ({x},{y}) runs past the right edge");
            for covered in x..x + width {
                self.orphan_other_half(covered, y);
            }
            let i = y as usize * self.w as usize + x as usize;
            self.cells[i] = Shown { text: glyph.into(), width: width as u8, style: self.pen, link: self.link.clone() };
            if width == 2 {
                self.cells[i + 1] = Shown { text: String::new(), width: 0, ..self.cells[i].clone() };
            }
            self.at = (x + width < self.w).then_some((x + width, y));
        }

        /// Writing over one half of a wide glyph leaves its other half a blank in the same style,
        /// as xterm, kitty and Ghostty do.
        fn orphan_other_half(&mut self, x: u16, y: u16) {
            let i = y as usize * self.w as usize + x as usize;
            let other = match self.cells[i].width {
                0 => i - 1,
                2 => i + 1,
                _ => return,
            };
            self.cells[other].text = " ".into();
            self.cells[other].width = 1;
        }

        /// Panic unless the screen is `g`'s and the pen is back to plain with no link open.
        #[track_caller]
        pub(crate) fn assert_shows(&self, g: &Grid, bytes: &str) {
            assert_eq!((self.w, self.h), (g.w, g.h), "the terminal's size and the grid's");
            assert!(!self.updating, "a synchronized update was left open: {bytes:?}");
            let want = shown(g);
            if let Some(i) = (0..want.len()).find(|&i| self.cells[i] != want[i]) {
                let (x, y) = (i % g.w as usize, i / g.w as usize);
                panic!(
                    "at ({x},{y}) the terminal shows {}, the grid has {}\nbytes: {bytes:?}\ngrid:\n{}",
                    self.cells[i],
                    want[i],
                    g.to_styled_text(&[])
                );
            }
            assert_eq!((self.pen, self.link.as_str()), (Style::default(), ""), "the terminal is left styled or inside a link: {bytes:?}");
        }
    }

    /// Standard base64 with padding, as a terminal decodes OSC 52; `None` for anything else.
    fn unbase64(s: &str) -> Option<Vec<u8>> {
        const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        if !s.len().is_multiple_of(4) {
            return None;
        }
        let mut out = Vec::new();
        for quad in s.as_bytes().chunks(4) {
            let pad = quad.iter().rev().take_while(|b| **b == b'=').count();
            let mut n = 0u32;
            for &b in &quad[..4 - pad] {
                n = n << 6 | ABC.iter().position(|a| *a == b)? as u32;
            }
            n <<= 6 * pad as u32;
            out.extend_from_slice(&n.to_be_bytes()[1..4 - pad]);
        }
        Some(out)
    }

    /// A style no frame here draws with.
    fn stale() -> Style {
        Style::fg(Rgb(255, 0, 255)).on(Rgb(0, 255, 0)).bold().italic()
    }

    /// A screenful nobody drew: every cell must be written over before a frame shows.
    fn leftovers(w: u16, h: u16) -> Vec<Shown> {
        let leftover = Shown { text: "?".into(), width: 1, style: stale(), link: "stale:".into() };
        vec![leftover; w as usize * h as usize]
    }

    /// The colour after `38` or `48`: a `2` for 24-bit, then the channels.
    fn truecolor<'a>(codes: &mut impl Iterator<Item = &'a str>) -> Rgb {
        assert_eq!(codes.next(), Some("2"), "the model terminal knows 24-bit colour only");
        rgb(codes)
    }

    fn rgb<'a>(mut channels: impl Iterator<Item = &'a str>) -> Rgb {
        let mut channel = || channels.next().and_then(|n| n.parse().ok()).expect("a colour channel");
        Rgb(channel(), channel(), channel())
    }

    /// The screen a terminal showing `g` holds.
    fn shown(g: &Grid) -> Vec<Shown> {
        let mut buf = [0u8; 4];
        let mut cells: Vec<Shown> = Vec::with_capacity(g.cells.len());
        for (i, c) in g.cells.iter().enumerate() {
            let right_half = c.width == 0 && i % g.w as usize > 0 && g.cells[i - 1].width == 2;
            cells.push(if right_half {
                Shown { text: String::new(), width: 0, ..cells[i - 1].clone() }
            } else {
                let link = link_target(g, i).unwrap_or("").to_string();
                Shown { text: c.sym.as_str(&mut buf).into(), width: c.width, style: Style { link: 0, ..c.style }, link }
            });
        }
        cells
    }

    /// Feed `diff(prev, next)` to a terminal showing `prev` (junk when `diff` gets no `prev` or
    /// one of another size) and require that it then shows `next`.
    #[track_caller]
    pub(crate) fn assert_diff_reaches(prev: Option<&Grid>, next: &Grid) {
        let mut vt = match prev {
            Some(p) if (p.w, p.h) == (next.w, next.h) => Vt::showing(p),
            _ => Vt::junk(next.w, next.h),
        };
        let mut bytes = String::new();
        diff(prev, next, &mut bytes);
        let modes = vt.modes();
        vt.feed(&bytes);
        vt.assert_shows(next, &bytes);
        assert_eq!((vt.modes(), vt.graphics.len()), (modes, 0), "diff writes cells: it switches no mode and sends no image");
    }

    /// SplitMix64, so a failing case reproduces from the seed.
    struct Rng(u64);

    impl Rng {
        fn bits(&mut self) -> u64 {
            self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let z = (self.0 ^ (self.0 >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            let z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            z ^ (z >> 31)
        }
        fn below(&mut self, n: u16) -> u16 {
            (self.bits() % n as u64) as u16
        }
        fn one_in(&mut self, n: u16) -> bool {
            self.below(n) == 0
        }
        fn pick<T: Copy>(&mut self, from: &[T]) -> T {
            from[self.below(from.len() as u16) as usize]
        }
        /// A screen size from 1x1 to 12x4: small, so wide glyphs meet the edges and each other.
        fn size(&mut self) -> (u16, u16) {
            (1 + self.below(12), 1 + self.below(4))
        }
    }

    /// Any style `diff` can be asked to emit; the default style a third of the time.
    fn any_style(r: &mut Rng, g: &mut Grid) -> Style {
        const COLORS: [Option<Rgb>; 4] = [None, None, Some(Rgb(230, 126, 128)), Some(Rgb(45, 53, 59))];
        const LINES: [Underline; 6] = [Underline::None, Underline::None, Underline::Single, Underline::Curly, Underline::Dotted, Underline::Dashed];
        if r.one_in(3) {
            return Style::default();
        }
        Style {
            fg: r.pick(&COLORS),
            bg: r.pick(&COLORS),
            bold: r.one_in(3),
            italic: r.one_in(5),
            dim: r.one_in(5),
            strike: r.one_in(7),
            reverse: r.one_in(7),
            ul: r.pick(&LINES),
            ul_color: r.pick(&COLORS),
            link: if r.one_in(5) { g.link(r.pick(&["https://a.test", "https://b.test/x"])) } else { 0 },
        }
    }

    /// Draw `strokes` random puts, clipped puts, blits, fills, tints and mutes: narrow, wide and joined
    /// glyphs that overwrite each other's halves and straddle the edges.
    fn scribble(r: &mut Rng, g: &mut Grid, strokes: u16) {
        const WORDS: [&str; 17] = [
            "a",
            "bc",
            "日",
            "日本",
            "👍",
            "x日y",
            " ",
            "é",
            "wide漢字",
            "❤\u{fe0f}",
            "--",
            "👩\u{200d}💻",
            "\u{1F1EF}\u{1F1F5}",
            "x\u{E01}\u{E33}",
            "\u{915}\u{94D}\u{937}y",
            "co\u{AD}op",
            "a\tb",
        ];
        for _ in 0..strokes {
            let (x, y) = (r.below(g.w), r.below(g.h));
            let style = any_style(r, g);
            match r.below(9) {
                0 => g.fill(Rect::new(x, y, 1 + r.below(g.w), 1 + r.below(g.h)), style),
                8 => crate::mute::region(g, Rect::new(x, y, 1 + r.below(g.w), 1 + r.below(g.h)), Rgb(45, 53, 59), crate::mute::Mute::DONE),
                1 => g.tint(Rect::new(x, y, 1 + r.below(3), 1), Rgb(9, 9, 9)),
                2 => {
                    let clip = Rect::new(r.below(g.w), 0, 1 + r.below(g.w), g.h);
                    g.put_clipped(x, y, r.pick(&WORDS), style, clip);
                }
                3 => {
                    let mut stamp = Grid::new(1 + r.below(4), 1);
                    let ink = any_style(r, &mut stamp);
                    stamp.put(0, 0, r.pick(&WORDS), ink);
                    let clip = Rect::new(r.below(g.w), 0, 1 + r.below(g.w), g.h);
                    g.blit(&stamp, 0, 1, x, y as i32, clip);
                }
                _ => {
                    g.put(x, y, r.pick(&WORDS), style);
                }
            }
        }
    }

    /// A frame with up to 11 strokes on it, a quarter of the time over a ground on every cell.
    fn any_frame(r: &mut Rng, (w, h): (u16, u16)) -> Grid {
        let mut g = Grid::new(w, h);
        if r.one_in(4) {
            let ground = any_style(r, &mut g);
            g.fill(g.area(), ground);
        }
        let strokes = r.below(12);
        scribble(r, &mut g, strokes);
        g
    }

    /// The frame after `prev`: an empty one, one of another size (a resize), `prev` with a few
    /// more strokes (the usual frame), or an unrelated one.
    fn any_next_frame(r: &mut Rng, prev: &Grid) -> Grid {
        match r.below(6) {
            0 => Grid::new(prev.w, prev.h),
            1 => {
                let resized = r.size();
                any_frame(r, resized)
            }
            2 | 3 => {
                let mut edited = prev.clone();
                let strokes = 1 + r.below(3);
                scribble(r, &mut edited, strokes);
                edited
            }
            _ => any_frame(r, (prev.w, prev.h)),
        }
    }

    #[test]
    fn diff_moves_a_terminal_from_any_frame_to_any_other() {
        const SEED: u64 = 0x5eed;
        let mut r = Rng(SEED);
        for case in 0..4000 {
            let size = r.size();
            let prev = any_frame(&mut r, size);
            let next = any_next_frame(&mut r, &prev);
            let reached = std::panic::catch_unwind(|| {
                assert_diff_reaches(None, &prev);
                assert_diff_reaches(Some(&prev), &next);
                assert_eq!(diff(Some(&next), &next, &mut String::new()), 0, "a frame differs from itself");
            });
            assert!(reached.is_ok(), "case {case} of seed {SEED:#x}, coming from\n{}", prev.to_styled_text(&[]));
        }
    }

    /// The one change the random frames rarely make: the same cell and style under another
    /// link target, which shows only in the two grids' link tables.
    #[test]
    fn diff_rewrites_a_cell_whose_link_target_alone_changed() {
        let page = |url: &str| {
            let mut g = Grid::new(4, 1);
            let link = g.link(url);
            g.put(0, 0, "docs", Style { link, ..Style::default() });
            g
        };
        assert_diff_reaches(Some(&page("https://a.test")), &page("https://b.test"));
    }

    /// A blit that lands on one half of a wide glyph: the grid must hold what the terminal shows
    /// once the other half is orphaned, or the next frame's diff starts from a wrong screen.
    #[test]
    fn diff_reaches_a_frame_blitted_over_half_a_wide_glyph() {
        let mut stamp = Grid::new(1, 1);
        stamp.put(0, 0, "x", Style::default());
        for onto in [1, 2] {
            let mut before = Grid::new(4, 1);
            before.put(0, 0, "a日b", Style::default());
            let mut after = before.clone();
            after.blit(&stamp, 0, 1, onto, 0, after.area());
            assert_diff_reaches(None, &after);
            assert_diff_reaches(Some(&before), &after);
        }
    }

    #[test]
    #[should_panic(expected = "at (0,0) the terminal shows")]
    fn the_oracle_sees_a_cell_diff_did_not_write() {
        let (mut old, mut new) = (Grid::new(4, 1), Grid::new(4, 1));
        old.put(0, 0, "old", Style::default());
        new.put(0, 0, "new", Style::default());
        // told the terminal already shows `new`, diff writes no cell
        let mut bytes = String::new();
        diff(Some(&new), &new, &mut bytes);
        let mut vt = Vt::showing(&old);
        vt.feed(&bytes);
        vt.assert_shows(&new, &bytes);
    }

    #[test]
    #[should_panic(expected = "does not know ESC [ 2 K")]
    fn the_model_terminal_refuses_a_sequence_diff_never_emitted() {
        Vt::junk(4, 1).feed("\x1b[H\x1b[2K");
    }

    #[test]
    #[should_panic(expected = "the terminal's choice")]
    fn the_model_terminal_refuses_text_after_the_last_column() {
        Vt::junk(2, 2).feed("\x1b[1;1Habc");
    }
}
