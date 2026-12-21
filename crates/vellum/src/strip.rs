//! A strip: who did what, in which order, as a picture. Lanes run left to right and share one
//! set of columns, so a step in one lane stands exactly over what the other lanes were doing
//! then. It shows an *order*, not a clock: a column is as wide as the words in it need. For
//! real times use [`crate::timeline`].
//!
//! What it is for: a mechanism whose bug is an overlap ("stop" ran while the daemon was still
//! "starting"), which takes a paragraph to say and one look to see.
//!
//! In a pane too narrow for every word, the picture becomes a numbered list: one step a line in
//! order, steps of one moment sharing a number. Why a list and not cut words: a strip with "sta…"
//! in it says less than the list, and the order is the part that must survive.

use crate::color::Rgb;
use crate::layout::Rect;
use crate::pen::Pen;
use crate::style::Style;
use crate::text::{truncate, width, wrap};

/// How a step draws.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Look {
    /// Something the lane does: its words between two bars, a line running on when it takes
    /// more than one column.
    Act,
    /// A state the lane is in, filled softly: the quiet stretch.
    Soft,
    /// A state filled in full colour, dark words on it: the stretch the picture is about.
    Solid,
    /// Words with nothing around them: an outcome.
    Say,
}

/// One step: it starts at column `from` and ends before column `to` (at least one column).
#[derive(Clone, Copy, Debug)]
pub struct Step<'a> {
    pub from: u16,
    pub to: u16,
    pub text: &'a str,
    pub look: Look,
    pub ink: Rgb,
}

/// One actor and its steps.
#[derive(Clone, Debug)]
pub struct Lane<'a> {
    pub name: &'a str,
    pub steps: Vec<Step<'a>>,
}

/// The inks that are not a step's own.
#[derive(Clone, Copy, Debug)]
pub struct Inks {
    /// A lane's name, and a step's number in the list.
    pub name: Rgb,
    /// Words on a soft stretch.
    pub text: Rgb,
    /// Words on a solid stretch.
    pub dark: Rgb,
}

/// The most columns a strip has; a step past them is drawn in the last one.
pub const COLS_MAX: u16 = 64;
/// The widest a lane's name draws, in cells.
const NAME_MAX: usize = 12;
/// A strip stops growing at this many cells: stretched over a wide screen, its words drift
/// apart and the overlap stops reading at a glance.
const WIDE: u16 = 72;

impl Step<'_> {
    /// The columns it covers, inside the strip and never empty.
    fn span(&self) -> (usize, usize) {
        let from = self.from.min(COLS_MAX - 1);
        (from as usize, self.to.clamp(from + 1, COLS_MAX) as usize)
    }
    /// The cells its words need.
    fn need(&self) -> usize {
        let w = width(self.text);
        match self.look {
            Look::Act => w + 3,
            Look::Say => w + 1,
            Look::Soft | Look::Solid if w == 0 => 1,
            Look::Soft | Look::Solid => w + 2,
        }
    }
}

fn name_width(lanes: &[Lane]) -> usize {
    lanes.iter().map(|l| width(l.name).min(NAME_MAX)).max().unwrap_or(0)
}

/// Where each column starts, and the end of the last, when every step's words fit in `room`
/// cells; None when they do not.
fn columns(lanes: &[Lane], room: usize) -> Option<Vec<u16>> {
    let mut steps: Vec<&Step> = lanes.iter().flat_map(|l| &l.steps).collect();
    let n = steps.iter().map(|s| s.span().1).max()?;
    let mut w = vec![1usize; n];
    // the narrowest spans first: a wide one then only asks for what they left missing
    steps.sort_by_key(|s| (s.span().1 - s.span().0, s.span().0));
    for s in steps {
        let (a, b) = s.span();
        let lack = s.need().saturating_sub(w[a..b].iter().sum());
        spread(&mut w[a..b], lack);
    }
    let total: usize = w.iter().sum();
    if total > room {
        return None;
    }
    spread(&mut w, room.min(WIDE as usize).saturating_sub(total));
    let mut at = vec![0u16];
    for c in w {
        at.push(at[at.len() - 1] + c as u16);
    }
    Some(at)
}

/// Add `more` cells over the columns `w`, evenly, what is left over to the last ones.
fn spread(w: &mut [usize], more: usize) {
    let n = w.len();
    for (i, c) in w.iter_mut().enumerate() {
        *c += more / n + (i >= n - more % n) as usize;
    }
}

/// The steps in order of when they start, each with its number and its lane's name; steps of one
/// moment share a number, and a step with no words is left out: in a list it says nothing. What the narrow list draws, for a caller that writes it as text.
pub fn in_order<'a>(lanes: &'a [Lane<'a>]) -> Vec<(usize, &'a str, &'a Step<'a>)> {
    let mut all: Vec<(usize, &str, &Step)> =
        lanes.iter().flat_map(|l| l.steps.iter().filter(|s| !s.text.is_empty()).map(move |s| (0, l.name, s))).collect();
    all.sort_by_key(|(_, _, s)| s.span().0);
    let (mut n, mut last) = (0, usize::MAX);
    for (k, _, s) in &mut all {
        n += (s.span().0 != last) as usize;
        last = s.span().0;
        *k = n;
    }
    all
}

/// The list's columns: the number, the name, and the room left for the words after the mark.
fn list_columns(lanes: &[Lane], w: u16) -> (u16, u16, usize) {
    let digits = in_order(lanes).last().map_or(1, |(n, _, _)| n.to_string().len()) as u16;
    let name = digits + 1;
    let words = name + name_width(lanes) as u16 + 1;
    (name, words, (w.saturating_sub(words + 2) as usize).max(1))
}

/// The room a strip of `w` cells has beside its lanes' names.
fn room(lanes: &[Lane], w: u16) -> usize {
    (w as usize).saturating_sub(name_width(lanes) + 1)
}

/// The rows [`draw`] takes at `w` cells: one a lane, or the list's lines.
pub fn height(lanes: &[Lane], w: u16) -> u16 {
    if columns(lanes, room(lanes, w)).is_some() {
        return lanes.len().min(u16::MAX as usize) as u16;
    }
    let words = list_columns(lanes, w).2;
    in_order(lanes).iter().map(|(_, _, s)| wrap(s.text, words).len().max(1)).sum::<usize>().min(u16::MAX as usize) as u16
}

/// Draw the strip into `r`, whose every cell inside the pen's clip it paints.
pub fn draw(pen: &mut Pen, r: Rect, lanes: &[Lane], inks: &Inks) {
    let clip = r.intersect(pen.clip);
    let ground = pen.ground;
    let pen = &mut pen.g.pen(ground, clip);
    pen.fill(clip);
    let names = Style::fg(inks.name);
    let Some(at) = columns(lanes, room(lanes, r.w)) else {
        return draw_list(pen, r, lanes, inks);
    };
    let nw = name_width(lanes);
    let x0 = r.x.saturating_add(nw as u16 + 1);
    for (i, l) in lanes.iter().enumerate().take(r.h as usize) {
        let y = r.y.saturating_add(i as u16);
        pen.put(r.x, y, &truncate(l.name, nw), names);
        for s in &l.steps {
            let (a, b) = s.span();
            let (x, w) = (x0.saturating_add(at[a]), at[b] - at[a]);
            let ink = Style::fg(s.ink);
            match s.look {
                Look::Say => {
                    pen.put(x.saturating_add(1), y, s.text, ink);
                }
                Look::Act => {
                    // the last cell stays blank, so one act never touches the next
                    let line = (w as usize).saturating_sub(width(s.text) + 3);
                    let x = pen.put(x, y, "▐", ink);
                    let x = pen.put(x, y, s.text, ink.bold());
                    let x = pen.put(x, y, &"─".repeat(line), ink);
                    pen.put(x, y, "▌", ink);
                }
                Look::Soft | Look::Solid => {
                    let (fill, words) =
                        if s.look == Look::Solid { (s.ink, Style::fg(inks.dark).bold()) } else { (s.ink.mix(ground, 0.68), Style::fg(inks.text)) };
                    let mut on = pen.on(fill);
                    on.fill(Rect::new(x, y, w, 1));
                    on.put(x.saturating_add(1), y, s.text, words);
                }
            }
        }
    }
}

/// The list a strip becomes where its words do not fit side by side.
fn draw_list(pen: &mut Pen, r: Rect, lanes: &[Lane], inks: &Inks) {
    let (name_x, words_x, words_w) = list_columns(lanes, r.w);
    let names = Style::fg(inks.name);
    let mut y = r.y;
    let mut last = 0;
    for (n, name, s) in in_order(lanes) {
        if y >= r.y.saturating_add(r.h) {
            return;
        }
        if n != last {
            pen.put(r.x, y, &format!("{n:>w$}", w = name_x as usize - 1), names);
        }
        last = n;
        pen.put(r.x.saturating_add(name_x), y, &truncate(name, NAME_MAX), names);
        let x = r.x.saturating_add(words_x);
        pen.put(x, y, if matches!(s.look, Look::Act | Look::Say) { "▐" } else { "█" }, Style::fg(s.ink));
        let ink = if matches!(s.look, Look::Soft | Look::Solid) { inks.text } else { s.ink };
        for l in wrap(s.text, words_w).iter() {
            pen.put(x.saturating_add(2), y, l, Style::fg(ink));
            y = y.saturating_add(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::EVERFOREST as P;
    use crate::grid::{assert_lines, Grid};

    const INKS: Inks = Inks { name: P.grey1, text: P.fg, dark: P.bg0 };

    fn step(from: u16, to: u16, text: &str, look: Look, ink: Rgb) -> Step<'_> {
        Step { from, to, text, look, ink }
    }

    /// "stop" runs while the daemon is still starting.
    fn race() -> Vec<Lane<'static>> {
        vec![
            Lane {
                name: "cli",
                steps: vec![
                    step(0, 1, "add", Look::Act, P.blue),
                    step(1, 2, "stop", Look::Act, P.red),
                    step(2, 3, "finds nothing", Look::Say, P.red),
                ],
            },
            Lane { name: "daemon", steps: vec![step(0, 2, "starting", Look::Soft, P.yellow), step(2, 3, "up", Look::Solid, P.green)] },
        ]
    }

    fn drawn(lanes: &[Lane], w: u16) -> Grid {
        let mut g = Grid::new(w, height(lanes, w));
        let a = g.area();
        draw(&mut g.pen(P.bg0, a), a, lanes, &INKS);
        g
    }

    /// Wide: an act stands over what the other lane was doing then, and the spare cells spread
    /// over the columns.
    #[test]
    fn an_act_stands_over_the_state_it_ran_into() {
        let g = drawn(&race(), 46);
        assert_eq!(g.to_text(), ["cli    ▐add────▌ ▐stop────▌  finds nothing", "daemon  starting             up", ""].join("\n"));
        // the stop begins inside "starting", which is a ground of its own, and ends with it
        let ground = |x: u16| g.get(x, 1).unwrap().style.bg;
        assert_eq!(ground(17), ground(7), "under the stop the daemon is still starting");
        assert_ne!(ground(17), ground(28), "then it is up");
        assert_eq!(ground(28), Some(P.green));
    }

    /// Natural: the narrowest width that still holds every word side by side.
    #[test]
    fn the_natural_width_holds_every_word() {
        let l = race();
        let w = (1..80).find(|w| height(&l, *w) == 2 && columns(&l, room(&l, *w)).is_some()).unwrap();
        assert_eq!(w, 34);
        assert_eq!(drawn(&l, w).to_text(), "cli    ▐add▌ ▐stop▌  finds nothing\ndaemon  starting     up\n");
    }

    /// Too narrow: a numbered list in order, two steps of one moment under one number, nothing cut.
    #[test]
    fn too_narrow_it_is_a_numbered_list() {
        assert_lines(
            &drawn(&race(), 24).to_text(),
            &["1 cli    ▐ add", "  daemon █ starting", "2 cli    ▐ stop", "3 cli    ▐ finds nothing", "  daemon █ up"],
        );
        assert_lines(
            &drawn(&race(), 20).to_text(),
            &["1 cli    ▐ add", "  daemon █ starting", "2 cli    ▐ stop", "3 cli    ▐ finds", "           nothing", "  daemon █ up"],
        );
    }

    /// Any lanes, any place, any clip: no panic, no cell outside the clip, and every cell of the
    /// rectangle inside it painted.
    #[test]
    fn fuzz_no_input_panics_and_nothing_leaves_the_clip() {
        const WORDS: [&str; 7] = ["", "add", "日本語のラベル", "a\u{301}\u{200d}", "a sentence with several words in it", "👩\u{200d}💻 pair", "x"];
        const LOOKS: [Look; 4] = [Look::Act, Look::Soft, Look::Solid, Look::Say];
        fn below(seed: &mut u64, n: u32) -> u32 {
            *seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((*seed >> 33) % n as u64) as u32
        }
        fn at(seed: &mut u64, max: u32) -> u16 {
            if below(seed, 9) == 0 {
                u16::MAX - below(seed, 4) as u16
            } else {
                below(seed, max) as u16
            }
        }
        let (mark, ground) = (Rgb(1, 2, 3), P.bg1);
        let mut s = 0x9e37_79b9_7f4a_7c15u64;
        for case in 0..3000 {
            let lanes: Vec<Lane> = (0..below(&mut s, 5))
                .map(|_| Lane {
                    name: WORDS[below(&mut s, 7) as usize],
                    steps: (0..below(&mut s, 5))
                        .map(|_| step(at(&mut s, 8), at(&mut s, 9), WORDS[below(&mut s, 7) as usize], LOOKS[below(&mut s, 4) as usize], P.red))
                        .collect(),
                })
                .collect();
            let (gw, gh) = (1 + below(&mut s, 60) as u16, 1 + below(&mut s, 9) as u16);
            let mut g = Grid::new(gw, gh);
            let all = g.area();
            g.fill(all, Style::default().on(mark));
            let r = Rect::new(at(&mut s, 20), at(&mut s, 5), at(&mut s, 60), at(&mut s, 9));
            let clip = Rect::new(below(&mut s, 20) as u16, below(&mut s, 5) as u16, below(&mut s, 60) as u16, below(&mut s, 9) as u16);
            height(&lanes, r.w);
            draw(&mut g.pen(ground, clip), r, &lanes, &INKS);
            let own = r.intersect(clip).intersect(all);
            for y in 0..gh {
                for x in 0..gw {
                    let inside = x >= own.x && x < own.right() && y >= own.y && y < own.bottom();
                    let bg = g.get(x, y).unwrap().style.bg;
                    assert_eq!(bg != Some(mark), inside, "case {case}: ({x}, {y}) in {own:?}");
                }
            }
        }
    }
}
